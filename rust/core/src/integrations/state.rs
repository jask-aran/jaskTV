//! Per-profile history-sync state in the account's "st" records, with a one-owner lease and a one-shot worker.
//! No connection means no scan work and no thread; pending plays are kept before any network call and removed only
//! after the service acknowledged them or a later pull already contains them.

use super::{reconcile, Ack, HistoryService, Play, Pull, Service};
use crate::link::Link;
use crate::Core;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

const LEASE_MS: i64 = 5 * 60_000;
static MUTATE: Mutex<()> = Mutex::new(());
static RUNNING: Mutex<(BTreeSet<(Service, String)>, BTreeSet<(Service, String)>)> = Mutex::new((BTreeSet::new(), BTreeSet::new()));

/// A profile's connection to one service.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Connection {
    pub token: String,
    pub refresh: String,
    #[serde(rename = "expiresAt")]
    pub expires_at: i64,
    pub user: String,
}

/// One local event waiting to be sent. Removals stay local until `confirm` is true.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Pending {
    pub id: String,
    pub tmdb: i64,
    pub show: bool,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub at_ms: i64,
    pub remove: bool,
    pub confirm: bool,
}

impl Default for Pending {
    fn default() -> Self {
        Pending { id: String::new(), tmdb: 0, show: false, season: None, episode: None, at_ms: 0, remove: false, confirm: false }
    }
}

impl Pending {
    fn of(play: &Play, remove: bool, confirm: bool) -> Self {
        Pending { id: play.identity(), tmdb: play.tmdb, show: play.show, season: play.season, episode: play.episode, at_ms: play.at_ms, remove, confirm }
    }

    fn play(&self) -> Play {
        Play { tmdb: self.tmdb, show: self.show, season: self.season, episode: self.episode, at_ms: self.at_ms }
    }

    fn key(&self) -> String {
        self.play().key()
    }
}

/// The synced state of one profile and service.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct State {
    pub cursor: Option<Value>,
    pub sent: BTreeMap<String, bool>,
    pub pending: Vec<Pending>,
    #[serde(rename = "lastError")]
    pub last_error: Option<String>,
    #[serde(rename = "lastSync")]
    pub last_sync: Option<i64>,
}

/// What the worker needs from core, apart from the service's own HTTP. A fake implementation drives the tests
/// without a Core, account server or network.
pub(crate) trait Store: Send + Sync {
    fn setting(&self, key: &str) -> Option<Value>;
    fn settings_with_prefix(&self, prefix: &str) -> Vec<(String, Value)>;
    fn put_setting(&self, key: &str, value: Value) -> Result<(), String>;
    fn remove_setting(&self, key: &str) -> Result<(), String>;
    fn shared(&self, coll: &str, key: &str) -> Option<Value>;
    fn put_shared(&self, coll: &str, key: &str, value: Value) -> Result<(), String>;
    fn wp_for(&self, profile: &str) -> Vec<(String, Value)>;
    fn put_watched(&self, profile: &str, plays: &[Play]) -> Result<(), String>;
    fn now(&self) -> i64;
    fn device(&self) -> String;
    fn rank(&self) -> i64;
    fn account(&self) -> bool;
    fn profile_exists(&self, profile: &str) -> bool;
}

/// Core's link as the worker's store: "st" records for connections/state/cursors, "lease" for the owner, "wp" for
/// the union. Reads never wait for the account; writes keep working offline through Link's pending records.
pub(crate) struct LinkStore {
    link: Arc<Link>,
}

impl LinkStore {
    pub(crate) fn new(core: &Arc<Core>) -> Self {
        LinkStore { link: core.link.clone() }
    }

    #[cfg(test)]
    fn from_link(link: Arc<Link>) -> Self {
        LinkStore { link }
    }
}

fn wp_key(play: &Play) -> String {
    if play.show {
        format!("ep|tmdb|{}|{}|{}", play.tmdb, play.season.unwrap_or(0), play.episode.unwrap_or(0))
    } else {
        format!("movie|tmdb|{}", play.tmdb)
    }
}

impl Store for LinkStore {
    fn setting(&self, key: &str) -> Option<Value> {
        self.link.synced(|s| s.settings.get(key).cloned())
    }

    fn settings_with_prefix(&self, prefix: &str) -> Vec<(String, Value)> {
        self.link.synced(|s| {
            s.settings.iter().filter(|(k, _)| k.starts_with(prefix)).map(|(k, v)| (k.clone(), v.clone())).collect()
        })
    }

    fn put_setting(&self, key: &str, value: Value) -> Result<(), String> {
        self.link.put_record("st", key, value)
    }

    fn remove_setting(&self, key: &str) -> Result<(), String> {
        self.link.remove_and_share("st", key, |_| {})
    }

    fn shared(&self, coll: &str, key: &str) -> Option<Value> {
        self.link.shared(coll, key)
    }

    fn put_shared(&self, coll: &str, key: &str, value: Value) -> Result<(), String> {
        self.link.put_record(coll, key, value)?;
        // Two devices may claim at once; read back which write won before acting as owner.
        if coll == "lease" && self.link.catch_up_now() {
            return Ok(());
        }
        if coll == "lease" {
            return Err("couldn't read the lease back".into());
        }
        Ok(())
    }

    fn wp_for(&self, profile: &str) -> Vec<(String, Value)> {
        let prefix = format!("{profile}|");
        self.link.synced(|s| {
            s.positions.iter().filter_map(|(k, v)| Some((k.strip_prefix(&prefix)?.to_string(), v.clone()))).collect()
        })
    }

    fn put_watched(&self, profile: &str, plays: &[Play]) -> Result<(), String> {
        let batch: Vec<(String, Value)> = plays.iter().filter_map(|play| {
            let full = format!("{profile}|{}", wp_key(play));
            if self.link.synced(|s| s.positions.get(&full).and_then(|p| p["t"].as_i64()).unwrap_or(0) >= play.at_ms) {
                return None;
            }
            Some((full, json!({ "p": 1, "d": 1, "t": play.at_ms })))
        }).collect();
        if batch.is_empty() {
            return Ok(());
        }
        self.link.put_positions(batch, |_| {});
        Ok(())
    }

    fn now(&self) -> i64 {
        self.link.server_now()
    }

    fn device(&self) -> String {
        self.link.identity().map(|(id, _)| id).unwrap_or_else(|| "local".into())
    }

    fn rank(&self) -> i64 {
        if self.link.role() == "helper" {
            1
        } else if self.link.in_app() {
            2
        } else {
            3
        }
    }

    fn account(&self) -> bool {
        self.link.has_account()
    }

    fn profile_exists(&self, profile: &str) -> bool {
        profile == "main" || self.link.profile() == profile || self.link.shared("pr", profile).is_some()
    }
}

fn finished(p: &Value) -> bool {
    let d = p["d"].as_i64().unwrap_or(0);
    d > 0 && p["p"].as_i64().unwrap_or(0) as f64 / d as f64 > 0.95
}

fn parse_play(part: &str, at_ms: i64) -> Option<Play> {
    let mut n = part.split(':');
    let show = match n.next()? {
        "movie" => false,
        "show" => true,
        _ => return None,
    };
    let tmdb: i64 = n.next()?.parse().ok()?;
    let nums: Vec<i64> = n.map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let play = match (show, nums.as_slice()) {
        (false, []) => Play { tmdb, show: false, season: None, episode: None, at_ms },
        (true, [s, e]) => Play { tmdb, show: true, season: Some(i32::try_from(*s).ok()?), episode: Some(i32::try_from(*e).ok()?), at_ms },
        _ => return None,
    };
    (play.tmdb > 0 && play.at_ms >= 0).then_some(play)
}

fn wp_play(key: &str, value: &Value) -> Option<Play> {
    if !finished(value) {
        return None;
    }
    let at_ms = value["t"].as_i64().filter(|t| *t >= 0)?;
    let parts: Vec<&str> = key.split('|').collect();
    match parts.as_slice() {
        ["movie", "tmdb", id] => Some(Play { tmdb: id.parse().ok()?, show: false, season: None, episode: None, at_ms }),
        ["ep", "tmdb", id, s, e] | ["show", "tmdb", id, s, e] => Some(Play {
            tmdb: id.parse().ok()?,
            show: true,
            season: Some(s.parse().ok()?),
            episode: Some(e.parse().ok()?),
            at_ms,
        }),
        _ => parts.iter().find_map(|p| {
            let p = p.strip_prefix("add|").or_else(|| p.strip_prefix("tor|")).map_or(*p, |rest| rest);
            if !p.starts_with("movie:") && !p.starts_with("show:") {
                return None;
            }
            parse_play(p, at_ms)
        }),
    }
}

fn local_plays(store: &dyn Store, profile: &str, state: &State) -> Vec<Play> {
    let mut out: Vec<Play> = state.pending.iter().filter(|p| !p.remove).map(Pending::play).collect();
    let removed: BTreeSet<&str> = state.pending.iter().filter(|p| p.remove).map(|p| p.id.as_str()).collect();
    for (key, value) in store.wp_for(profile) {
        let Some(play) = wp_play(&key, &value) else { continue };
        if !removed.contains(play.identity().as_str()) {
            out.push(play);
        }
    }
    out
}

fn read_connection(store: &dyn Store, service: Service, profile: &str) -> Option<Connection> {
    let value = store.setting(&service.connection_key(profile))?;
    let c: Connection = serde_json::from_value(value).ok()?;
    (!c.token.trim().is_empty()).then_some(c)
}

fn read_state(store: &dyn Store, service: Service, profile: &str) -> State {
    store.setting(&service.state_key(profile)).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

fn write_state(store: &dyn Store, service: Service, profile: &str, state: &State) -> Result<(), String> {
    let value = serde_json::to_value(state).map_err(|e| e.to_string())?;
    store.put_setting(&service.state_key(profile), value)
}

fn error_text(error: &str) -> String {
    let mut out = String::new();
    for word in error.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        let lower = word.to_ascii_lowercase();
        let long_secret = word.len() >= 24
            && word.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '=' | '+'));
        if word.contains("://") || lower.starts_with("http") {
            out.push_str("[address]");
        } else if lower.contains("token=") || lower.contains("key=") || lower.contains("secret=") || lower.contains("apikey") || word.contains('@') || long_secret {
            out.push_str("[redacted]");
        } else {
            out.push_str(word);
        }
        if out.chars().count() >= 200 {
            break;
        }
    }
    out.chars().take(200).collect()
}

fn note_error(store: &dyn Store, service: Service, profile: &str, error: &str) {
    let text = error_text(error);
    let _guard = MUTATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = read_state(store, service, profile);
    state.last_error = Some(text);
    if let Err(e) = write_state(store, service, profile, &state) {
        eprintln!("integrations: couldn't save sync error: {}", error_text(&e));
    }
}

fn claim(store: &dyn Store, service: Service, profile: &str) -> bool {
    if !store.account() {
        return true;
    }
    let me = store.device();
    if me.is_empty() {
        return false;
    }
    let now = store.now();
    let key = service.lease_key(profile);
    let held = store.shared("lease", &key);
    let holder = held.as_ref().and_then(|l| l["holder"].as_str());
    let until = held.as_ref().and_then(|l| l["until"].as_i64()).unwrap_or(0);
    let their_rank = held.as_ref().and_then(|l| l["rank"].as_i64()).unwrap_or(0);
    let mine = store.rank();
    let ours = holder == Some(me.as_str()) && until >= now;
    let renew = ours && until - now < LEASE_MS - 90_000;
    if ours && !renew {
        return true;
    }
    let take = holder.is_none()
        || until < now
        || (until < now + LEASE_MS / 2
            && !ours
            && (mine > their_rank || (mine == their_rank && holder.is_some_and(|h| me.as_str() < h))));
    if !(take || renew) {
        return false;
    }
    let value = json!({ "holder": me, "rank": mine, "until": now + LEASE_MS });
    if store.put_shared("lease", &key, value).is_err() {
        return false;
    }
    store.shared("lease", &key).is_some_and(|l| {
        l["holder"].as_str() == Some(me.as_str()) && l["until"].as_i64().unwrap_or(0) >= now
    })
}

fn lease_valid(store: &dyn Store, service: Service, profile: &str) -> bool {
    if !store.account() {
        return true;
    }
    let me = store.device();
    let now = store.now();
    store.shared("lease", &service.lease_key(profile)).is_some_and(|l| {
        l["holder"].as_str() == Some(me.as_str()) && l["until"].as_i64().unwrap_or(0) >= now
    })
}

fn connected_profiles(store: &dyn Store, service: Service) -> Vec<String> {
    let prefix = format!("{}Connection:", service.name());
    let mut out = BTreeSet::new();
    for (key, value) in store.settings_with_prefix(&prefix) {
        let Some(profile) = key.strip_prefix(&prefix).filter(|p| !p.is_empty()) else { continue };
        if !store.profile_exists(profile) {
            continue;
        }
        let ok = serde_json::from_value::<Connection>(value).ok().is_some_and(|c| !c.token.trim().is_empty());
        if ok {
            out.insert(profile.to_string());
        }
    }
    out.into_iter().collect()
}

fn active_jobs(store: &dyn Store) -> Vec<(Service, String)> {
    let mut jobs = Vec::new();
    for service in [Service::Trakt, Service::Simkl] {
        for profile in connected_profiles(store, service) {
            jobs.push((service, profile));
        }
    }
    jobs
}

fn sent_mark(key: &str) -> Option<(String, i64, bool)> {
    let (rest, remove) = match key.strip_suffix("|remove") {
        Some(rest) => (rest, true),
        None => (key, false),
    };
    let (id, at) = rest.rsplit_once('|')?;
    Some((id.to_string(), at.parse().ok()?, remove))
}

/// Keep one newest mark per title (a tombstone wins a tie with a watch at the same time), so one st record doesn't
/// grow with every play ever synced.
fn prune_sent(sent: &mut BTreeMap<String, bool>) {
    let mut best: BTreeMap<String, (i64, bool, String)> = BTreeMap::new();
    let mut keep = BTreeSet::new();
    for key in sent.keys() {
        let Some((id, at, remove)) = sent_mark(key) else {
            keep.insert(key.clone());
            continue;
        };
        let replace = best.get(&id).is_none_or(|(old_at, old_remove, _)| (at, remove) > (*old_at, *old_remove));
        if replace {
            best.insert(id, (at, remove, key.clone()));
        }
    }
    keep.extend(best.into_values().map(|(_, _, key)| key));
    sent.retain(|key, _| keep.contains(key));
}

fn commit(
    store: &dyn Store,
    service: Service,
    profile: &str,
    done: &BTreeSet<String>,
    removed: &[Play],
    cursor: Option<Value>,
) -> Result<(), String> {
    let _guard = MUTATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = read_state(store, service, profile);
    for key in done {
        state.sent.insert(key.clone(), true);
    }
    let removed_ids: BTreeSet<String> = removed.iter().map(Play::identity).collect();
    for play in removed {
        state.sent.insert(format!("{}|remove", play.key()), true);
    }
    prune_sent(&mut state.sent);
    let held = state.sent.clone();
    state.pending.retain(|p| {
        if !p.remove {
            let key = p.key();
            return !done.contains(&key) && !held.contains_key(&key);
        }
        !removed_ids.contains(&p.id)
    });
    if let Some(cursor) = cursor {
        state.cursor = Some(cursor);
    }
    state.last_error = None;
    state.last_sync = Some(store.now());
    write_state(store, service, profile, &state)
}

/// Pull, reconcile, write the union to this profile's positions, then push new local plays and confirmed removals.
/// Both the service's pull/push and every state rewrite happen without holding a lock across network I/O.
pub(crate) fn sync_job(store: &dyn Store, service: Service, profile: &str, svc: &dyn HistoryService) -> Result<(), String> {
    if read_connection(store, service, profile).is_none() {
        return Ok(());
    }
    if !claim(store, service, profile) {
        return Ok(());
    }
    let before = {
        let _guard = MUTATE.lock().unwrap_or_else(|e| e.into_inner());
        read_state(store, service, profile)
    };
    let pulled = match svc.pull(profile, before.cursor.as_ref()) {
        Ok(p) => p,
        Err(e) => {
            note_error(store, service, profile, &e);
            return Err(e);
        }
    };
    if read_connection(store, service, profile).is_none() {
        return Ok(());
    }
    if !lease_valid(store, service, profile) {
        return Err("another device took over the sync".into());
    }
    let state = {
        let _guard = MUTATE.lock().unwrap_or_else(|e| e.into_inner());
        read_state(store, service, profile)
    };
    let local = local_plays(store, profile, &state);
    let sent: BTreeSet<String> = state.sent.keys().cloned().collect();
    let mut confirmed: BTreeSet<String> = BTreeSet::new();
    for p in &state.pending {
        if p.remove && p.confirm {
            confirmed.insert(p.id.clone());
        }
    }
    let plan = reconcile(&local, &pulled, &sent, &confirmed);
    let mut remove = plan.remove.clone();
    for p in &state.pending {
        if p.remove && p.confirm {
            let play = p.play();
            let already = sent.contains(&format!("{}|remove", play.key())) || remove.iter().any(|r| r.identity() == p.id);
            if !already {
                remove.push(play);
            }
        }
    }
    if !plan.union.is_empty() {
        if read_connection(store, service, profile).is_none() {
            return Ok(());
        }
        store.put_watched(profile, &plan.union)?;
    }
    let mut cursor = pulled.cursor.clone();
    if !plan.push.is_empty() {
        if !lease_valid(store, service, profile) {
            return Err("another device took over the sync".into());
        }
        match svc.push(profile, &plan.push) {
            Ok(Ack { cursor: c }) => {
                if c.is_some() {
                    cursor = c;
                }
            }
            Err(e) => {
                note_error(store, service, profile, &e);
                return Err(e);
            }
        }
    }
    if !remove.is_empty() {
        if !lease_valid(store, service, profile) {
            return Err("another device took over the sync".into());
        }
        match svc.remove(profile, &remove) {
            Ok(Ack { cursor: c }) => {
                if c.is_some() {
                    cursor = c;
                }
            }
            Err(e) => {
                note_error(store, service, profile, &e);
                return Err(e);
            }
        }
    }
    if read_connection(store, service, profile).is_none() {
        return Ok(());
    }
    if !lease_valid(store, service, profile) {
        return Err("another device took over the sync".into());
    }
    let done: BTreeSet<String> = plan
        .push
        .iter()
        .chain(pulled.plays.iter().filter(|p| p.tmdb > 0 && p.at_ms >= 0))
        .map(Play::key)
        .collect();
    commit(store, service, profile, &done, &remove, cursor)
}

/// Queue a local play (or a removal, confirmed only after the person said yes) without any network call except the
/// account record write; the trigger then starts the one-shot worker.
pub(crate) fn queue(store: &dyn Store, service: Service, profile: &str, play: &Play, remove: bool, confirm: bool) -> Result<(), String> {
    if play.tmdb <= 0 || play.at_ms < 0 {
        return Err("invalid play".into());
    }
    if read_connection(store, service, profile).is_none() {
        return Ok(());
    }
    let _guard = MUTATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = read_state(store, service, profile);
    let id = play.identity();
    if remove {
        state.pending.retain(|p| p.id != id);
        state.pending.push(Pending::of(play, true, confirm));
    } else {
        state.pending.retain(|p| p.id != id || !p.remove);
        let token = play.key();
        if !state.sent.contains_key(&token) && !state.pending.iter().any(|p| !p.remove && p.key() == token) {
            state.pending.push(Pending::of(play, false, false));
        }
    }
    write_state(store, service, profile, &state)
}

/// Forget a deleted profile's connections and sync states for both services.
pub(crate) fn forget_profile(store: &dyn Store, profile: &str) -> Result<(), String> {
    let mut first = Ok(());
    for service in [Service::Trakt, Service::Simkl] {
        for key in [service.connection_key(profile), service.state_key(profile)] {
            if let Err(e) = store.remove_setting(&key) {
                if first.is_ok() {
                    first = Err(e);
                }
            }
        }
    }
    first
}

/// What `trigger` starts: scan only, no request. Each connected profile+service gets one one-shot thread, and a
/// trigger arriving while that job runs sets `again` so its pending work is picked up before the thread exits.
pub(crate) fn trigger_on(
    store: Arc<dyn Store>,
    open: Arc<dyn Fn(Service, &str) -> Option<Box<dyn HistoryService>> + Send + Sync>,
    _why: &str,
) -> bool {
    let jobs = active_jobs(store.as_ref());
    if jobs.is_empty() {
        return false;
    }
    let mut spawned = false;
    for (service, profile) in jobs {
        let key = (service, profile.clone());
        let start = {
            let mut run = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
            if run.0.contains(&key) {
                run.1.insert(key.clone());
                false
            } else {
                run.0.insert(key.clone());
                true
            }
        };
        if !start {
            continue;
        }
        let (s, o, k) = (store.clone(), open.clone(), key.clone());
        let made = std::thread::Builder::new().name(format!("sync-{}", service.name())).spawn(move || {
            let (service, profile) = k;
            loop {
                if let Some(svc) = o(service, &profile) {
                    if let Err(e) = sync_job(s.as_ref(), service, &profile, svc.as_ref()) {
                        eprintln!("integrations: {} for {}: {}", service.name(), profile, error_text(&e));
                    }
                }
                let again = {
                    let mut run = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
                    if run.1.remove(&(service, profile.clone())) {
                        true
                    } else {
                        run.0.remove(&(service, profile.clone()));
                        false
                    }
                };
                if !again {
                    break;
                }
            }
        });
        match made {
            Ok(_) => spawned = true,
            Err(e) => {
                let mut run = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
                run.0.remove(&key);
                run.1.remove(&key);
                eprintln!("integrations: couldn't start a sync worker: {e}");
            }
        }
    }
    spawned
}

/// The public state functions J9's routes can use without the trait: queue an event and forget a profile.
pub(crate) fn enqueue(core: &Arc<Core>, service: Service, profile: &str, play: &Play, remove: bool, confirm: bool) -> Result<(), String> {
    let store = LinkStore::new(core);
    let before = read_connection(&store, service, profile).is_some();
    let result = queue(&store, service, profile, play, remove, confirm);
    if result.is_ok() && before {
        super::trigger(core, "queue");
    }
    result
}

pub(crate) fn forget(core: &Arc<Core>, profile: &str) -> Result<(), String> {
    forget_profile(&LinkStore::new(core), profile)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct MemoryData {
        settings: BTreeMap<String, Value>,
        shared: BTreeMap<(String, String), Value>,
        positions: BTreeMap<String, Value>,
        now: i64,
        device: String,
        rank: i64,
        account: bool,
        profiles: BTreeSet<String>,
        fail_state_puts: usize,
    }

    #[derive(Clone)]
    struct Memory(Arc<Mutex<MemoryData>>);

    impl Memory {
        fn new(account: bool) -> Self {
            let mut d = MemoryData::default();
            d.now = 1_000_000;
            d.device = "device-a".into();
            d.rank = 3;
            d.account = account;
            d.profiles.insert("main".into());
            Memory(Arc::new(Mutex::new(d)))
        }

        fn connect(&self, service: Service, profile: &str, token: &str) {
            let c = json!({ "token": token, "refresh": "refresh", "expiresAt": 0, "user": "sam" });
            self.0.lock().unwrap().settings.insert(service.connection_key(profile), c);
        }

        fn state(&self, service: Service, profile: &str) -> State {
            self.0.lock().unwrap().settings.get(&service.state_key(profile)).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
        }
    }

    impl Store for Memory {
        fn setting(&self, key: &str) -> Option<Value> {
            self.0.lock().unwrap().settings.get(key).cloned()
        }

        fn settings_with_prefix(&self, prefix: &str) -> Vec<(String, Value)> {
            self.0.lock().unwrap().settings.iter().filter(|(k, _)| k.starts_with(prefix)).map(|(k, v)| (k.clone(), v.clone())).collect()
        }

        fn put_setting(&self, key: &str, value: Value) -> Result<(), String> {
            let mut d = self.0.lock().unwrap();
            if d.fail_state_puts > 0 {
                d.fail_state_puts -= 1;
                return Err("offline".into());
            }
            d.settings.insert(key.into(), value);
            Ok(())
        }

        fn remove_setting(&self, key: &str) -> Result<(), String> {
            self.0.lock().unwrap().settings.remove(key);
            Ok(())
        }

        fn shared(&self, coll: &str, key: &str) -> Option<Value> {
            self.0.lock().unwrap().shared.get(&(coll.into(), key.into())).cloned()
        }

        fn put_shared(&self, coll: &str, key: &str, value: Value) -> Result<(), String> {
            self.0.lock().unwrap().shared.insert((coll.into(), key.into()), value);
            Ok(())
        }

        fn wp_for(&self, profile: &str) -> Vec<(String, Value)> {
            let prefix = format!("{profile}|");
            self.0.lock().unwrap().positions.iter().filter_map(|(k, v)| Some((k.strip_prefix(&prefix)?.to_string(), v.clone()))).collect()
        }

        fn put_watched(&self, profile: &str, plays: &[Play]) -> Result<(), String> {
            let mut d = self.0.lock().unwrap();
            for play in plays {
                let key = format!("{profile}|{}", wp_key(play));
                if d.positions.get(&key).and_then(|p| p["t"].as_i64()).unwrap_or(0) >= play.at_ms {
                    continue;
                }
                d.positions.insert(key, json!({ "p": 1, "d": 1, "t": play.at_ms }));
            }
            Ok(())
        }

        fn now(&self) -> i64 {
            self.0.lock().unwrap().now
        }

        fn device(&self) -> String {
            self.0.lock().unwrap().device.clone()
        }

        fn rank(&self) -> i64 {
            self.0.lock().unwrap().rank
        }

        fn account(&self) -> bool {
            self.0.lock().unwrap().account
        }

        fn profile_exists(&self, profile: &str) -> bool {
            self.0.lock().unwrap().profiles.contains(profile)
        }
    }

    struct Fake {
        memory: Memory,
        remote: Mutex<Vec<Play>>,
        pushes: Mutex<Vec<Vec<Play>>>,
        removes: Mutex<Vec<Vec<Play>>>,
        offline: Mutex<bool>,
        lose_lease_on_pull: Mutex<bool>,
    }

    impl Fake {
        fn new(memory: Memory) -> Self {
            Fake {
                memory,
                remote: Mutex::new(Vec::new()),
                pushes: Mutex::new(Vec::new()),
                removes: Mutex::new(Vec::new()),
                offline: Mutex::new(false),
                lose_lease_on_pull: Mutex::new(false),
            }
        }

        fn push_count(&self) -> usize {
            self.pushes.lock().unwrap().len()
        }
    }

    impl HistoryService for Fake {
        fn pull(&self, _profile: &str, _cursor: Option<&Value>) -> Result<Pull, String> {
            if *self.offline.lock().unwrap() {
                return Err("offline".into());
            }
            if std::mem::take(&mut *self.lose_lease_on_pull.lock().unwrap()) {
                let mut d = self.memory.0.lock().unwrap();
                let key = Service::Trakt.lease_key("main");
                d.now += 10 * LEASE_MS;
                let until = d.now + LEASE_MS;
                d.shared.insert(("lease".into(), key), json!({ "holder": "device-b", "rank": 3, "until": until }));
            }
            Ok(Pull { plays: self.remote.lock().unwrap().clone(), cursor: Some(json!("c2")) })
        }

        fn push(&self, _profile: &str, plays: &[Play]) -> Result<Ack, String> {
            if *self.offline.lock().unwrap() {
                return Err("offline".into());
            }
            self.pushes.lock().unwrap().push(plays.to_vec());
            self.remote.lock().unwrap().extend_from_slice(plays);
            Ok(Ack { cursor: None })
        }

        fn remove(&self, _profile: &str, plays: &[Play]) -> Result<Ack, String> {
            if *self.offline.lock().unwrap() {
                return Err("offline".into());
            }
            self.removes.lock().unwrap().push(plays.to_vec());
            self.remote.lock().unwrap().retain(|p| !plays.iter().any(|r| r.identity() == p.identity()));
            Ok(Ack { cursor: None })
        }
    }

    fn film(tmdb: i64, at_ms: i64) -> Play {
        Play { tmdb, show: false, season: None, episode: None, at_ms }
    }

    #[test]
    fn a_crash_after_the_ack_does_not_send_the_play_again() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        queue(&memory, Service::Trakt, "main", &film(1, 100), false, false).unwrap();
        memory.0.lock().unwrap().fail_state_puts = 1; // ack came back, state write crashes
        assert!(sync_job(&memory, Service::Trakt, "main", &fake).is_err());
        assert_eq!(fake.push_count(), 1);
        assert_eq!(memory.state(Service::Trakt, "main").pending.len(), 1);

        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.push_count(), 1, "pull already has the play, so it isn't pushed again");
        assert!(memory.state(Service::Trakt, "main").pending.is_empty());
        assert!(memory.state(Service::Trakt, "main").sent.contains_key(&film(1, 100).key()));
    }

    #[test]
    fn a_pending_play_waits_out_being_offline_and_is_sent_once() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        queue(&memory, Service::Trakt, "main", &film(2, 200), false, false).unwrap();
        *fake.offline.lock().unwrap() = true;
        assert!(sync_job(&memory, Service::Trakt, "main", &fake).is_err());
        assert_eq!(fake.push_count(), 0);
        assert_eq!(memory.state(Service::Trakt, "main").pending.len(), 1, "pending survived the offline try");

        *fake.offline.lock().unwrap() = false;
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.push_count(), 1);
        assert_eq!(fake.pushes.lock().unwrap()[0], vec![film(2, 200)]);
        assert!(memory.state(Service::Trakt, "main").pending.is_empty());
    }

    #[test]
    fn with_no_connection_a_trigger_starts_no_worker() {
        let memory = Memory::new(false);
        let called = Arc::new(Mutex::new(0usize));
        let hit = called.clone();
        let open: Arc<dyn Fn(Service, &str) -> Option<Box<dyn HistoryService>> + Send + Sync> =
            Arc::new(move |_, _| {
                *hit.lock().unwrap() += 1;
                None
            });
        assert!(!trigger_on(Arc::new(memory), open, "test"));
        assert_eq!(*called.lock().unwrap(), 0);
    }

    #[test]
    fn a_lease_that_expired_while_reading_does_not_let_the_old_owner_push() {
        let memory = Memory::new(true);
        memory.connect(Service::Trakt, "main", "secret");
        memory.0.lock().unwrap().shared.insert(
            ("lease".into(), Service::Trakt.lease_key("main")),
            json!({ "holder": "device-a", "rank": 3, "until": 2_000_000 }),
        );
        let fake = Fake::new(memory.clone());
        *fake.lose_lease_on_pull.lock().unwrap() = true;
        queue(&memory, Service::Trakt, "main", &film(3, 300), false, false).unwrap();
        assert!(sync_job(&memory, Service::Trakt, "main", &fake).is_err());
        assert_eq!(fake.push_count(), 0, "the expired owner must not push");
        assert_eq!(memory.state(Service::Trakt, "main").pending.len(), 1);
        assert_eq!(
            memory.0.lock().unwrap().shared.get(&("lease".into(), Service::Trakt.lease_key("main"))).unwrap()["holder"],
            "device-b"
        );
    }

    #[test]
    fn a_confirmed_removal_is_sent_once_and_not_resurrected_by_a_stale_pull() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        *fake.remote.lock().unwrap() = vec![film(4, 400)];
        queue(&memory, Service::Trakt, "main", &film(4, 400), true, true).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.removes.lock().unwrap().len(), 1);
        // A pull still returning the stale remote item must not add it back or ask to remove it again.
        *fake.remote.lock().unwrap() = vec![film(4, 400)];
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.removes.lock().unwrap().len(), 1);
        assert!(memory.wp_for("main").is_empty());
    }

    #[test]
    fn an_unconfirmed_removal_waits_in_pending_without_removing_or_pushing() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        *fake.remote.lock().unwrap() = vec![film(5, 500)];
        queue(&memory, Service::Trakt, "main", &film(5, 500), true, false).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert!(fake.removes.lock().unwrap().is_empty());
        assert_eq!(fake.push_count(), 0);
        assert_eq!(memory.state(Service::Trakt, "main").pending.len(), 1);
        assert_eq!(memory.wp_for("main")[0].0, "movie|tmdb|5", "the union kept the remote watch");
    }

    #[test]
    fn a_pulled_play_is_marked_sent_so_an_empty_delta_does_not_push_it_back() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        *fake.remote.lock().unwrap() = vec![film(2, 200)];
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert!(memory.state(Service::Trakt, "main").sent.contains_key(&film(2, 200).key()));
        assert_eq!(fake.push_count(), 0);
        *fake.remote.lock().unwrap() = Vec::new(); // the next delta has nothing new
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.push_count(), 0, "the imported play must not be pushed back");
    }

    #[test]
    fn a_confirmed_removal_is_sent_even_when_the_delta_pull_no_longer_has_it() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap(); // saves a cursor
        queue(&memory, Service::Trakt, "main", &film(4, 400), true, true).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.removes.lock().unwrap().len(), 1);
        assert_eq!(fake.removes.lock().unwrap()[0], vec![film(4, 400)]);
        assert!(memory.state(Service::Trakt, "main").pending.is_empty());
    }

    #[test]
    fn a_later_watch_elsewhere_is_not_deleted_by_an_old_tombstone() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        *fake.remote.lock().unwrap() = vec![film(4, 400)];
        queue(&memory, Service::Trakt, "main", &film(4, 400), true, true).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        *fake.remote.lock().unwrap() = vec![film(4, 900)];
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.removes.lock().unwrap().len(), 1, "only the confirmed removal was sent");
        assert_eq!(memory.wp_for("main")[0].1["t"], json!(900), "the later watch joins local watched state");
    }

    #[test]
    fn sent_marks_keep_only_the_newest_per_title() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        queue(&memory, Service::Trakt, "main", &film(1, 100), false, false).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        queue(&memory, Service::Trakt, "main", &film(1, 200), false, false).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        let sent = memory.state(Service::Trakt, "main").sent;
        assert_eq!(sent.keys().cloned().collect::<Vec<_>>(), vec![film(1, 200).key()]);
    }

    #[test]
    fn queueing_for_a_disconnected_profile_writes_no_state() {
        let memory = Memory::new(false);
        queue(&memory, Service::Trakt, "main", &film(1, 100), false, false).unwrap();
        assert!(memory.setting(&Service::Trakt.state_key("main")).is_none());
    }

    #[test]
    fn pulled_positions_are_written_through_a_real_account_backed_link() {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (tell, got) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut len = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            let sent: Value = serde_json::from_slice(&body).unwrap();
            let accepted: Vec<Value> = sent["records"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(i, r)| json!({ "id": r["id"], "seq": i + 1 }))
                .collect();
            let reply = json!({ "seq": 1, "accepted": accepted, "stale": [], "rejected": [], "now": crate::link::now_ms() }).to_string();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
            let _ = tell.send(sent);
        });
        let dir = std::env::temp_dir().join(format!("jasktv-sync-link-{}-{}", std::process::id(), crate::link::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let key = [7u8; 32];
        let saved = json!({
            "access_secret": "secret", "server": url.clone(), "token": "t", "device_id": "id",
            "email": "e@example.invalid", "account_key": jasktv_engine::crypto::key_to_text(&key),
            "record_rev": 0, "tag": "12345678", "paired_clients": [], "paired_mesh_key": null,
            "pair_epoch": 0, "left": [], "ended_at": null
        });
        let path = dir.join("state.json");
        std::fs::write(&path, saved.to_string()).unwrap();
        let link = Link::load(path, &url, 7000, "full", vec![]);
        assert!(link.has_account());
        let store = LinkStore::from_link(link.clone());
        let play = film(2, 200);
        store.put_watched("main", &[play.clone(), film(3, 300)]).unwrap();
        assert_eq!(store.wp_for("main").len(), 2, "written locally at once");
        assert!(link.synced(|s| s.positions.contains_key("main|movie|tmdb|2") && s.positions.contains_key("main|movie|tmdb|3")));
        let sent = got.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
        assert_eq!(sent["records"].as_array().unwrap().len(), 2, "both records reached the account in one batch");
    }

    #[test]
    fn a_deleted_profiles_connections_and_state_are_removed() {
        let memory = Memory::new(true);
        memory.connect(Service::Trakt, "sam", "secret");
        queue(&memory, Service::Trakt, "sam", &film(6, 600), false, false).unwrap();
        forget_profile(&memory, "sam").unwrap();
        assert!(memory.setting(&Service::Trakt.connection_key("sam")).is_none());
        assert!(memory.setting(&Service::Trakt.state_key("sam")).is_none());
    }
}
