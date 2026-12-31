//! Several streams at once on one device: how many its playlists' accounts allow, who already has them, and which panes
//! this device has claimed. The session lives only in this process (no file): claiming reserves a slot and opens nothing,
//! so GET makes no provider request and POST starts no decoder. When the account's home server answers, the claim is
//! reserved there too so two devices can't both take one login's last stream; without that authority a new paid slot is
//! refused. `/api/direct` still opens each pane, and the gate and logins rows go on counting what plays.
//!
//! A login is `provider::source_key`, as in provider.rs and logins.rs. Free channels and your own files have no login
//! and take no slot; they fill whatever panes are left under the device's cap (four on a PC or TV, two on a phone).
//! What plays here now is one list of (login, key): the gate's rows (catch-up too) joined with the app's player by key,
//! so nothing is counted twice. A playing key is used up by the first pane that asks for it, in any session; a second
//! pane with the same key costs a stream like any other. Nothing else is accepted above the login's allowance. Another
//! device's holder, from the same cached view used to count its streams, refuses only that pane.

use crate::logins::{Open, Use};
use crate::Core;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;

/// The most panes any device may claim at once.
const MAX_PANES: usize = 4;
const ONE_STREAM: &str = "This playlist allows one stream at a time. Close one, or add a free channel or your own file.";
const ALL_USED: &str = "No playlist stream is free right now. Close one, or add a free channel or your own file.";
const RELEASING: &str = "Your provider is still releasing a stream that just closed. This starts by itself in a few minutes.";
const UNRESERVED: &str = "No playlist stream can be reserved right now. Try again in a moment.";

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
    /// Other devices' reservations not yet opened.
    reserved: usize,
    /// The provider's fresh count of open streams, when it is fresh.
    counted: Option<usize>,
    /// Streams of ours that ended and may still be counted by the provider.
    ended: usize,
    /// Slots used on the login: rows, reservations, ended streams and the provider count reconciled together.
    used: usize,
    /// One of those slots is a closed stream the provider is still letting go.
    releasing: bool,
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

/// What claiming reads besides this file's own sessions, in one place, so a test can stand in for it and count what
/// asks a provider.
trait World: Lookup {
    /// What plays here now, as (login, key), once each.
    fn playing(&self) -> Vec<(String, String)>;
    /// The table of who watches. `remote`: the home server first. `refresh`: let the provider be asked again; claiming
    /// and reading capacity never do.
    fn view(&self, remote: bool, refresh: bool) -> Value;
    /// The enabled paid logins with their cached allowances; `used` is the other devices' count alone.
    fn accounts(&self, view: &Value) -> Vec<Login>;
    /// Asks the account-wide authority to replace this session's reservations with `panes`, returning the ids it
    /// allowed. None: the authority couldn't be reached, or its answer was not a proper list.
    fn reserve(&self, _session: &str, _panes: &[crate::logins::Reserving]) -> Option<Vec<String>> { None }
    /// Releases this session's reservations on the authority.
    fn release(&self, _session: &str) {}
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
fn resolve(key: &str, look: &(impl Lookup + ?Sized)) -> Option<(Source, Option<String>)> {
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
    Some((Source::Login, Some(look.login(key)?)))
}

fn holder_row(core: &Core, row: Value) -> Value {
    let mut holder = row;
    let name = holder["name"].as_str().unwrap_or_default().to_string();
    let device = holder["device"].as_str().unwrap_or_default().to_string();
    holder["name"] = json!(crate::device::playback_name(&name, &device));
    holder["mine"] = json!(holder["who"]["id"] == core.link.profile().as_str());
    holder
}

impl World for CoreLookup<'_> {
    fn playing(&self) -> Vec<(String, String)> {
        let core = self.0;
        let player: Vec<(String, String)> = presence_keys(&crate::lanpeer::local_presence()).into_iter().filter_map(|k| Some((core.api.login_of_key(core, &k)?, k))).collect();
        let gates = crate::api::gate::GATE
            .held()
            .into_iter()
            .filter_map(|h| {
                let key = h.key.clone()?;
                let claimed = player.iter().any(|(l, k)| *l == h.login && *k == key);
                crate::logins::hold_counts(core, &h, claimed).then_some((h.login, key))
            })
            .collect();
        join(gates, player)
    }

    fn view(&self, remote: bool, refresh: bool) -> Value {
        crate::logins::table_view(self.0, remote, refresh)
    }

    fn accounts(&self, view: &Value) -> Vec<Login> {
        let core = self.0;
        core.provider
            .logins()
            .into_iter()
            .map(|(key, name, uids)| {
                let allowed = core.provider.streams_allowed(&key).max(1);
                let uid = uids.first().map(String::as_str).unwrap_or_default();
                let reading = crate::logins::reading(view, core, uid).unwrap_or_default();
                let blocker = reading.blocker.map(|row| holder_row(core, row));
                Login {
                    key, name, allowed, remote: reading.watching, blocker, reserved: reading.reserved,
                    counted: reading.counted, ended: reading.ended, used: reading.watching + reading.reserved, releasing: false,
                }
            })
            .collect()
    }

    fn reserve(&self, session: &str, panes: &[crate::logins::Reserving]) -> Option<Vec<String>> {
        crate::logins::reserve(self.0, session, panes)
    }

    fn release(&self, session: &str) {
        crate::logins::release_reserved(self.0, session);
    }
}

/// The media keys the app's player says it plays: its item and its panes' items, and a plain `mediaKey` for what a
/// cast item can't hold (a catch-up programme, `past|`). The app's player has to send that one.
fn presence_keys(presence: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for v in std::iter::once(presence).chain(presence["panes"].as_array().into_iter().flatten()) {
        let item = v.get("item").filter(|i| i.is_object()).and_then(|i| serde_json::from_value::<crate::CastItem>(i.clone()).ok()).and_then(|i| i.media_key());
        let plain = v["mediaKey"].as_str().filter(|k| !k.is_empty()).map(str::to_string);
        for k in item.into_iter().chain(plain) {
            if !out.contains(&k) {
                out.push(k);
            }
        }
    }
    out
}

/// The gate's holds and the app's player on one list, a stream that is in both only once (matched by login and key).
fn join(gates: Vec<(String, String)>, player: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut out = gates;
    for p in player {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// Each login's used count: other devices, plus what plays here, plus other sessions' claims. A claim of a playing key
/// is that stream itself, once; the playing keys no claim covers are returned, for this call's panes to take over.
fn with_claims(logins: &[Login], sessions: &BTreeMap<String, Vec<Held>>, except: Option<&str>, playing: &[(String, String)]) -> (Vec<Login>, Vec<(String, String)>) {
    let mut left = playing.to_vec();
    let mut extra: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, held) in sessions.iter().filter(|(s, _)| Some(s.as_str()) != except) {
        for h in held.iter().filter(|h| h.source == Source::Login) {
            let Some(login) = h.login.as_deref() else { continue };
            match left.iter().position(|(l, k)| l == login && *k == h.key) {
                Some(at) => {
                    left.remove(at);
                }
                None => *extra.entry(login).or_default() += 1,
            }
        }
    }
    let out = logins
        .iter()
        .map(|l| {
            let here = playing.iter().filter(|(login, _)| *login == l.key).count();
            let active = l.remote + l.reserved + here + extra.get(l.key.as_str()).copied().unwrap_or(0);
            let ended = if l.counted == Some(0) { 0 } else { l.ended };
            let used = (active + ended).max(l.counted.unwrap_or(0));
            let releasing = ended > 0 && used > active;
            Login { used, releasing, ..l.clone() }
        })
        .collect();
    (out, left)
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
    // Playing keys no claim covers yet: the first pane with one takes it over at no cost, a repeat pays.
    let mut cover = playing.to_vec();
    let device_max = device_max.clamp(1, MAX_PANES);
    let mut used: Vec<usize> = logins.iter().map(|l| l.used).collect();
    let mut took = vec![false; logins.len()];
    let mut limited = vec![false; logins.len()];
    let mut releasing_stop = false;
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
            let covered = cover.iter().position(|(l, k)| l.as_str() == login && k == &p.asked.key);
            let allowed = logins[ix].allowed.max(1);
            if let Some(at) = covered {
                cover.remove(at);
            } else {
                if used[ix] >= allowed {
                    if logins[ix].remote > 0 {
                        if let Some(holder) = &logins[ix].blocker {
                            rejected.push((id, Why::Holder(holder.clone())));
                            continue;
                        }
                    }
                    limited[ix] = true;
                    releasing_stop |= logins[ix].releasing;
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
    let releasing = releasing_stop || (free == 0 && logins.iter().any(|l| l.releasing));
    let note = if panes.is_empty() {
        None
    } else if releasing_stop {
        Some(RELEASING.to_string())
    } else if one {
        Some(ONE_STREAM.to_string())
    } else if limited.iter().any(|b| *b) || (took.iter().any(|b| *b) && free == 0) {
        Some(ALL_USED.to_string())
    } else {
        room_note(&limits)
    };
    let capacity_note = if releasing && free == 0 { Some(RELEASING.to_string()) } else { room_note(&limits) };
    let capacity = Capacity { panes: panes_left, device_max, note: capacity_note, limits };
    Decision { accepted, held, rejected, capacity, note }
}

/// This core's cached rows alone: no home server, no provider refresh and no decoder.
pub fn capacity(core: &Core, device_max: usize) -> Capacity {
    capacity_in(&CoreLookup(core), &SESSIONS, device_max)
}

fn capacity_in(world: &dyn World, sessions: &Mutex<BTreeMap<String, Vec<Held>>>, device_max: usize) -> Capacity {
    let playing = world.playing();
    let logins = world.accounts(&world.view(false, false));
    let sessions = sessions.lock().unwrap();
    let (tally, left) = with_claims(&logins, &sessions, None, &playing);
    decide(&tally, device_max, retained(&sessions, None), &left, &[]).capacity
}

/// Replace `session`'s claimed panes with the accepted ones, releasing what is left out. Claiming opens nothing.
pub fn claim(core: &Core, session: &str, device_max: usize, panes: Vec<Asked>) -> Claimed {
    let got = claim_in(&CoreLookup(core), &SESSIONS, session, device_max, panes);
    crate::logins::news();
    got
}

fn claim_in(world: &dyn World, sessions: &Mutex<BTreeMap<String, Vec<Held>>>, session: &str, device_max: usize, panes: Vec<Asked>) -> Claimed {
    let playing = world.playing();
    let logins = world.accounts(&world.view(true, false));
    let candidates: Vec<Candidate> = panes
        .iter()
        .map(|asked| match resolve(&asked.key, world) {
            Some((source, login)) => Candidate { asked: asked.clone(), source, login, valid: true },
            None => Candidate { asked: asked.clone(), source: Source::Own, login: None, valid: false },
        })
        .collect();
    let mut sessions = sessions.lock().unwrap();
    let kept = retained(&sessions, Some(session));
    let (tally, left) = with_claims(&logins, &sessions, Some(session), &playing);
    let Decision { accepted: _, held, rejected, capacity: _, note } = decide(&tally, device_max, kept, &left, &candidates);
    let paid: Vec<crate::logins::Reserving> = held.iter().filter(|h| h.source == Source::Login && h.login.is_some()).map(|h| crate::logins::Reserving {
        id: h.id.clone(), key: h.key.clone(), playlist: h.key.split('|').nth(1).unwrap_or_default().to_string(),
        title: h.title.clone(), detail: h.detail.clone(), live: h.live,
    }).collect();
    let mut keep = HashSet::new();
    let mut note = note;
    let mut authority_refused = false;
    match world.reserve(session, &paid) {
        Some(ids) => {
            keep.extend(ids);
            authority_refused = paid.iter().any(|p| !keep.contains(&p.id));
        }
        None => {
            // No authority to serialize with another device: take only a stream that already plays here, and
            // refuse any new paid slot rather than let two devices both take the last one.
            let mut cover = left.clone();
            for p in &paid {
                let Some(login) = held.iter().find(|x| x.id == p.id).and_then(|x| x.login.as_deref()) else { continue };
                if let Some(at) = cover.iter().position(|(l, k)| l.as_str() == login && k == &p.key) {
                    cover.remove(at);
                    keep.insert(p.id.clone());
                }
            }
            if paid.iter().any(|p| !keep.contains(&p.id)) { note = Some(UNRESERVED.to_string()); }
        }
    }
    if authority_refused {
        let one = paid.iter().any(|p| {
            let login = held.iter().find(|x| x.id == p.id).and_then(|x| x.login.as_deref());
            login.is_some_and(|l| logins.iter().any(|x| x.key == l && x.allowed.max(1) <= 1))
        });
        note = Some(if one { ONE_STREAM } else { ALL_USED }.to_string());
    }
    let mut next_accepted = Vec::new();
    let mut next_held = Vec::new();
    let mut next_rejected = rejected;
    for h in held {
        if h.source != Source::Login || keep.contains(&h.id) {
            next_accepted.push(Accepted { id: h.id.clone(), key: h.key.clone(), source: h.source });
            next_held.push(h);
        } else {
            next_rejected.push((h.id.clone(), Why::Limit));
        }
    }
    remember(&mut sessions, session, next_held);
    let all_kept = retained(&sessions, None);
    let (tally_now, left_now) = with_claims(&logins, &sessions, None, &playing);
    let capacity = decide(&tally_now, device_max, all_kept, &left_now, &[]).capacity;
    Claimed { accepted: next_accepted, rejected: next_rejected, note: note.or_else(|| capacity.note.clone()), capacity }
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
    let (tally, left) = with_claims(logins, sessions, Some(session), playing);
    let Decision { accepted, held, rejected, capacity, note } = decide(&tally, device_max, kept, &left, panes);
    remember(sessions, session, held);
    Claimed { accepted, rejected, note: note.or_else(|| capacity.note.clone()), capacity }
}

/// Release a session's claims. Unknown or already empty sessions are a no-op.
pub fn release(core: &Core, session: &str) {
    {
        let mut sessions = SESSIONS.lock().unwrap();
        forget(&mut sessions, session);
    }
    CoreLookup(core).release(session);
    crate::logins::news();
}

/// One claimed pane as the logins table rows take it (the id is prefixed `mv:`), or None for free and own things.
/// `generation` is the app's number for this play: a stop from another device must name it.
fn open_row(held: &Held, who: Value, generation: u64) -> Option<Open> {
    if held.source != Source::Login || held.login.is_none() {
        return None;
    }
    let playlist = held.key.split('|').nth(1).filter(|p| !p.is_empty())?.to_string();
    Some(Open {
        id: format!("mv:{}", held.id),
        kind: Use::Play,
        playlist,
        key: held.key.clone(),
        generation,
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
    // Every pane goes by the one number the app gives its present play.
    let generation = crate::lanpeer::local_presence()["generation"].as_u64().unwrap_or(0);
    let sessions = SESSIONS.lock().unwrap();
    sessions
        .values()
        .flatten()
        .filter_map(|h| open_row(h, who.clone(), generation))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn login(key: &str, name: &str, allowed: usize, used: usize) -> Login {
        Login { key: key.into(), name: name.into(), allowed, remote: used, blocker: None, reserved: 0, counted: None, ended: 0, used, releasing: false }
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
        let (tally, left) = with_claims(logins, sessions, None, playing);
        decide(&tally, device_max, retained(sessions, None), &left, &[]).capacity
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
        // A free pane beside the paid one is fine up to the device's own limit; only the second paid pane is refused.
        let free = pane("p2", "live|free|nasa", Source::Free, None, true);
        let got = decide(&logins, 4, 0, &[], &[paid("p0", "a"), paid("p1", "a"), free.clone()]);
        assert_eq!(got.accepted.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["p0", "p2"]);
        assert_eq!(got.rejected, vec![("p1".to_string(), Why::Limit)]);
        let got = decide(&logins, 1, 0, &[], &[paid("p0", "a"), free]);
        assert_eq!(got.rejected, vec![("p2".to_string(), Why::Busy)], "the device's own cap stops the free pane");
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
    fn a_playing_key_is_used_up_by_one_pane_and_a_repeat_pays() {
        let key = "live|a|1".to_string();
        let logins = vec![login("a", "Playlist A", 1, 0)];
        let playing = vec![("a".to_string(), key.clone())];
        let mut sessions = BTreeMap::new();
        let kept = claim_into(&mut sessions, &logins, 4, "s1", &playing, &[pane("p0", &key, Source::Login, Some("a"), true)]);
        assert_eq!(kept.accepted.len(), 1);
        assert_eq!(kept.capacity.limits[0].used, 1, "the playing stream is counted once");
        assert_eq!(kept.note.as_deref(), Some(ONE_STREAM));
        let other = claim_into(&mut BTreeMap::new(), &logins, 4, "s1", &playing, &[pane("p0", "live|a|2", Source::Login, Some("a"), true)]);
        assert!(other.accepted.is_empty(), "a different key may not take the occupied slot");
        assert_eq!(other.rejected, vec![("p0".to_string(), Why::Limit)]);
        let twice = claim_into(&mut BTreeMap::new(), &logins, 4, "s1", &playing, &[pane("p0", &key, Source::Login, Some("a"), true), pane("p1", &key, Source::Login, Some("a"), true)]);
        assert_eq!(twice.accepted.len(), 1, "the same channel twice in one call opens a second connection");
        assert_eq!(twice.rejected, vec![("p1".to_string(), Why::Limit)]);
        let again = claim_into(&mut sessions, &logins, 4, "s2", &playing, &[pane("p0", &key, Source::Login, Some("a"), true)]);
        assert_eq!(again.rejected, vec![("p0".to_string(), Why::Limit)], "another session's claim uses the key up too");
        assert_eq!(again.capacity.limits[0].used, 1);
        let roomy = vec![login("a", "Playlist A", 2, 0)];
        let both = claim_into(&mut BTreeMap::new(), &roomy, 4, "s1", &playing, &[pane("p0", &key, Source::Login, Some("a"), true), pane("p1", &key, Source::Login, Some("a"), true)]);
        assert_eq!((both.accepted.len(), both.capacity.limits[0].used), (2, 2), "the repeat costs one stream of a two-stream login");
    }

    #[test]
    fn a_catch_up_stream_is_one_playing_stream_kept_by_its_key() {
        let past = "past|a|5|1700000000|60".to_string();
        let logins = vec![login("a", "Playlist A", 1, 0)];
        let playing = join(vec![], vec![("a".to_string(), past.clone())]);
        assert_eq!(playing.len(), 1, "the player's key stands once its gate hold has lapsed");
        let same = claim_into(&mut BTreeMap::new(), &logins, 4, "s1", &playing, &[pane("p0", &past, Source::Login, Some("a"), true)]);
        assert_eq!((same.accepted.len(), same.capacity.limits[0].used), (1, 1), "the playing programme itself is not refused");
        let other = claim_into(&mut BTreeMap::new(), &logins, 4, "s1", &playing, &[pane("p0", "live|a|2", Source::Login, Some("a"), true)]);
        assert_eq!(other.rejected, vec![("p0".to_string(), Why::Limit)], "another channel can't be opened beside it");
    }

    #[test]
    fn the_gate_and_the_player_join_by_key_and_the_presence_keys_are_read() {
        let (a, b) = (("a".to_string(), "live|a|1".to_string()), ("a".to_string(), "live|a|2".to_string()));
        assert_eq!(join(vec![a.clone()], vec![a.clone()]), vec![a.clone()], "one stream in both is one");
        assert_eq!(join(vec![a.clone()], vec![b.clone()]), vec![a, b], "two different keys are two streams");
        let presence = json!({ "item": { "kind": "live", "playlist": "p", "id": "7", "title": "", "position": 0, "duration": 0 }, "panes": [{ "mediaKey": "past|p|5|1700000000|60" }, { "mediaKey": "past|p|5|1700000000|60" }] });
        assert!(presence_keys(&presence).contains(&"live|p|7".to_string()), "the cast item's key");
        assert!(presence_keys(&presence).contains(&"past|p|5|1700000000|60".to_string()));
        assert_eq!(presence_keys(&presence).iter().filter(|k| k.starts_with("past|")).count(), 1);
        assert!(presence_keys(&json!({})).is_empty());
    }

    #[test]
    fn a_remote_watcher_blocks_the_pane_it_fills_and_is_shown_as_the_holder() {
        let holder = json!({ "device": "tv-1", "name": "Living room TV", "title": "Dune", "paused": false, "canStop": true });
        let logins = vec![Login { key: "a".into(), name: "Playlist A".into(), allowed: 2, remote: 1, blocker: Some(holder.clone()), reserved: 0, counted: None, ended: 0, used: 1, releasing: false }];
        let got = decide(&logins, 4, 0, &[], &[paid("p0", "a"), paid("p1", "a")]);
        assert_eq!(got.accepted.len(), 1);
        assert_eq!(got.rejected, vec![("p1".to_string(), Why::Holder(holder))], "the second pane needs the TV's slot");
        let one = vec![Login { key: "a".into(), name: "Playlist A".into(), allowed: 1, remote: 1, blocker: Some(json!({ "device": "tv-1" })), reserved: 0, counted: None, ended: 0, used: 1, releasing: false }];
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

    /// A world with a counting stand-in for whatever asks a provider: only a `view` with `refresh` does.
    struct Stand {
        playing: Vec<(String, String)>,
        logins: Vec<Login>,
        known: HashSet<String>,
        asks: std::cell::Cell<usize>,
        views: std::cell::Cell<usize>,
    }

    impl Stand {
        fn new(logins: Vec<Login>, playing: &[&str], known: &[&str]) -> Stand {
            let playing = playing.iter().map(|k| (k.split('|').nth(1).unwrap().to_string(), k.to_string())).collect();
            Stand { playing, logins, known: known.iter().map(|k| k.to_string()).collect(), asks: Default::default(), views: Default::default() }
        }
    }

    impl Lookup for Stand {
        fn playlist(&self, _uid: &str) -> Option<String> { Some("XTREAM".into()) }
        fn known(&self, key: &str) -> bool { self.known.contains(key) }
        fn free_channel(&self, id: &str) -> bool { id == "nasa" }
        fn own(&self, _key: &str, id: &str) -> bool { id == "film" }
        fn login(&self, key: &str) -> Option<String> { key.split('|').nth(1).map(str::to_string) }
    }

    impl World for Stand {
        fn playing(&self) -> Vec<(String, String)> { self.playing.clone() }
        fn view(&self, _remote: bool, refresh: bool) -> Value {
            self.views.set(self.views.get() + 1);
            self.asks.set(self.asks.get() + usize::from(refresh));
            Value::Null
        }
        fn accounts(&self, _view: &Value) -> Vec<Login> { self.logins.clone() }
        fn reserve(&self, _session: &str, panes: &[crate::logins::Reserving]) -> Option<Vec<String>> {
            Some(panes.iter().map(|p| p.id.clone()).collect())
        }
    }

    #[test]
    fn claim_in_and_capacity_in_ask_no_provider_on_a_full_login_a_refused_claim_or_a_read() {
        let world = Stand::new(vec![login("a", "Playlist A", 1, 0)], &["live|a|1"], &["live|a|1", "live|a|2"]);
        let sessions = Mutex::new(BTreeMap::new());
        let full = claim_in(&world, &sessions, "s1", 4, vec![asked("p0", "live|a|2")]);
        assert!(full.accepted.is_empty());
        assert_eq!(full.rejected, vec![("p0".to_string(), Why::Limit)], "the playing channel holds the one stream");
        let bad = claim_in(&world, &sessions, "s1", 4, vec![asked("p0", "live|a|zzz"), asked("p1", "own:missing")]);
        assert_eq!(bad.rejected, vec![("p0".to_string(), Why::Busy), ("p1".to_string(), Why::Busy)], "keys that do not resolve are refused");
        let read = capacity_in(&world, &sessions, 4);
        assert_eq!((read.panes, read.limits[0].used), (0, 1));
        assert_eq!(world.views.get(), 3, "each call read the table once");
        assert_eq!(world.asks.get(), 0, "none of them asked a provider to count");
    }

    #[test]
    fn claim_in_counts_what_plays_and_what_other_sessions_hold_through_the_real_path() {
        let world = Stand::new(vec![login("a", "Playlist A", 2, 0)], &["live|a|1"], &["live|a|1", "live|a|2", "live|a|3"]);
        let sessions = Mutex::new(BTreeMap::new());
        let first = claim_in(&world, &sessions, "s1", 4, vec![asked("p0", "live|a|1"), asked("p1", "live|a|1")]);
        assert_eq!(first.accepted.len(), 2, "the playing key once for nothing, its repeat for the second stream");
        assert_eq!(first.capacity.limits[0].used, 2);
        let second = claim_in(&world, &sessions, "s2", 4, vec![asked("q0", "live|a|1"), asked("q1", "live|a|3")]);
        assert!(second.accepted.is_empty(), "the other session's claims fill both streams");
        assert_eq!(second.rejected.len(), 2);
        let freed = claim_in(&world, &sessions, "s1", 4, vec![]);
        assert!(freed.accepted.is_empty());
        let third = claim_in(&world, &sessions, "s2", 4, vec![asked("q0", "live|a|1"), asked("q1", "live|a|3")]);
        assert_eq!(third.accepted.len(), 2, "released slots come back, and the playing key is taken over");
        assert_eq!(world.asks.get(), 0);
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
        let open = open_row(held[0], Value::Null, 7).unwrap();
        assert_eq!((open.id.as_str(), open.playlist.as_str(), open.kind), ("mv:p0", "a", Use::Play));
        assert_eq!(open.key, held[0].key, "the row keeps the playing key for same-channel checks");
        assert!(open_row(&Held { source: Source::Free, ..held[0].clone() }, Value::Null, 0).is_none());
    }
    #[test]
    fn a_stream_the_provider_is_still_releasing_blocks_a_paid_pane_and_says_so() {
        let releasing = Login { counted: Some(1), ended: 1, used: 1, releasing: true, ..login("a", "Playlist A", 1, 0) };
        let logins = vec![releasing];
        let got = decide(&logins, 4, 0, &[], &[paid("p0", "a")]);
        assert!(got.accepted.is_empty(), "the cached provider count and closed stream hold the one slot");
        assert_eq!(got.rejected, vec![("p0".to_string(), Why::Limit)]);
        assert_eq!(got.note.as_deref(), Some(RELEASING));
        let active = Login { counted: Some(1), ended: 0, used: 1, ..login("a", "Playlist A", 1, 1) };
        assert_eq!(decide(&[active], 4, 0, &[], &[paid("p0", "a")]).note.as_deref(), Some(ONE_STREAM), "a live holder keeps the ordinary note");
    }

    struct Shared {
        logins: Vec<Login>,
        known: HashSet<String>,
        authority: Option<Arc<Mutex<HashMap<String, usize>>>>,
        slots: usize,
    }

    impl Lookup for Shared {
        fn playlist(&self, _uid: &str) -> Option<String> { Some("XTREAM".into()) }
        fn known(&self, key: &str) -> bool { self.known.contains(key) }
        fn free_channel(&self, id: &str) -> bool { id == "nasa" }
        fn own(&self, _key: &str, id: &str) -> bool { id == "film" }
        fn login(&self, key: &str) -> Option<String> { key.split('|').nth(1).map(str::to_string) }
    }

    impl World for Shared {
        fn playing(&self) -> Vec<(String, String)> { Vec::new() }
        fn view(&self, _remote: bool, _refresh: bool) -> Value { Value::Null }
        fn accounts(&self, _view: &Value) -> Vec<Login> { self.logins.clone() }
        fn reserve(&self, session: &str, panes: &[crate::logins::Reserving]) -> Option<Vec<String>> {
            let auth = self.authority.as_ref()?;
            let mut used = auth.lock().unwrap();
            used.remove(session);
            let mut free = self.slots.saturating_sub(used.values().sum::<usize>());
            let mut n = 0;
            let mut allow = Vec::new();
            for p in panes {
                if free > 0 {
                    free -= 1;
                    n += 1;
                    allow.push(p.id.clone());
                }
            }
            if n > 0 { used.insert(session.to_string(), n); }
            Some(allow)
        }
        fn release(&self, session: &str) {
            if let Some(a) = &self.authority { a.lock().unwrap().remove(session); }
        }
    }

    #[test]
    fn two_devices_serialise_their_reservation_at_the_account_authority() {
        let auth = Arc::new(Mutex::new(HashMap::new()));
        let known = HashSet::from(["movie|a|1".to_string(), "movie|a|2".to_string()]);
        let a = Shared { logins: vec![login("a", "Playlist A", 1, 0)], known: known.clone(), authority: Some(auth.clone()), slots: 1 };
        let b = Shared { logins: vec![login("a", "Playlist A", 1, 0)], known, authority: Some(auth), slots: 1 };
        let sa = Mutex::new(BTreeMap::new());
        let sb = Mutex::new(BTreeMap::new());
        let first = claim_in(&a, &sa, "s1", 4, vec![asked("p0", "movie|a|1")]);
        assert_eq!(first.accepted.len(), 1, "the first device reserves the one stream");
        let second = claim_in(&b, &sb, "s2", 4, vec![asked("p0", "movie|a|2")]);
        assert!(second.accepted.is_empty(), "the second may not take it before the first has played");
        assert_eq!(second.rejected, vec![("p0".to_string(), Why::Limit)]);
        assert!(sb.lock().unwrap().is_empty());
        a.release("s1");
        let after = claim_in(&b, &sb, "s3", 4, vec![asked("p1", "movie|a|2")]);
        assert_eq!(after.accepted.len(), 1, "released reservations free the slot");
    }

    #[test]
    fn without_an_authority_no_new_paid_pane_is_claimed_over_the_air() {
        let world = Shared { logins: vec![login("a", "Playlist A", 1, 0)], known: HashSet::from(["movie|a|1".to_string(), "live|free|nasa".to_string()]), authority: None, slots: 1 };
        let sessions = Mutex::new(BTreeMap::new());
        let got = claim_in(&world, &sessions, "s1", 4, vec![asked("p0", "movie|a|1"), asked("p1", "live|free|nasa")]);
        assert_eq!(got.accepted.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["p1"], "a free pane needs no authority");
        assert_eq!(got.rejected, vec![("p0".to_string(), Why::Limit)]);
        assert_eq!(got.note.as_deref(), Some(UNRESERVED), "the fallback refuses a paid slot rather than risk a second device");
    }
}
