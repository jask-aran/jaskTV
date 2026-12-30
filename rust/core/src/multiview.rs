//! Several streams at once on one device: how many its playlists' accounts allow, who already has them, and which panes
//! this device has claimed. The session lives only in this process (no file, no account table): claiming reserves a slot
//! and opens nothing, so GET makes no provider request and POST starts no decoder. `/api/direct` still opens each pane,
//! and the existing gate and logins rows go on counting what plays.
//!
//! A login is `provider::source_key`, as in provider.rs and logins.rs. Free channels and your own files have no login
//! and take no slot; they fill whatever panes are left under the device's cap (four on a PC or TV, two on a phone).
//! When no paid slot is free and no free or own pane was asked for, the first paid pane is still accepted with a note,
//! as the single-stream limit should explain itself; another device's holder is kept and only that pane is refused.

use crate::logins::{Open, Use};
use crate::Core;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;

/// The most panes any device may claim at once.
const MAX_PANES: usize = 4;
const ONE_STREAM: &str = "This playlist allows one stream at a time. Close one, or add a free channel or your own file.";
const ALL_USED: &str = "No playlist stream is free right now. Close one, or add a free channel or your own file.";

/// Where a claimed pane's stream comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Login,
    Free,
    Own,
}

/// Why a pane was not claimed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Why {
    Limit,
    /// Another device's holder, in the shape the in-use card already shows (`logins::holder`).
    Holder(Value),
    /// Unknown key, reuse of an id, or the device is already at its pane cap.
    Busy,
}

/// A pane the app asks to claim. `key` is the media key; its wire name is `k`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Asked {
    pub id: String,
    #[serde(rename = "k", alias = "key")]
    pub key: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub live: bool,
    #[serde(default)]
    pub kind: String,
}

/// One playlist login's streams, as its account last said and this core last saw them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    pub name: String,
    pub allowed: usize,
    pub used: usize,
}

/// What this device may claim now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capacity {
    /// Paid panes still free, capped by `device_max`. Free and own panes fill the rest to `device_max`.
    pub panes: usize,
    pub device_max: usize,
    pub limits: Vec<Limit>,
    pub note: Option<String>,
}

/// A pane that was accepted, as the POST answer names it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Accepted {
    pub id: String,
    #[serde(rename = "k")]
    pub key: String,
    pub source: Source,
}

/// The answer to claiming a device's set of panes.
#[derive(Clone, Debug, PartialEq)]
pub struct Claimed {
    pub accepted: Vec<Accepted>,
    pub rejected: Vec<(String, Why)>,
    pub capacity: Capacity,
    pub note: Option<String>,
}

/// One claimed pane kept in memory. `login` is Some only for a playlist stream.
#[derive(Clone, Debug)]
struct Held {
    id: String,
    key: String,
    source: Source,
    login: Option<String>,
    title: String,
    detail: String,
    live: bool,
}

/// A login as capacity sees it before this call's claims; `used` counts rows and other sessions' claims.
#[derive(Clone, Debug)]
struct Login {
    key: String,
    name: String,
    allowed: usize,
    used: usize,
}

/// A pane resolved against this core: key known, login found, holder fetched if it might be in the way.
#[derive(Clone, Debug)]
struct Candidate {
    asked: Asked,
    source: Source,
    login: Option<String>,
    holder: Option<Value>,
    valid: bool,
}

/// `decide`'s outcome, including the claimed rows to keep.
struct Decision {
    accepted: Vec<Accepted>,
    held: Vec<Held>,
    rejected: Vec<(String, Why)>,
    capacity: Capacity,
    note: Option<String>,
}

/// What key a media key names: a playlist's stream (by its playlist uid), a free channel/film, or one of our own things.
#[derive(PartialEq, Eq, Debug)]
enum Key {
    Playlist,
    Free,
    Own,
}

/// Sessions by their own id: this core's in-memory claims. No timer, thread or file.
static SESSIONS: Mutex<BTreeMap<String, Vec<Held>>> = Mutex::new(BTreeMap::new());

fn key_of(key: &str) -> Option<Key> {
    if let Some(id) = key.strip_prefix("own:") {
        return (!id.is_empty()).then_some(Key::Own);
    }
    if key.starts_with("tor|") {
        let mut parts = key.split('|');
        let good = parts.next() == Some("tor")
            && parts.next().is_some_and(|s| !s.is_empty())
            && parts.next().is_some_and(|s| !s.is_empty())
            && parts.next().is_none();
        return good.then_some(Key::Own);
    }
    if let Some(rest) = key.strip_prefix("add|") {
        let parts: Vec<&str> = rest.splitn(3, '|').collect();
        if parts.len() != 3 || parts.iter().any(|s| s.is_empty()) {
            return None;
        }
        return Some(if parts[0] == crate::free::ADDON { Key::Free } else { Key::Own });
    }
    let mut parts = key.splitn(3, '|');
    let (kind, uid, rest) = (parts.next()?, parts.next()?, parts.next()?);
    if !matches!(kind, "movie" | "ep" | "live" | "past") || uid.is_empty() || rest.is_empty() {
        return None;
    }
    if kind == "ep" && !(rest.contains('/') && !rest.starts_with('/') && !rest.ends_with('/')) {
        return None;
    }
    Some(if uid == crate::free::UID { Key::Free } else { Key::Playlist })
}

/// A media key's source and (for a playlist) its login. None: not a key this core knows how to play.
fn place(core: &Core, key: &str) -> Option<(Source, Option<String>)> {
    match key_of(key)? {
        Key::Own => Some((Source::Own, None)),
        Key::Free => Some((Source::Free, None)),
        Key::Playlist => core.api.login_of_key(core, key).map(|l| (Source::Login, Some(l))),
    }
}

/// How many streams of `login` are already in use by rows and other devices, not by our own gate sends: our panes are
/// counted from the registry instead, so a claimed pane that is already playing is not counted twice.
fn carried(login: &str) -> usize {
    let held = crate::api::gate::GATE
        .held()
        .into_iter()
        .filter(|h| h.login == login && matches!(h.kind, Use::Play | Use::Preview))
        .count();
    crate::logins::watching(login).saturating_sub(held)
}

/// The enabled paid logins with their cached allowances and what was already in use.
fn accounts(core: &Core) -> Vec<Login> {
    core.provider
        .logins()
        .into_iter()
        .map(|(key, name, _)| {
            let used = carried(&key);
            Login { allowed: core.provider.streams_allowed(&key).max(1), key, name, used }
        })
        .collect()
}

fn claim_counts(sessions: &BTreeMap<String, Vec<Held>>, except: Option<&str>) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for (session, held) in sessions {
        if Some(session.as_str()) == except {
            continue;
        }
        for h in held.iter().filter(|h| h.source == Source::Login) {
            if let Some(login) = &h.login {
                *out.entry(login.clone()).or_default() += 1;
            }
        }
    }
    out
}

/// Add the claims other sessions hold to each login's used count.
fn with_claims(logins: &[Login], sessions: &BTreeMap<String, Vec<Held>>, except: Option<&str>) -> Vec<Login> {
    let extra = claim_counts(sessions, except);
    logins
        .iter()
        .map(|l| Login { used: l.used.saturating_add(extra.get(&l.key).copied().unwrap_or(0)), ..l.clone() })
        .collect()
}

fn remember(sessions: &mut BTreeMap<String, Vec<Held>>, session: &str, held: Vec<Held>) {
    if held.is_empty() {
        sessions.remove(session);
    } else {
        sessions.insert(session.to_string(), held);
    }
}

fn forget(sessions: &mut BTreeMap<String, Vec<Held>>, session: &str) {
    sessions.remove(session);
}

/// A note when every paid slot is taken, naming the one-stream case when that is what limits the account.
fn room_note(limits: &[Limit]) -> Option<String> {
    let free: usize = limits.iter().map(|l| l.allowed.saturating_sub(l.used)).sum();
    if limits.is_empty() || free > 0 {
        return None;
    }
    Some(if limits.iter().any(|l| l.allowed <= 1) { ONE_STREAM.into() } else { ALL_USED.into() })
}

/// Judge a set of panes against the logins and the device cap. Pure: no lock, no provider and no clock.
fn decide(logins: &[Login], device_max: usize, panes: &[Candidate]) -> Decision {
    let device_max = device_max.clamp(1, MAX_PANES);
    let mut used: Vec<usize> = logins.iter().map(|l| l.used).collect();
    let mut took = vec![false; logins.len()];
    let mut limited = vec![false; logins.len()];
    let (mut accepted, mut held, mut rejected) = (Vec::new(), Vec::new(), Vec::new());
    let mut ids = HashSet::new();
    let mut grace = false;
    let has_free = panes.iter().any(|p| p.valid && p.login.is_none() && matches!(p.source, Source::Free | Source::Own));
    for p in panes {
        let id = p.asked.id.clone();
        if id.is_empty() || !ids.insert(id.clone()) || !p.valid {
            rejected.push((id, Why::Busy));
            continue;
        }
        if accepted.len() >= device_max {
            rejected.push((id, Why::Busy));
            continue;
        }
        if let Some(login) = p.login.as_deref() {
            if p.source != Source::Login {
                rejected.push((id, Why::Busy));
                continue;
            }
            let Some(ix) = logins.iter().position(|l| l.key.as_str() == login) else {
                rejected.push((id, Why::Busy));
                continue;
            };
            if let Some(h) = &p.holder {
                rejected.push((id, Why::Holder(h.clone())));
                continue;
            }
            let allowed = logins[ix].allowed.max(1);
            let take = if used[ix] < allowed {
                Some(false)
            } else if accepted.is_empty() && !grace && !has_free {
                Some(true)
            } else {
                None
            };
            let Some(caught) = take else {
                limited[ix] = true;
                rejected.push((id, Why::Limit));
                continue;
            };
            used[ix] += 1;
            grace |= caught;
            took[ix] = true;
            let (key, source) = (p.asked.key.clone(), Source::Login);
            accepted.push(Accepted { id: id.clone(), key: key.clone(), source });
            held.push(Held { id, key, source, login: Some(login.to_string()), title: p.asked.title.clone(), detail: p.asked.detail.clone(), live: p.asked.live });
        } else {
            let source = match p.source {
                Source::Free => Source::Free,
                Source::Own => Source::Own,
                Source::Login => {
                    rejected.push((id, Why::Busy));
                    continue;
                }
            };
            let (key, source) = (p.asked.key.clone(), source);
            accepted.push(Accepted { id: id.clone(), key: key.clone(), source });
            held.push(Held { id, key, source, login: None, title: p.asked.title.clone(), detail: p.asked.detail.clone(), live: p.asked.live });
        }
    }
    let limits: Vec<Limit> = logins
        .iter()
        .enumerate()
        .map(|(i, l)| Limit { name: l.name.clone(), allowed: l.allowed.max(1), used: used[i] })
        .collect();
    let free: usize = limits.iter().map(|l| l.allowed.saturating_sub(l.used)).sum();
    let one = logins.iter().enumerate().any(|(i, l)| l.allowed.max(1) <= 1 && (took[i] || limited[i]));
    let note = if panes.is_empty() {
        None
    } else if one {
        Some(ONE_STREAM.to_string())
    } else if grace || limited.iter().any(|b| *b) || (took.iter().any(|b| *b) && free == 0) {
        Some(ALL_USED.to_string())
    } else {
        room_note(&limits)
    };
    let capacity = Capacity { panes: device_max.min(free), device_max, limits, note: room_note(&limits) };
    Decision { accepted, held, rejected, capacity, note }
}

/// Resolve the asked panes and fetch a holder only for logins with no free slot: a holder means another device fills it.
fn resolve(core: &Core, panes: &[Asked], logins: &[Login], base: &[Login]) -> Vec<Candidate> {
    let mut holders: BTreeMap<String, Value> = BTreeMap::new();
    panes
        .iter()
        .map(|a| {
            let Some((source, login)) = place(core, &a.key) else {
                return Candidate { asked: a.clone(), source: Source::Own, login: None, holder: None, valid: false };
            };
            let valid = match (&source, &login) {
                (Source::Login, Some(l)) => logins.iter().any(|x| &x.key == l),
                (Source::Login, None) => false,
                _ => true,
            };
            let full = valid && login.as_ref().is_some_and(|l| base.iter().any(|x| &x.key == l && x.used >= x.allowed));
            let holder = if full {
                let l = login.as_ref().unwrap();
                let h = holders.entry(l.clone()).or_insert_with(|| crate::logins::holder(core, &a.key).unwrap_or(Value::Null));
                (!h.is_null()).then(|| (*h).clone())
            } else {
                None
            };
            Candidate { asked: a.clone(), source, login, holder, valid }
        })
        .collect()
}

/// What this device can claim now, read only from cached allowances, `provider.logins()` and local login rows.
pub fn capacity(core: &Core, device_max: usize) -> Capacity {
    let logins = accounts(core);
    let sessions = SESSIONS.lock().unwrap();
    let tally = with_claims(&logins, &sessions, None);
    decide(&tally, device_max, &[]).capacity
}

/// Replace `session`'s claimed panes with the accepted ones, releasing what is left out. Claiming opens nothing.
pub fn claim(core: &Core, session: &str, device_max: usize, panes: Vec<Asked>) -> Claimed {
    let logins = accounts(core);
    let base = {
        let sessions = SESSIONS.lock().unwrap();
        with_claims(&logins, &sessions, Some(session))
    };
    let candidates = resolve(core, &panes, &logins, &base);
    let mut sessions = SESSIONS.lock().unwrap();
    let tally = with_claims(&logins, &sessions, Some(session));
    let Decision { accepted, held, rejected, capacity, note } = decide(&tally, device_max, &candidates);
    remember(&mut sessions, session, held);
    Claimed { accepted, rejected, note: note.or_else(|| capacity.note.clone()), capacity }
}

/// Release a session's claims. Unknown or already empty sessions are a no-op.
pub fn release(_core: &Core, session: &str) {
    let mut sessions = SESSIONS.lock().unwrap();
    forget(&mut sessions, session);
}

/// One claimed pane as the logins table rows take it (the id is prefixed `mv:`), or None for free and own things.
fn open_row(held: &Held, who: Value) -> Option<Open> {
    if held.source != Source::Login || held.login.is_none() {
        return None;
    }
    let playlist = held.key.split('|').nth(1).filter(|p| !p.is_empty())?.to_string();
    Some(Open {
        id: format!("mv:{}", held.id),
        kind: Use::Play,
        playlist,
        title: held.title.clone(),
        detail: held.detail.clone(),
        paused: None,
        live: held.live,
        who,
        art: Value::Null,
    })
}

/// This core's claimed playlist panes, as rows for `logins.rs`'s `here`; free and own panes take no login row.
pub fn opens(core: &Core) -> Vec<Open> {
    let who = core.link.who();
    let sessions = SESSIONS.lock().unwrap();
    sessions
        .values()
        .flatten()
        .filter_map(|h| open_row(h, who.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn login(key: &str, name: &str, allowed: usize, used: usize) -> Login {
        Login { key: key.into(), name: name.into(), allowed, used }
    }

    fn asked(id: &str, key: &str) -> Asked {
        Asked { id: id.into(), key: key.into(), title: "A title".into(), detail: String::new(), live: false, kind: "live".into() }
    }

    fn pane(id: &str, key: &str, source: Source, login: Option<&str>, valid: bool) -> Candidate {
        Candidate { asked: asked(id, key), source, login: login.map(str::to_string), holder: None, valid }
    }

    /// A stream of the login's account, its key shaped as the provider's media keys are.
    fn paid(id: &str, login: &str) -> Candidate {
        pane(id, &format!("movie|{login}|{id}"), Source::Login, Some(login), true)
    }

    #[test]
    fn two_plus_one_logins_allow_three_and_the_device_caps_at_four_or_two() {
        let logins = vec![login("a", "Playlist A", 2, 0), login("b", "Playlist B", 1, 0)];
        let empty = BTreeMap::new();
        assert_eq!(capacity_from(&logins, &empty, 4).panes, 3);
        assert_eq!(capacity_from(&logins, &empty, 2).panes, 2);
        let panes = [paid("p0", "a"), paid("p1", "a"), paid("p2", "b"), paid("p3", "b")];
        let mut sessions = BTreeMap::new();
        let pc = claim_into(&mut sessions, &logins, 4, "s1", &panes);
        assert_eq!(pc.accepted.len(), 3, "2 + 1 paid slots, the fourth is refused");
        assert_eq!(pc.rejected, vec![("p3".to_string(), Why::Limit)]);
        let mut phone = BTreeMap::new();
        let got = claim_into(&mut phone, &logins, 2, "s1", &panes);
        assert_eq!(got.accepted.len(), 2, "a phone stops at two panes");
        assert_eq!(got.capacity.device_max, 2);
        assert_eq!(got.rejected.len(), 2);
        assert!(got.rejected.iter().all(|(_, w)| *w == Why::Busy), "over the device cap is busy, not a playlist limit");
    }

    #[test]
    fn free_channels_and_own_files_need_no_playlist_slot() {
        let logins = vec![login("a", "Playlist A", 1, 0)];
        let panes = [
            paid("p0", "a"),
            pane("p1", "live|free|nasa", Source::Free, None, true),
            pane("p2", "own:film-1", Source::Own, None, true),
        ];
        let got = decide(&logins, 4, &panes);
        assert_eq!(got.accepted.len(), 3);
        assert_eq!(got.capacity.limits[0].used, 1, "only the playlist pane takes a slot");
        assert_eq!(got.accepted.iter().map(|a| a.source).collect::<Vec<_>>(), vec![Source::Login, Source::Free, Source::Own]);
        assert_eq!((key_of("live|free|nasa"), key_of("add|free|movie:1|pick"), key_of("own:12")), (Some(Key::Free), Some(Key::Free), Some(Key::Own)));
        assert_eq!(key_of("movie|p|1"), Some(Key::Playlist));
    }

    #[test]
    fn one_allowed_stream_takes_one_pane_explains_itself_and_limits_the_second() {
        let logins = vec![login("a", "Playlist A", 1, 0)];
        let panes = [paid("p0", "a"), paid("p1", "a")];
        let got = decide(&logins, 4, &panes);
        assert_eq!(got.accepted.len(), 1);
        assert_eq!(got.accepted[0].id, "p0");
        assert_eq!(got.rejected, vec![("p1".to_string(), Why::Limit)]);
        assert_eq!(got.note.as_deref(), Some(ONE_STREAM));
        assert_eq!(got.capacity.panes, 0);
    }

    #[test]
    fn with_no_paid_slot_free_the_first_paid_pane_is_taken_and_a_note_says_why() {
        let logins = vec![login("a", "Playlist A", 1, 1)];
        let panes = [paid("p0", "a"), paid("p1", "a")];
        let got = decide(&logins, 4, &panes);
        assert_eq!(got.accepted.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["p0"]);
        assert_eq!(got.rejected, vec![("p1".to_string(), Why::Limit)]);
        assert_eq!(got.note.as_deref(), Some(ONE_STREAM));
        let mixed = [paid("p0", "a"), pane("p1", "live|free|nasa", Source::Free, None, true)];
        let got = decide(&logins, 4, &mixed);
        assert_eq!(got.accepted.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["p1"], "a free pane present takes the room instead of a paid one");
        assert_eq!(got.rejected, vec![("p0".to_string(), Why::Limit)]);
    }

    #[test]
    fn replacing_or_removing_a_session_frees_its_slots() {
        let logins = vec![login("a", "Playlist A", 2, 0)];
        let mut sessions = BTreeMap::new();
        let one = [paid("p0", "a")];
        let first = claim_into(&mut sessions, &logins, 4, "s1", &one);
        assert_eq!(first.accepted.len(), 1);
        assert_eq!(first.capacity.limits[0].used, 1);
        let replaced = claim_into(&mut sessions, &logins, 4, "s1", &[paid("p1", "a"), paid("p2", "a")]);
        assert_eq!(replaced.accepted.len(), 2, "the old pane is not counted against its own replacement");
        assert_eq!(replaced.capacity.limits[0].used, 2);
        let other = claim_into(&mut sessions, &logins, 4, "s2", &one);
        assert_eq!(other.accepted.len(), 1);
        assert_eq!(other.capacity.limits[0].used, 3, "another session sees the first session's claims");
        let cleared = claim_into(&mut sessions, &logins, 4, "s1", &[]);
        assert!(cleared.accepted.is_empty() && cleared.rejected.is_empty());
        assert!(!sessions.contains_key("s1"), "an empty list clears the session");
        forget(&mut sessions, "s2");
        assert_eq!(capacity_from(&logins, &sessions, 4).limits[0].used, 0, "released slots come back");
    }

    #[test]
    fn another_devices_holder_is_kept_and_the_pane_is_rejected() {
        let logins = vec![login("a", "Playlist A", 1, 1)];
        let holder = json!({ "device": "tv-1", "name": "Living room TV", "title": "Dune", "paused": false, "canStop": true });
        let mut p = paid("p0", "a");
        p.holder = Some(holder.clone());
        let got = decide(&logins, 4, &[p]);
        assert_eq!(got.accepted.len(), 0);
        assert_eq!(got.rejected, vec![("p0".to_string(), Why::Holder(holder))], "the in-use card's holder is preserved");
    }

    #[test]
    fn an_unknown_media_key_is_rejected_without_a_slot() {
        for bad in ["", "garbage", "movie|p", "ep|p|series", "own:", "add|free|movie:1", "tor|title|"] {
            assert_eq!(key_of(bad), None, "{bad:?}");
        }
        let logins = vec![login("a", "Playlist A", 1, 0)];
        let bad = [
            pane("p0", "garbage", Source::Own, None, false),
            pane("p1", "own:fine", Source::Own, None, true),
            pane("p1", "own:other", Source::Own, None, true),
        ];
        let got = decide(&logins, 4, &bad);
        assert_eq!(got.accepted.len(), 1);
        assert_eq!(got.rejected, vec![("p0".to_string(), Why::Busy), ("p1".to_string(), Why::Busy)], "an unknown key or a reused id is refused");
    }

    #[test]
    fn capacity_reads_the_cached_counts_it_is_given_and_nothing_else() {
        let logins = vec![login("a", "Playlist A", 2, 1), login("b", "Playlist B", 1, 0)];
        let empty = BTreeMap::new();
        let c = capacity_from(&logins, &empty, 4);
        assert_eq!(c.panes, 2, "one free on A and one on B");
        assert_eq!(c.device_max, 4);
        assert_eq!(c.limits, vec![Limit { name: "Playlist A".into(), allowed: 2, used: 1 }, Limit { name: "Playlist B".into(), allowed: 1, used: 0 }]);
        assert_eq!(c.note, None);
        let phone = capacity_from(&logins, &empty, 2);
        assert_eq!(phone.panes, 2);
        let full = capacity_from(&[login("a", "Playlist A", 1, 1)], &empty, 4);
        assert_eq!((full.panes, full.note.as_deref()), (0, Some(ONE_STREAM)));
        assert_eq!(capacity_from(&[], &empty, 4).note, None, "no paid logins: free and own panes still fill the device cap");
    }

    #[test]
    fn a_claimed_pane_becomes_a_login_row_with_its_own_id() {
        let mut sessions = BTreeMap::new();
        let logins = vec![login("a", "Playlist A", 2, 0)];
        claim_into(&mut sessions, &logins, 4, "s1", &[paid("p0", "a")]);
        let held: Vec<&Held> = sessions.values().flatten().collect();
        assert_eq!(held.len(), 1);
        let open = open_row(held[0], Value::Null).unwrap();
        assert_eq!((open.id.as_str(), open.playlist.as_str(), open.kind), ("mv:p0", "a", Use::Play));
        assert!(open_row(&Held { source: Source::Free, ..held[0].clone() }, Value::Null).is_none());
    }

    /// Register the accepted claims, as `claim` does around the pure judge.
    fn claim_into(
        sessions: &mut BTreeMap<String, Vec<Held>>,
        logins: &[Login],
        device_max: usize,
        session: &str,
        panes: &[Candidate],
    ) -> Claimed {
        let tally = with_claims(logins, sessions, Some(session));
        let Decision { accepted, held, rejected, capacity, note } = decide(&tally, device_max, panes);
        remember(sessions, session, held);
        Claimed { accepted, rejected, note: note.or_else(|| capacity.note.clone()), capacity }
    }

    fn capacity_from(logins: &[Login], sessions: &BTreeMap<String, Vec<Held>>, device_max: usize) -> Capacity {
        let tally = with_claims(logins, sessions, None);
        decide(&tally, device_max, &[]).capacity
    }
}
