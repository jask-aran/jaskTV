//! Watch history shared with Trakt and Simkl: per profile, the union of local watched positions and what the service
//! holds, pushed only after a pull, with removals only when someone confirmed them. The service adapters sit beside
//! this file; [state] owns persistence, the owner lease and the one-shot worker.

use crate::Core;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

pub(crate) mod simkl;
pub(crate) mod state;
pub(crate) mod trakt;

/// How a service adapter is opened for one profile's stored connection. J9 registers Trakt and Simkl here once at
/// startup; with none registered a trigger still returns before spawning anything when nothing is connected.
pub(crate) type Opener = fn(&Arc<Core>, &str) -> Option<Box<dyn HistoryService>>;

static OPENERS: Mutex<Vec<(Service, Opener)>> = Mutex::new(Vec::new());

pub(crate) fn provide(service: Service, open: Opener) {
    let mut all = OPENERS.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|(s, _)| *s != service);
    all.push((service, open));
}

/// Disconnect one service under the same lock its token refresh uses, so a refresh cannot put the connection back.
pub(crate) fn disconnect_link(link: &Arc<crate::link::Link>, service: Service, profile: &str) -> Result<(), String> {
    match service {
        Service::Trakt => trakt::disconnect(link, profile),
        Service::Simkl => simkl::disconnect(link, profile),
    }
}

/// Forget a deleted profile's integrated accounts and sync records, cancelling any sign-in waiting for it.
pub(crate) fn forget_link(link: &Arc<crate::link::Link>, profile: &str) -> Result<(), String> {
    trakt::cancel(profile);
    let refresh = trakt::Trakt::refresh_lock(profile);
    let _trakt = refresh.lock().unwrap_or_else(|e| e.into_inner());
    let _simkl = simkl::refresh_gate();
    state::forget_link(link, profile)
}

/// Start the one-shot history sync worker when at least one service has a connection. No connection means no scan
/// beyond the settings map and no thread; nothing is pulled, refreshed or pushed without a connected profile.
pub(crate) fn trigger(core: &Arc<Core>, why: &str) {
    let store: Arc<dyn state::Store> = Arc::new(state::LinkStore::new(core));
    let c = core.clone();
    let open: Arc<dyn Fn(Service, &str) -> Option<Box<dyn HistoryService>> + Send + Sync> = Arc::new(move |service, profile| {
        let f = OPENERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .rev()
            .find(|(s, _)| *s == service)
            .map(|(_, f)| *f);
        f.and_then(|f| f(&c, profile))
    });
    state::trigger_on(store, open, why);
}

/// The watch-history services we sync with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Service {
    Trakt,
    Simkl,
}

impl Service {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Service::Trakt => "trakt",
            Service::Simkl => "simkl",
        }
    }

    pub(crate) fn parse(name: &str) -> Option<Service> {
        match name {
            "trakt" => Some(Service::Trakt),
            "simkl" => Some(Service::Simkl),
            _ => None,
        }
    }

    /// The account "st" record holding the profile's OAuth tokens.
    pub(crate) fn connection_key(self, profile: &str) -> String {
        format!("{}Connection:{profile}", self.name())
    }

    /// The account "st" record holding the profile's cursor, sent marks and pending events.
    pub(crate) fn state_key(self, profile: &str) -> String {
        format!("{}State:{profile}", self.name())
    }

    /// The account "lease" record saying which device may pull, refresh and push this profile's history.
    pub(crate) fn lease_key(self, profile: &str) -> String {
        format!("sync:{profile}:{}", self.name())
    }
}

/// One watched film or episode, as both zedTV and the services identify it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Play {
    pub tmdb: i64,
    pub show: bool,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub at_ms: i64,
}

impl Play {
    /// Stable identity of a title or episode, independent of which copy was watched.
    pub(crate) fn identity(&self) -> String {
        if self.show {
            let season = self.season.map_or_else(|| "-".to_string(), |n| n.to_string());
            let episode = self.episode.map_or_else(|| "-".to_string(), |n| n.to_string());
            format!("tv:{}:{season}:{episode}", self.tmdb)
        } else {
            format!("movie:{}", self.tmdb)
        }
    }

    /// The key recorded in `sent`: identity and when it was watched, in ms.
    pub(crate) fn key(&self) -> String {
        format!("{}|{}", self.identity(), self.at_ms)
    }

    fn valid(&self) -> bool {
        self.tmdb > 0 && self.at_ms >= 0
    }
}

/// What a pull found at the service: the watched plays it returned, and the cursor for the next delta pull.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Pull {
    pub plays: Vec<Play>,
    pub cursor: Option<Value>,
}

/// The service accepted a push (or a removal); its cursor, when the protocol returns one.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Ack {
    pub cursor: Option<Value>,
    /// The plays the service explicitly refused or could not recognise; everything else is acknowledged.
    pub rejected: Vec<Play>,
}

pub(crate) trait HistoryService: Send + Sync {
    fn pull(&self, profile: &str, cursor: Option<&Value>) -> Result<Pull, String>;
    fn push(&self, profile: &str, plays: &[Play]) -> Result<Ack, String>;
    /// Services override this to delete confirmed removals. Without it a confirmed removal stays pending and says so.
    fn remove(&self, _profile: &str, _plays: &[Play]) -> Result<Ack, String> {
        Err("this service cannot remove history".into())
    }
}

/// What one reconciliation asks the worker to do: keep this union locally, push these local plays and remove these
/// confirmed ones. Only confirmed removals ever appear in `remove`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Reconcile {
    pub union: Vec<Play>,
    pub push: Vec<Play>,
    pub remove: Vec<Play>,
}

fn keep_newest(into: &mut BTreeMap<String, Play>, play: Play) {
    match into.get(&play.identity()) {
        Some(old) if old.at_ms >= play.at_ms => {}
        _ => {
            into.insert(play.identity(), play);
        }
    }
}

#[cfg(test)]
thread_local! { static MARK_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
pub(crate) fn reset_mark_parses() { MARK_PARSES.with(|c| c.set(0)); }

#[cfg(test)]
pub(crate) fn mark_parses() -> usize { MARK_PARSES.with(|c| c.get()) }

/// A sent mark is `<identity>|<watched_at_ms>`, with `|remove` for a confirmed removal.
pub(crate) fn mark_parts(key: &str) -> Option<(&str, i64, bool)> {
    #[cfg(test)]
    MARK_PARSES.with(|c| c.set(c.get() + 1));
    let (rest, remove) = match key.strip_suffix("|remove") {
        Some(rest) => (rest, true),
        None => (key, false),
    };
    let (id, at) = rest.rsplit_once('|')?;
    Some((id, at.parse().ok()?, remove))
}

/// Newest watch or tombstone sent per title, parsed once per merge so each play is checked by lookup, not a scan.
pub(crate) struct Marks {
    newest: BTreeMap<String, i64>,
    removed: BTreeMap<String, i64>,
}

impl Marks {
    pub(crate) fn of<'a>(keys: impl IntoIterator<Item = &'a String>) -> Marks {
        let (mut newest, mut removed) = (BTreeMap::new(), BTreeMap::new());
        for key in keys {
            let Some((id, at, remove)) = mark_parts(key) else { continue };
            newest.entry(id.to_string()).and_modify(|t| if at > *t { *t = at }).or_insert(at);
            if remove {
                removed.entry(id.to_string()).and_modify(|t| if at > *t { *t = at }).or_insert(at);
            }
        }
        Marks { newest, removed }
    }

    /// Newest watch or tombstone sent for one title. A newer mark covers older local copies of the same play.
    pub(crate) fn watermark(&self, id: &str) -> Option<i64> { self.newest.get(id).copied() }

    /// Newest confirmed-removal tombstone for one title. Only remote watches at or before that time are hidden;
    /// a later watch elsewhere is a new watch, not something to delete again.
    pub(crate) fn tombstone(&self, id: &str) -> Option<i64> { self.removed.get(id).copied() }
}

/// Newest watch or tombstone sent for one title. A newer mark covers older local copies of the same play.
pub(crate) fn sent_watermark(sent: &BTreeSet<String>, id: &str) -> Option<i64> {
    Marks::of(sent).watermark(id)
}

/// Newest confirmed-removal tombstone for one title.
pub(crate) fn tombstone_at(sent: &BTreeSet<String>, id: &str) -> Option<i64> {
    Marks::of(sent).tombstone(id)
}

/// Only a confirmed play key can be removed. A service may delete the whole title, so even an exact match
/// is unsafe if it also returned another watch of that title.
pub(crate) fn reconcile(local: &[Play], remote: &Pull, sent: &BTreeSet<String>, confirmed: &BTreeSet<String>) -> Reconcile {
    let local: Vec<Play> = local.iter().filter(|p| p.valid()).cloned().collect();
    let remote_plays: Vec<Play> = remote.plays.iter().filter(|p| p.valid()).cloned().collect();
    let local_ids: BTreeSet<String> = local.iter().map(Play::identity).collect();
    let mut remote_latest: BTreeMap<String, Play> = BTreeMap::new();
    let mut rewatches = BTreeSet::new();
    for p in &remote_plays {
        let id = p.identity();
        if remote_latest.get(&id).is_some_and(|old| old.at_ms != p.at_ms) {
            rewatches.insert(id);
        }
        keep_newest(&mut remote_latest, p.clone());
    }
    let marks = Marks::of(sent);
    let mut union: BTreeMap<String, Play> = BTreeMap::new();
    for p in &local {
        if marks.tombstone(&p.identity()).is_some_and(|t| p.at_ms <= t) {
            continue;
        }
        keep_newest(&mut union, p.clone());
    }
    let mut remove: BTreeMap<String, Play> = BTreeMap::new();
    for (id, p) in &remote_latest {
        if confirmed.contains(&p.key()) && !local_ids.contains(id) && !rewatches.contains(id) && marks.watermark(id).is_none_or(|t| t <= p.at_ms) {
            if marks.tombstone(id).is_none_or(|t| t < p.at_ms) {
                remove.insert(id.clone(), p.clone());
            }
        } else if marks.tombstone(id).is_some_and(|t| t >= p.at_ms) {
            // A remote copy at or before a confirmed removal is stale and stays hidden, not removed again.
        } else {
            keep_newest(&mut union, p.clone());
        }
    }
    // Local rewatches may have several timestamps newer than the service's last watch; each is its own event.
    let mut local_sorted = local.clone();
    local_sorted.sort_by(|a, b| (a.identity(), a.at_ms).cmp(&(b.identity(), b.at_ms)));
    let mut seen = BTreeSet::new();
    let mut push = Vec::new();
    for p in local_sorted {
        let token = p.key();
        if sent.contains(&token) || !seen.insert(token.clone()) {
            continue;
        }
        if marks.watermark(&p.identity()).is_some_and(|t| p.at_ms <= t) {
            continue;
        }
        let last = remote_latest.get(&p.identity()).map_or(-1, |r| r.at_ms);
        if p.at_ms > last {
            push.push(p);
        }
    }
    Reconcile {
        union: union.into_values().collect(),
        push,
        remove: remove.into_values().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn film(tmdb: i64, at_ms: i64) -> Play {
        Play { tmdb, show: false, season: None, episode: None, at_ms }
    }

    fn episode(tmdb: i64, season: i32, episode: i32, at_ms: i64) -> Play {
        Play { tmdb, show: true, season: Some(season), episode: Some(episode), at_ms }
    }

    #[test]
    fn the_union_keeps_what_either_side_watched_and_pushes_only_newer_local_plays() {
        let local = [film(1, 100), episode(7, 1, 2, 300)];
        let remote = Pull {
            plays: vec![film(1, 50), film(2, 200), episode(7, 1, 2, 300)],
            cursor: Some(json!("c1")),
        };
        let sent = BTreeSet::new();
        let got = reconcile(&local, &remote, &sent, &BTreeSet::new());
        assert_eq!(
            got.union,
            vec![film(1, 100), film(2, 200), episode(7, 1, 2, 300)]
        );
        assert_eq!(got.push, vec![film(1, 100)]);
        assert!(got.remove.is_empty());
    }

    #[test]
    fn an_unconfirmed_removal_is_never_sent_and_keeps_the_remote_watch() {
        let remote = Pull { plays: vec![film(1, 200)], cursor: None };
        let got = reconcile(&[], &remote, &BTreeSet::new(), &BTreeSet::new());
        assert_eq!(got.union, vec![film(1, 200)]);
        assert!(got.push.is_empty() && got.remove.is_empty());

        let confirmed: BTreeSet<String> = [film(1, 200).key()].into();
        let got = reconcile(&[], &remote, &BTreeSet::new(), &confirmed);
        assert!(got.union.is_empty());
        assert_eq!(got.remove, vec![film(1, 200)]);
    }

    #[test]
    fn reconciling_twice_after_an_ack_sends_nothing_the_second_time() {
        let local = [film(1, 100)];
        let empty = Pull::default();
        let first = reconcile(&local, &empty, &BTreeSet::new(), &BTreeSet::new());
        assert_eq!(first.push, vec![film(1, 100)]);
        let sent: BTreeSet<String> = [film(1, 100).key()].into();
        let second = reconcile(&local, &empty, &sent, &BTreeSet::new());
        assert!(second.push.is_empty());
        let caught_up = Pull { plays: vec![film(1, 100)], cursor: None };
        assert!(reconcile(&local, &caught_up, &BTreeSet::new(), &BTreeSet::new()).push.is_empty());
    }

    #[test]
    fn a_tombstone_hides_only_older_remote_watches_and_never_another_removal() {
        let sent: BTreeSet<String> = [format!("{}|remove", film(4, 400).key())].into();
        let stale = reconcile(&[], &Pull { plays: vec![film(4, 400)], cursor: None }, &sent, &BTreeSet::new());
        assert!(stale.union.is_empty() && stale.remove.is_empty());
        let newer = reconcile(&[], &Pull { plays: vec![film(4, 900)], cursor: None }, &sent, &BTreeSet::new());
        assert_eq!(newer.union, vec![film(4, 900)]);
        assert!(newer.remove.is_empty(), "a later watch elsewhere is not removed without asking");
    }

    #[test]
    fn a_sent_watermark_covers_older_local_copies_and_a_tombstone_hides_them_from_the_union() {
        let sent: BTreeSet<String> = [film(5, 200).key()].into();
        let stale = reconcile(&[film(5, 100)], &Pull::default(), &sent, &BTreeSet::new());
        assert!(stale.push.is_empty(), "an older local copy is covered by the newest mark");
        assert_eq!(stale.union, vec![film(5, 100)], "the title is still watched");
        let tomb: BTreeSet<String> = [format!("{}|remove", film(4, 400).key())].into();
        let removed = reconcile(&[film(4, 400)], &Pull::default(), &tomb, &BTreeSet::new());
        assert!(removed.union.is_empty() && removed.push.is_empty(), "a tombstone hides the old local watch too");
    }

    #[test]
    fn a_confirmation_covers_only_the_named_watch_even_when_the_service_returns_both() {
        let confirmed = [film(4, 400).key()].into();
        for plays in [vec![film(4, 900)], vec![film(4, 900), film(4, 400)], vec![film(4, 400), film(4, 100)]] {
            let latest = plays[0].clone();
            let got = reconcile(&[], &Pull { plays, cursor: None }, &BTreeSet::new(), &confirmed);
            assert!(got.remove.is_empty());
            assert_eq!(got.union, vec![latest]);
        }
    }
}
