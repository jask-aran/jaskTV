//! Several streams at once on one device: how many its playlists' accounts allow, who already has them, and which panes
//! this device has claimed. The session lives only in this process (no file, no account table): claiming reserves a slot
//! and opens nothing, so GET makes no provider request and POST starts no decoder. `/api/direct` still opens each pane,
//! and the existing gate and logins rows go on counting what plays.
//!
//! A login is `provider::source_key`, as in provider.rs and logins.rs. Free channels and your own files have no login
//! and take no slot; they fill whatever panes are left under the device's cap (four on a PC or TV, two on a phone).
//! A stream already playing here is counted once, by matching its key; nothing else is accepted above the login's
//! allowance. Another device's holder, from the same cached view used to count its streams, refuses only that pane.

use crate::logins::{Open, Use};
use crate::Core;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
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
    /// Unknown or missing media, reuse of an id, or the device is already at its pane cap.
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
    /// Paid panes still free, capped by the device spaces left after all retained panes. Free and own panes fill the rest.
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

/// A login as capacity sees it before this call's claims.
#[derive(Clone, Debug)]
struct Login {
    key: String,
    name: String,
    allowed: usize,
    /// Fresh other-device watchers in the cached view.
    remote: usize,
    /// The first of those, as the in-use card expects it.
    blocker: Option<Value>,
    /// Remote watchers plus local playback and gate streams already counted here.
    used: usize,
}

/// A pane resolved against this core's cached playlists, catalogue, channels and library.
#[derive(Clone, Debug)]
struct Candidate {
    asked: Asked,
    source: Source,
    login: Option<String>,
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

/// Sessions by their own id: this core's in-memory claims. No timer, thread or file.
static SESSIONS: Mutex<BTreeMap<String, Vec<Held>>> = Mutex::new(BTreeMap::new());

/// What a media key is checked against: cached playlists, catalogue, free channels and own files, never a provider.
trait Lookup {
    /// The enabled playlist's kind (XTREAM, M3U, STALKER).
    fn playlist(&self, uid: &str) -> Option<String>;
    /// The cached catalogue or channel lookup knows this provider key.
    fn known(&self, key: &str) -> bool;
    fn free_channel(&self, id: &str) -> bool;
    fn own(&self, key: &str, id: &str) -> bool;
    fn login(&self, key: &str) -> Option<String>;
}

struct CoreLookup<'a>(&'a Core);

impl Lookup for CoreLookup<'_> {
    fn playlist(&self, uid: &str) -> Option<String> {
        self.0.link.synced(|s| {
            let p = s.playlists.get(uid)?;
            if p["enabled"] == false {
                return None;
            }
            let kind = p["kind"].as_str()?;
            matches!(kind, "XTREAM" | "M3U" | "STALKER").then(|| kind.to_string())
        })
    }

    fn known(&self, key: &str) -> bool {
        self.0.api.known_key(self.0, key)
    }

    fn free_channel(&self, id: &str) -> bool {
        crate::free::channels().iter().any(|c| c.id == id)
    }

    fn own(&self, key: &str, _id: &str) -> bool {
        self.0.api.known_key(self.0, key)
    }

    fn login(&self, key: &str) -> Option<String> {
        self.0.api.login_of_key(self.0, key)
    }
}

/// A media key's source and (for a playlist) its login, or None when playback could not find it.
fn resolve(key: &str, look: &dyn Lookup) -> Option<(Source, Option<String>)> {
    if let Some(id) = key.strip_prefix("own:") {
        if id.is_empty() || !look.own(key, id) {
            return None;
        }
        return Some((Source::Own, None));
    }
    if key.starts_with("tor|") {
        return look.known(key).then_some((Source::Own, None));
    }
    if let Some(rest) = key.strip_prefix("add|") {
        if !look.known(key) {
            return None;
        }
        let addon = rest.split('|').next()?;
        return Some((if addon == crate::free::ADDON { Source::Free } else { Source::Own }, None));
    }
    let mut parts = key.splitn(3, '|');
    let (kind, uid, rest) = (parts.next()?, parts.next()?, parts.next()?);
    if !matches!(kind, "movie" | "ep" | "live" | "past") || uid.is_empty() || rest.is_empty() {
        return None;
    }
    if kind == "live" && uid == crate::free::UID {
        return look.free_channel(rest).then_some((Source::Free, None));
    }
    let playlist_kind = look.playlist(uid)?;
    match kind {
        "movie" | "ep" => {
            crate::CastItem::from_key(key, "", 0, 0)?;
            if !look.known(key) {
                return None;
            }
        }
        "live" => {
            crate::CastItem::from_key(key, "", 0, 0)?;
            if playlist_kind == "XTREAM" && rest.parse::<u64>().is_err() {
                return None;
            }
            if !look.known(key) {
                return None;
            }
        }
        "past" => {
            if playlist_kind != "XTREAM" {
                return None;
            }
            let mut past = key.strip_prefix("past|")?.split('|');
            let (u, id, start, minutes) = (past.next()?, past.next()?, past.next()?, past.next()?);
            let numeric = id.parse::<u64>().is_ok() && start.parse::<i64>().is_ok() && minutes.parse::<i64>().is_ok();
            if u != uid || past.next().is_some() || !numeric {
                return None;
            }
        }
        _ => return None,
    }
    Some((Source::Login, look.login(key)?))
}

fn holder_row(core: &Core, row: Value) -> Value {
    let mut holder = row;
    let name = holder["name"].as_str().unwrap_or_default().to_string();
    let device = holder["device"].as_str().unwrap_or_default().to_string();
    holder["name"] = json!(crate::device::playback_name(&name, &device));
    holder["mine"] = json!(holder["who"]["id"] == core.link.profile().as_str());
    holder
}

/// Keys playing in this app's player (its single item and any multiview panes announced in presence), with their login.
fn playing(core: &Core) -> Vec<(String, String)> {
    let presence = crate::lanpeer::local_presence();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let items = presence["item"]
        .is_object()
        .then(|| presence["item"].clone())
        .into_iter()
        .chain(presence["panes"].as_array().into_iter().flatten().filter_map(|pane| pane.get("item").filter(|v| v.is_object()).cloned()));
    for value in items {
        let Ok(item) = serde_json::from_value::<crate::CastItem>(value) else { continue };
        let Some(key) = item.media_key() else { continue };
        let Some(login) = core.api.login_of_key(core, &key) else { continue };
        if seen.insert(key.clone()) {
            out.push((login, key));
        }
    }
    out
}

/// A gate stream and the app's player on one login are usually the same stream; count the larger, not the sum.
fn used_baseline(remote: usize, gates: usize, player: usize) -> usize {
    remote + gates.max(player)
}

/// The enabled paid logins with their cached allowances and what was already in use.
fn accounts(core: &Core, table: &Value, playing: &[(String, String)]) -> Vec<Login> {
    let gates = crate::api::gate::GATE.held();
    core.provider
        .logins()
        .into_iter()
        .map(|(key, name, uids)| {
            let allowed = core.provider.streams_allowed(&key).max(1);
            let uid = uids.first().map(String::as_str).unwrap_or_default();
            let (remote, blocker) = crate::logins::watchers(table, core, uid)
                .map(|(n, first)| (n, first.map(|row| holder_row(core, row))))
                .unwrap_or((0, None));
            let gate = gates.iter().filter(|h| h.login == key && matches!(h.kind, Use::Play | Use::Preview)).count();
            let player = playing.iter().filter(|p| p.0.as_str() == key.as_str()).count();
            let used = used_baseline(remote, gate, player);
            Login { key, name, allowed, remote, blocker, used }
        })
        .collect()
}

fn claim_counts(sessions: &BTreeMap<String, Vec<Held>>, except: Option<&str>, playing: &[(String, String)]) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for (session, held) in sessions {
        if Some(session.as_str()) == except {
            continue;
        }
        for h in held.iter().filter(|h| h.source == Source::Login) {
            let Some(login) = &h.login else { continue };
            if playing.iter().any(|(l, k)| l == login && k == &h.key) {
                continue;
            }
            *out.entry(login.clone()).or_default() += 1;
        }
    }
    out
}

/// Add the claims other sessions hold to each login's used count.
fn with_claims(logins: &[Login], sessions: &BTreeMap<String, Vec<Held>>, except: Option<&str>, playing: &[(String, String)]) -> Vec<Login> {
    let extra = claim_counts(sessions, except, playing);
    logins
        .iter()
        .map(|l| Login { used: l.used.saturating_add(extra.get(&l.key).copied().unwrap_or(0)), ..l.clone() })
        .collect()
}

/// All retained panes (paid, free and own) on this device, less one session when it is being replaced.
fn retained(sessions: &BTreeMap<String, Vec<Held>>, except: Option<&str>) -> usize {
    sessions.iter().filter(|(s, _)| Some(s.as_str()) != except).map(|(_, held)| held.len()).sum()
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

/// Judge a set of panes against the logins, the device cap and the panes already retained. Pure.
fn decide(logins: &[Login], device_max: usize, kept: usize, playing: &[(String, String)], panes: &[Candidate]) -> Decision {
    let device_max = device_max.clamp(1, MAX_PANES);
    let mut used: Vec<usize> = logins.iter().map(|l| l.used).collect();
    let mut took = vec![false; logins.len()];
    let mut limited = vec![false; logins.len()];
    let (mut accepted, mut held, mut rejected) = (Vec::new(), Vec::new(), Vec::new());
    let mut ids = HashSet::new();
    for p in panes {
        let id = p.asked.id.clone();
        if id.is_empty() || !ids.insert(id.clone()) || !p.valid {
            rejected.push((id, Why::Busy));
            continue;
        }
        if kept + accepted.len() >= device_max {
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
            let already = playing.iter().any(|(l, k)| l.as_str() == login && k == &p.asked.key);
            let allowed = logins[ix].allowed.max(1);
            if !already {
                if used[ix] >= allowed {
                    if logins[ix].remote > 0 {
                        if let Some(holder) = &logins[ix].blocker {
                            rejected.push((id, Why::Holder(holder.clone())));
                            continue;
                        }
                    }
                    limited[ix] = true;
                    rejected.push((id, Why::Limit));
                    continue;
                }
                used[ix] += 1;
            }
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
    let spaces = device_max.saturating_sub(kept + accepted.len());
    let panes_left = spaces.min(free);
    let one = logins.iter().enumerate().any(|(i, l)| l.allowed.max(1) <= 1 && (took[i] || limited[i]));
    let note = if panes.is_empty() {
        None
    } else if one {
        Some(ONE_STREAM.to_string())
    } else if limited.iter().any(|b| *b) || (took.iter().any(|b| *b) && free == 0) {
        Some(ALL_USED.to_string())
    } else {
        room_note(&limits)
    };
    let capacity = Capacity { panes: panes_left, device_max, limits, note: room_note(&limits) };
    Decision { accepted, held, rejected, capacity, note }
}

/// This core's cached rows alone: no home server, no provider refresh and no decoder.
pub fn capacity(core: &Core, device_max: usize) -> Capacity {
    let playing = playing(core);
    let table = crate::logins::snapshot_local(core);
    let logins = accounts(core, &table, &playing);
    let sessions = SESSIONS.lock().unwrap();
    let kept = retained(&sessions, None);
    let tally = with_claims(&logins, &sessions, None, &playing);
    decide(&tally, device_max, kept, &playing, &[]).capacity
}

/// Replace `session`'s claimed panes with the accepted ones, releasing what is left out. Claiming opens nothing.
pub fn claim(core: &Core, session: &str, device_max: usize, panes: Vec<Asked>) -> Claimed {
    let playing = playing(core);
    let table = crate::logins::snapshot(core);
    let logins = accounts(core, &table, &playing);
    let look = CoreLookup(core);
    let candidates: Vec<Candidate> = panes
        .iter()
        .map(|asked| match resolve(&asked.key, &look) {
            Some((source, login)) => Candidate { asked: asked.clone(), source, login, valid: true },
            None => Candidate { asked: asked.clone(), source: Source::Own, login: None, valid: false },
        })
        .collect();
    let mut sessions = SESSIONS.lock().unwrap();
    claim_into(&mut sessions, &logins, device_max, session, &playing, &candidates)
}

fn claim_into(
    sessions: &mut BTreeMap<String, Vec<Held>>,
    logins: &[Login],
    device_max: usize,
    session: &str,
    playing: &[(String, String)],
    panes: &[Candidate],
) -> Claimed {
    let kept = retained(sessions, Some(session));
    let tally = with_claims(logins, sessions, Some(session), playing);
    let Decision { accepted, held, rejected, capacity, note } = decide(&tally, device_max, kept, playing, panes);
    remember(sessions, session, held);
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

    fn login(key: &str, name: &str, allowed: usize, used: usize) -> Login {
        Login { key: key.into(), name: name.into(), allowed, remote: 0, blocker: None, used }
    }

    fn asked(id: &str, key: &str) -> Asked {
        Asked { id: id.into(), key: key.into(), title: "A title".into(), detail: String::new(), live: false, kind: "live".into() }
    }

    fn pane(id: &str, key: &str, source: Source, login: Option<&str>, valid: bool) -> Candidate {
        Candidate { asked: asked(id, key), source, login: login.map(str::to_string), valid }
    }

    /// A stream of the login's account, its key shaped as the provider's media keys are.
    fn paid(id: &str, login: &str) -> Candidate {
        pane(id, &format!("movie|{login}|{id}"), Source::Login, Some(login), true)
    }

    fn capacity_from(logins: &[Login], sessions: &BTreeMap<String, Vec<Held>>, playing: &[(String, String)], device_max: usize) -> Capacity {
        let kept = retained(sessions, None);
        let tally = with_claims(logins, sessions, None, playing);
        decide(&tally, device_max, kept, playing, &[]).capacity
    }

    #[test]
    fn two_plus_one_logins_allow_three_and_the_device_caps_at_four_or_two() {
        let logins = vec![login("a", "Playlist A", 2, 0), login("b", "Playlist B", 1, 0)];
        let empty = BTreeMap::new();
        assert_eq!(capacity_from(&logins, &empty, &[], 4).panes, 3);
        assert_eq!(capacity_from(&logins, &empty, &[], 2).panes, 2);
        let panes = [paid("p0", "a"), paid("p1", "a"), paid("p2", "b"), paid("p3", "b")];
        let mut sessions = BTreeMap::new();
        let pc = claim_into(&mut sessions, &logins, 4, "s1", &[], &panes);
        assert_eq!(pc.accepted.len(), 3, "2 + 1 paid slots, the fourth is refused");
        assert_eq!(pc.rejected, vec![("p3".to_string(), Why::Limit)]);
        let mut phone = BTreeMap::new();
        let got = claim_into(&mut phone, &logins, 2, "s1", &[], &panes);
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
        let got = decide(&logins, 4, 0, &[], &panes);
        assert_eq!(got.accepted.len(), 3);
        assert_eq!(got.capacity.limits[0].used, 1, "only the playlist pane takes a slot");
        assert_eq!(got.accepted.iter().map(|a| a.source).collect::<Vec<_>>(), vec![Source::Login, Source::Free, Source::Own]);
    }

    #[test]
    fn one_allowed_stream_takes_one_pane_explains_itself_and_limits_the_second() {
        let logins = vec![login("a", "Playlist A", 1, 0)];
        let panes = [paid("p0", "a"), paid("p1", "a")];
        let got = decide(&logins, 4, 0, &[], &panes);
        assert_eq!(got.accepted.len(), 1);
        assert_eq!(got.accepted[0].id, "p0");
        assert_eq!(got.rejected, vec![("p1".to_string(), Why::Limit)]);
        assert_eq!(got.note.as_deref(), Some(ONE_STREAM));
        assert_eq!(got.capacity.panes, 0);
        let mixed = [paid("p0", "a"), pane("p1", "live|free|nasa", Source::Free, None, true)];
        let got = decide(&logins, 4, 0, &[], &[paid("p0", "a"), paid("p1", "a"), pane("p2", "live|free|nasa", Source::Free, None, true)]);
        assert_eq!(got.accepted.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["p0"]);
        assert_eq!(got.rejected.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), vec!["p1", "p2"], "device cap stops free panes too");
        let one = decide(&logins, 4, 0, &[], &mixed);
        assert_eq!(one.accepted.len(), 2);
    }

    #[test]
    fn replacing_or_removing_a_session_frees_its_slots_without_overbooking() {
        let logins = vec![login("a", "Playlist A", 2, 0)];
        let mut sessions = BTreeMap::new();
        let one = [paid("p0", "a")];
        let first = claim_into(&mut sessions, &logins, 4, "s1", &[], &[paid("p1", "a"), paid("p2", "a")]);
        assert_eq!(first.accepted.len(), 2);
        let other = claim_into(&mut sessions, &logins, 4, "s2", &[], &one);
        assert!(other.accepted.is_empty(), "another session may not overbook a full login");
        assert_eq!(other.rejected, vec![("p0".to_string(), Why::Limit)]);
        assert_eq!(other.capacity.limits[0].used, 2);
        let replaced = claim_into(&mut sessions, &logins, 4, "s1", &[], &[paid("p3", "a")]);
        assert_eq!(replaced.accepted.len(), 1, "the session's own old panes are released first");
        assert_eq!(replaced.capacity.limits[0].used, 1);
        let cleared = claim_into(&mut sessions, &logins, 4, "s1", &[], &[]);
        assert!(cleared.accepted.is_empty() && cleared.rejected.is_empty());
        assert!(!sessions.contains_key("s1"), "an empty list clears the session");
        forget(&mut sessions, "s2");
        assert_eq!(capacity_from(&logins, &sessions, &[], 4).limits[0].used, 0, "released slots come back");
        let one = vec![login("a", "Playlist A", 1, 0)];
        let mut sessions = BTreeMap::new();
        assert_eq!(claim_into(&mut sessions, &one, 4, "s1", &[], &[paid("p0", "a")]).accepted.len(), 1);
        let second = claim_into(&mut sessions, &one, 4, "s2", &[], &[paid("p1", "a")]);
        assert!(second.accepted.is_empty(), "two sessions may not both take the first stream");
        assert_eq!(second.rejected, vec![("p1".to_string(), Why::Limit)]);
        assert_eq!(second.capacity.limits[0].used, 1);
    }

    #[test]
    fn an_already_playing_stream_is_kept_once_and_another_cannot_take_its_slot() {
        let key = "live|a|1".to_string();
        let logins = vec![login("a", "Playlist A", 1, used_baseline(0, 1, 1))];
        let playing = vec![("a".to_string(), key.clone())];
        assert_eq!(logins[0].used, 1, "the gate play and the player are one stream");
        let mut sessions = BTreeMap::new();
        let kept = claim_into(&mut sessions, &logins, 4, "s1", &playing, &[pane("p0", &key, Source::Login, Some("a"), true)]);
        assert_eq!(kept.accepted.len(), 1);
        assert_eq!(kept.capacity.limits[0].used, 1, "the playing stream is counted once");
        assert_eq!(kept.note.as_deref(), Some(ONE_STREAM));
        let other = claim_into(&mut sessions, &logins, 4, "s1", &playing, &[pane("p0", "live|a|2", Source::Login, Some("a"), true)]);
        assert!(other.accepted.is_empty(), "a different key may not take the occupied slot");
        assert_eq!(other.rejected, vec![("p0".to_string(), Why::Limit)]);
        assert_eq!(used_baseline(0, 1, 0), 1, "a core-run ffmpeg stream with no player is still counted");
        assert_eq!(used_baseline(1, 0, 0), 1, "a remote watcher is counted");
        assert_eq!(used_baseline(0, 0, 1), 1, "a player with no gate hold is counted");
    }

    #[test]
    fn a_remote_watcher_blocks_the_pane_it_fills_and_is_shown_as_the_holder() {
        let holder = json!({ "device": "tv-1", "name": "Living room TV", "title": "Dune", "paused": false, "canStop": true });
        let logins = vec![Login { key: "a".into(), name: "Playlist A".into(), allowed: 2, remote: 1, blocker: Some(holder.clone()), used: 1 }];
        let got = decide(&logins, 4, 0, &[], &[paid("p0", "a"), paid("p1", "a")]);
        assert_eq!(got.accepted.len(), 1);
        assert_eq!(got.rejected, vec![("p1".to_string(), Why::Holder(holder))], "the second pane needs the TV's slot");
        let one = vec![Login { key: "a".into(), name: "Playlist A".into(), allowed: 1, remote: 1, blocker: Some(json!({ "device": "tv-1" })), used: 1 }];
        let got = decide(&one, 4, 0, &[], &[paid("p0", "a")]);
        assert!(got.accepted.is_empty());
        assert!(matches!(&got.rejected[..], [(id, Why::Holder(_))] if id == "p0"), "a home-server holder missing from local rows is used");
    }

    #[test]
    fn a_full_phone_reports_no_space_left_for_paid_or_free_panes() {
        let logins = vec![login("a", "Playlist A", 4, 0)];
        let mut phone = BTreeMap::new();
        let two_paid = claim_into(&mut phone, &logins, 2, "s1", &[], &[paid("p0", "a"), paid("p1", "a")]);
        assert_eq!(two_paid.accepted.len(), 2);
        assert_eq!(two_paid.capacity.panes, 0, "the phone is full after a paid claim");
        assert_eq!(capacity_from(&logins, &phone, &[], 2).panes, 0);
        let mut phone = BTreeMap::new();
        let two_free = claim_into(&mut phone, &logins, 2, "s1", &[], &[
            pane("p0", "live|free|nasa", Source::Free, None, true),
            pane("p1", "own:film", Source::Own, None, true),
        ]);
        assert_eq!(two_free.accepted.len(), 2);
        assert_eq!(two_free.capacity.panes, 0, "free panes fill the phone too");
        assert_eq!(capacity_from(&logins, &phone, &[], 2).panes, 0);
        assert_eq!(claim_into(&mut BTreeMap::new(), &logins, 2, "s1", &[], &[paid("p0", "a"), paid("p1", "a"), paid("p2", "a")]).accepted.len(), 2);
    }

    #[test]
    fn keys_must_exist_in_the_playlist_catalogue_channel_or_library() {
        struct Fake {
            playlists: BTreeMap<String, String>,
            known: HashSet<String>,
            channels: HashSet<String>,
            own: HashSet<String>,
        }
        impl Lookup for Fake {
            fn playlist(&self, uid: &str) -> Option<String> { self.playlists.get(uid).cloned() }
            fn known(&self, key: &str) -> bool { self.known.contains(key) }
            fn free_channel(&self, id: &str) -> bool { self.channels.contains(id) }
            fn own(&self, _key: &str, id: &str) -> bool { self.own.contains(id) }
            fn login(&self, _key: &str) -> Option<String> { Some("login-a".into()) }
        }
        let fake = Fake {
            playlists: BTreeMap::from([("p".to_string(), "XTREAM".to_string())]),
            known: HashSet::from(["live|p|7".to_string(), "movie|p|ok".to_string()]),
            channels: HashSet::from(["nasa".to_string()]),
            own: HashSet::from(["film-1".to_string()]),
        };
        assert_eq!(resolve("live|p|abc", &fake), None, "an Xtream stream id must be a number");
        assert_eq!(resolve("live|p|9", &fake), None, "a missing channel is not reserved");
        assert_eq!(resolve("movie|p|missing", &fake), None, "a missing catalogue item is not reserved");
        assert_eq!(resolve("own:missing", &fake), None, "a missing own file is not reserved");
        assert_eq!(resolve("live|q|7", &fake), None, "a disabled or missing playlist is refused");
        assert_eq!(resolve("live|p|7", &fake), Some((Source::Login, Some("login-a".into()))));
        assert_eq!(resolve("movie|p|ok", &fake), Some((Source::Login, Some("login-a".into()))));
        assert_eq!(resolve("live|free|nasa", &fake), Some((Source::Free, None)));
        assert_eq!(resolve("own:film-1", &fake), Some((Source::Own, None)));
    }

    #[test]
    fn a_full_login_claim_uses_the_cached_view_and_never_refreshes_the_provider() {
        let mut requests = 0;
        crate::logins::refresh_counts(false, || requests += 1);
        assert_eq!(requests, 0, "a cached holder lookup schedules no provider count");
        crate::logins::refresh_counts(true, || requests += 1);
        assert_eq!(requests, 1);
        let logins = vec![login("a", "Playlist A", 1, 1)];
        let mut sessions = BTreeMap::new();
        let got = claim_into(&mut sessions, &logins, 4, "s1", &[], &[paid("p0", "a")]);
        assert!(got.accepted.is_empty());
        assert_eq!(got.rejected, vec![("p0".to_string(), Why::Limit)]);
    }

    #[test]
    fn capacity_reads_the_cached_counts_it_is_given_and_nothing_else() {
        let logins = vec![login("a", "Playlist A", 2, 1), login("b", "Playlist B", 1, 0)];
        let empty = BTreeMap::new();
        let c = capacity_from(&logins, &empty, &[], 4);
        assert_eq!(c.panes, 2, "one free on A and one on B");
        assert_eq!(c.device_max, 4);
        assert_eq!(c.limits, vec![Limit { name: "Playlist A".into(), allowed: 2, used: 1 }, Limit { name: "Playlist B".into(), allowed: 1, used: 0 }]);
        assert_eq!(c.note, None);
        let phone = capacity_from(&logins, &empty, &[], 2);
        assert_eq!(phone.panes, 2);
        let full = capacity_from(&[login("a", "Playlist A", 1, 1)], &empty, &[], 4);
        assert_eq!((full.panes, full.note.as_deref()), (0, Some(ONE_STREAM)));
        assert_eq!(capacity_from(&[], &empty, &[], 4).note, None, "no paid logins: free and own panes still fill the device cap");
    }

    #[test]
    fn a_claimed_pane_becomes_a_login_row_with_its_own_id() {
        let mut sessions = BTreeMap::new();
        let logins = vec![login("a", "Playlist A", 2, 0)];
        claim_into(&mut sessions, &logins, 4, "s1", &[], &[paid("p0", "a")]);
        let held: Vec<&Held> = sessions.values().flatten().collect();
        assert_eq!(held.len(), 1);
        let open = open_row(held[0], Value::Null).unwrap();
        assert_eq!((open.id.as_str(), open.playlist.as_str(), open.kind), ("mv:p0", "a", Use::Play));
        assert!(open_row(&Held { source: Source::Free, ..held[0].clone() }, Value::Null).is_none());
    }
}
