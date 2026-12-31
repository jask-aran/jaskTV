//! Who is using each playlist login, over every device of the account. The home server keeps the one table; the core
//! inside each app tells it what that app has open, and any device can ask ([`view`], GET /api/logins).
//!
//!  - A linked app's presence (lanpeer.rs) already says what it plays, older apps' too.
//!  - An app's own core says the rest ([`tell`]): background reads, previews, and all of it from away from home. It
//!    sends everything it has open each time, so what is missing has ended and a lost message mends itself.
//!
//! Nothing here holds up a play: the app's core tells from a thread of its own, and with no server to tell, each core
//! goes by what it knows itself (api/gate.rs). Rows name devices, titles and playlists, never a login or an address.

use crate::api::gate::{Kind, Player, GATE};
use crate::{handoff::CastItem, Core};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// A device not heard from for this long has nothing open.
const SILENT: Duration = Duration::from_secs(45);
/// The same for one on another network, that says it once a minute.
const SILENT_FAR: Duration = Duration::from_secs(150);
/// How often an app's core repeats what it has open.
const TELL: Duration = Duration::from_secs(15);
/// How long a paused player keeps others from playing without being asked.
const PAUSED: Duration = Duration::from_secs(15 * 60);
/// The provider is asked for its count at most this often.
const ASK: Duration = Duration::from_secs(10);
/// How long the provider goes on counting a film's stream that ended, until that has been measured here. On 2026-12-26
/// two background reads of films were still counted 4 and 5 minutes after they ended; a live channel about 70 s.
const LINGER: Duration = Duration::from_secs(330);
const LINGER_LIVE: Duration = Duration::from_secs(120);
/// A closed stream still counted after this long isn't what is being counted.
const GIVE_UP: Duration = Duration::from_secs(15 * 60);
/// Now and then it counts one for nearly ten minutes: until then what is counted is ours, not a stranger's.
const LATELY: Duration = Duration::from_secs(660);
/// A count older than this says nothing about now (seconds).
const FRESH_COUNT: u64 = 30;
/// How long an unopened Multiview reservation holds a stream before it is taken as abandoned.
const RESERVE_HOLD: Duration = Duration::from_secs(20);
/// How long a bound reservation stays when no row from the device has arrived yet.
const RESERVE_OPENED: Duration = Duration::from_secs(45);
/// How long a recording's own reservation stays without its heartbeat: a long film, and no longer.
const RESERVE_RECORDING: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Use {
    Play,
    Preview,
    /// Reading a file's details for a page someone looks at.
    Details,
    /// Saving a film to a library.
    Save,
    /// Finding intros and credits while nothing plays.
    Idle,
}

impl Use {
    fn watched(self) -> bool {
        matches!(self, Use::Play | Use::Preview)
    }
}

/// One thing a device has open, as its core tells the server.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Open {
    /// The device's own name for it.
    pub id: String,
    pub kind: Use,
    /// The playlist's id in the account.
    pub playlist: String,
    /// The playing key (playlist and channel or film), so another device can tell the same channel from another.
    #[serde(default)]
    pub key: String,
    /// The number the device's player gives each play, so a late stop can't end a later one.
    #[serde(default)]
    pub generation: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub detail: String,
    /// Seconds a player has been paused for.
    #[serde(default)]
    pub paused: Option<u64>,
    /// A live channel, not a file: the provider goes on counting them for a different time.
    #[serde(default)]
    pub live: bool,
    /// Whose profile it plays for, as `Link::who` says it, and its poster.
    #[serde(default)]
    pub who: Value,
    #[serde(default)]
    pub art: Value,
}

#[derive(Clone)]
struct Row {
    device: String,
    name: String,
    open: Open,
    since: Instant,
    heard: Instant,
    paused: Option<Instant>,
    /// It was told to let go of its stream, and hasn't played since. (The older app goes on showing the title, paused.)
    released: bool,
    /// Heard through the account server (relay.rs): once a minute, not every few seconds.
    far: bool,
}

impl Row {
    fn silent(&self) -> Duration {
        if self.far {
            SILENT_FAR
        } else {
            SILENT
        }
    }

    fn blocks(&self, now: Instant) -> bool {
        self.open.kind.watched() && !self.released && self.paused.is_none_or(|at| now.saturating_duration_since(at) < PAUSED)
    }
}

/// A stream of ours that ended, for as long as the provider may still count it.
#[derive(Clone)]
struct Ended {
    name: String,
    live: bool,
    at: Instant,
    held: Duration,
    /// Whether its end was told, not only guessed from silence: then how long it is still counted can be measured.
    told: bool,
    /// Core read a file for itself (its details, an intro, a save): nobody watched it.
    read: bool,
}

/// A Multiview pane the account's authority let this device claim: one stream held until it opens or is abandoned.
#[derive(Clone)]
struct Reservation {
    device: String,
    session: String,
    id: String,
    key: String,
    at: Instant,
    /// The actual opening happened (`/api/direct` or `/api/stream`), not just the claim.
    bound: bool,
    /// A recording holds its slot until it closes, not only until a player row appears.
    recording: bool,
}

/// A pane a device asks the account's authority to reserve, as `POST /api/logins/reserve` takes it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Reserving {
    pub id: String,
    #[serde(rename = "k", alias = "key")]
    pub key: String,
    pub playlist: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub live: bool,
}

/// What one playlist login is using, reconciled from device rows, the provider's count and streams still releasing.
#[derive(Clone, Debug, Default)]
pub(crate) struct Reading {
    /// Fresh other-device players in the table.
    pub watching: usize,
    pub blocker: Option<Value>,
    /// Other devices' reservations not yet opened.
    pub reserved: usize,
    /// The provider's latest count, only while it is fresh.
    pub counted: Option<usize>,
    /// Streams of ours that ended and may still be counted.
    pub ended: usize,
}

#[derive(Default)]
struct State {
    /// By login (`provider::source_key`).
    rows: HashMap<String, Vec<Row>>,
    ended: HashMap<String, Vec<Ended>>,
    reserved: HashMap<String, Vec<Reservation>>,
    /// How long the provider went on counting the last streams that ended here: files', and live channels'.
    lags: [Vec<Duration>; 2],
}

/// What a restart must not forget (cache/logins.json), or a stream of ours that is still counted looks like someone
/// else's. Times by the clock, in ms; logins by their hash.
#[derive(Default, PartialEq, Serialize, Deserialize)]
struct Kept {
    ended: Vec<KeptEnd>,
    /// Seconds.
    lags: [Vec<u64>; 2],
}

impl Kept {
    /// The same but for the moments, which are worked out anew each time.
    fn like(&self, other: &Kept) -> bool {
        let same = |(a, b): (&KeptEnd, &KeptEnd)| {
            (&a.login, &a.name, a.live, a.told) == (&b.login, &b.name, b.live, b.told)
                && a.at.unwrap_or(0).abs_diff(b.at.unwrap_or(0)) < 1000
        };
        self.lags == other.lags && self.ended.len() == other.ended.len() && self.ended.iter().zip(&other.ended).all(same)
    }
}

#[derive(PartialEq, Serialize, Deserialize)]
struct KeptEnd {
    login: String,
    name: String,
    live: bool,
    /// None: it was still open.
    at: Option<i64>,
    held: u64,
    told: bool,
    #[serde(default)]
    read: bool,
}

/// The id a row from a device's presence has: its core tells of the same player under the same id.
const PLAYER: &str = "player";
/// A Multiview pane's row carries its pane id after this prefix, so presence and the core's words share an id.
const PANE: &str = "mv:";
/// One presence cannot make more rows than this: a device has at most four panes, a newer one a few to spare.
const MOST_PANES: usize = 8;

/// Whether `id` is one of the device's own player rows (the old single player or a Multiview pane).
fn app_row(id: &str) -> bool {
    id == PLAYER || id.starts_with(PANE)
}

impl State {
    /// `device` has exactly `open` open, of what it tells itself (`mine`: which ids those are).
    fn set(&mut self, device: &str, name: &str, open: Vec<(String, Open)>, mine: impl Fn(&str) -> bool, now: Instant) {
        for (login, rows) in self.rows.iter_mut() {
            let mut gone = Vec::new();
            rows.retain(|r| {
                let stays = r.device != device
                    || !mine(&r.open.id)
                    || open.iter().any(|(l, o)| l == login && o.id == r.open.id);
                if !stays {
                    gone.push(r.clone());
                }
                stays
            });
            for r in gone.into_iter().filter(|r| r.open.id != CLAIM) {
                let held = now.saturating_duration_since(r.since);
                ended(&mut self.ended, login, Ended { read: !r.open.kind.watched(), name: r.name, live: r.open.live, at: now, held, told: true });
            }
        }
        for (login, o) in open {
            let paused = o.paused.map(|s| now.checked_sub(Duration::from_secs(s)).unwrap_or(now));
            let rows = self.rows.entry(login).or_default();
            match rows.iter_mut().find(|r| r.device == device && r.open.id == o.id) {
                Some(r) => {
                    // A player that goes on to the next title is still the same stream's holder, from now.
                    if (&r.open.title, r.open.kind) != (&o.title, o.kind) {
                        r.since = now;
                    }
                    // Presence says only that it is paused, not since when: the earliest that was heard counts.
                    r.released &= paused.is_some() && r.open.title == o.title;
                    r.far = false;
                    r.paused = paused.map(|at| r.paused.map_or(at, |was| was.min(at)));
                    (r.open, r.heard, r.name) = (o, now, name.to_string());
                }
                None => rows.push(Row { device: device.into(), name: name.into(), open: o, since: now, heard: now, paused, released: false, far: false }),
            }
        }
        self.sweep(now);
    }

    /// What is shown of `device`'s player, one entry per pane: when this is the same, there is no news.
    fn shown(&self, device: &str) -> Vec<(String, String, Value, bool)> {
        let mut rows: Vec<_> = self
            .rows
            .values()
            .flatten()
            .filter(|r| r.device == device && app_row(&r.open.id))
            .map(|r| (r.open.id.clone(), r.open.title.clone(), r.open.who["id"].clone(), r.paused.is_some()))
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        rows
    }

    /// What is kept of `device`'s rows: login, name, live and whether paused, sorted. Unchanged means no logins loop
    /// needs waking.
    fn kept_shape(&self, device: &str) -> Vec<(String, String, bool, bool)> {
        let mut rows: Vec<_> = self
            .rows
            .iter()
            .flat_map(|(login, rows)| rows.iter().filter(move |r| r.device == device)
                .map(move |r| (login.clone(), r.name.clone(), r.open.live, r.paused.is_some())))
            .collect();
        rows.sort();
        rows
    }

    fn sweep(&mut self, now: Instant) {
        for (login, rows) in self.rows.iter_mut() {
            let mut gone = Vec::new();
            rows.retain(|r| {
                let heard = now.saturating_duration_since(r.heard) < r.silent();
                if !heard {
                    gone.push(r.clone());
                }
                heard
            });
            for r in gone {
                let held = r.heard.saturating_duration_since(r.since);
                ended(&mut self.ended, login, Ended { read: !r.open.kind.watched(), name: r.name, live: r.open.live, at: r.heard, held, told: false });
            }
        }
        self.rows.retain(|_, rows| !rows.is_empty());
        self.ended.retain(|_, all| {
            all.retain(|e| now.saturating_duration_since(e.at) < GIVE_UP);
            !all.is_empty()
        });
    }

    /// Removes expired or superseded reservations. Unopened ones are abandoned after `RESERVE_HOLD`; a bound one
    /// stays until its device's row appears, or `RESERVE_OPENED` when the row never came.
    fn sweep_reserved(&mut self, now: Instant) {
        let rows = &self.rows;
        self.reserved.retain(|login, list| {
            list.retain(|r| {
                let age = now.saturating_duration_since(r.at);
                if r.recording {
                    age < RESERVE_RECORDING
                } else if r.bound {
                    let row = rows.get(login).is_some_and(|rs| rs.iter().any(|row| {
                        row.device == r.device && (row.open.id == format!("{PANE}{}", r.id) || row.open.key == r.key)
                    }));
                    age < RESERVE_OPENED && !row
                } else {
                    age < RESERVE_HOLD
                }
            });
            !list.is_empty()
        });
    }

    /// Whether row `r` is a watched stream open now.
    fn live_row(r: &Row, now: Instant) -> bool {
        r.open.kind.watched() && !r.released && r.blocks(now)
    }

    /// Whether a row of `device` is an mv: row the asking session replaces, i.e. its pane id and key are not in `keep`.
    fn replaced(r: &Row, device: &str, keep: Option<&HashSet<(String, String)>>) -> bool {
        let Some(keep) = keep else { return false };
        if r.device != device || !r.open.id.starts_with(PANE) {
            return false;
        }
        let id = &r.open.id[PANE.len()..];
        !keep.contains(&(id.to_string(), r.open.key.clone()))
    }

    /// Fresh device rows and reservations for `login`, with each reservation matching an existing row for the same
    /// device and key counted once, not twice. `skip`: the asking session's old mv: rows, left out of the count.
    fn active_with(&self, login: &str, now: Instant, skip: Option<(&str, &HashSet<(String, String)>)>) -> usize {
        let keep = |r: &Row| Self::live_row(r, now) && !skip.is_some_and(|(device, keep)| Self::replaced(r, device, Some(keep)));
        let rows = self.rows.get(login).map_or(0, |rs| rs.iter().filter(|r| keep(r)).count());
        let mut matched: HashMap<(&str, &str), usize> = HashMap::new();
        for r in self.rows.get(login).into_iter().flatten().filter(|r| keep(r)) {
            *matched.entry((r.device.as_str(), r.open.key.as_str())).or_default() += 1;
        }
        let mut extra = 0;
        for r in self.reserved.get(login).into_iter().flatten() {
            let slot = matched.get_mut(&(r.device.as_str(), r.key.as_str()));
            match slot {
                Some(n) if *n > 0 => *n -= 1,
                _ => extra += 1,
            }
        }
        rows + extra
    }

    fn active(&self, login: &str, now: Instant) -> usize {
        self.active_with(login, now, None)
    }

    /// Slots used on `login`: active rows and reservations plus ended streams still possibly counted, reconciled with
    /// the provider's fresh count. `releasing` means one of the used slots is a stream the provider is still letting go.
    fn slots_for(&self, login: &str, now: Instant, counted: Option<usize>, device: Option<&str>, keep: Option<&HashSet<(String, String)>>) -> (usize, bool) {
        let active = match device.zip(keep) {
            Some((device, keep)) => self.active_with(login, now, Some((device, keep))),
            None => self.active(login, now),
        };
        let ended = if counted == Some(0) {
            0
        } else if counted.is_some() {
            self.just_ended(login, now).len()
        } else {
            self.lately(login, now).len().max(self.just_ended(login, now).len())
        };
        let used = (active + ended).max(counted.unwrap_or(0));
        (used, ended > 0 && used > active)
    }

    fn slots(&self, login: &str, now: Instant, counted: Option<usize>) -> (usize, bool) {
        self.slots_for(login, now, counted, None, None)
    }

    /// How many actual openings `device` already has for this `key` on `login`: live rows, plus bound reservations
    /// not already represented by a row.
    fn open_slots(&self, login: &str, device: &str, key: &str, now: Instant) -> usize {
        let rows = self.rows.get(login).map_or(0, |rs| rs.iter().filter(|r| r.device == device && r.open.key == key && Self::live_row(r, now)).count());
        let mut left = rows;
        let mut extra = 0;
        for r in self.reserved.get(login).into_iter().flatten().filter(|r| r.device == device && r.key == key && r.bound) {
            if left > 0 { left -= 1; } else { extra += 1; }
        }
        rows + extra
    }

    /// Replaces the reservations of `device`/`session` with as many of `panes` as their logins allow, in order.
    /// One login's account-wide limit is checked in the lock, so two devices cannot both take its last stream. The
    /// asking session's old mv: rows it replaces are left out, and a pane whose key is already open is never refused.
    fn reserve_panes(
        &mut self,
        now: Instant,
        device: &str,
        session: &str,
        panes: &[Reserving],
        login_of: impl Fn(&str) -> Option<String>,
        limit: impl Fn(&str) -> (usize, Option<usize>),
    ) -> Vec<String> {
        self.sweep(now);
        self.sweep_reserved(now);
        for list in self.reserved.values_mut() {
            list.retain(|r| !(r.device == device && r.session == session));
        }
        let mut keep: HashMap<String, HashSet<(String, String)>> = HashMap::new();
        for pane in panes {
            if let Some(login) = login_of(&pane.playlist) {
                keep.entry(login).or_default().insert((pane.id.clone(), pane.key.clone()));
            }
        }
        let mut allow = Vec::new();
        let mut open_left: HashMap<(String, String), usize> = HashMap::new();
        for pane in panes {
            let Some(login) = login_of(&pane.playlist) else { continue };
            let (allowed, counted) = limit(&login);
            let allowed = allowed.max(1);
            let id_key = (login.clone(), pane.key.clone());
            let count = open_left.get(&id_key).copied().unwrap_or_else(|| self.open_slots(&login, device, &pane.key, now));
            let already = count > 0;
            open_left.insert(id_key, count.saturating_sub(1));
            let res = Reservation { device: device.to_string(), session: session.to_string(), id: pane.id.clone(), key: pane.key.clone(), at: now, bound: already, recording: session.starts_with("rec|") };
            self.reserved.entry(login.clone()).or_default().push(res);
            let (used, _) = self.slots_for(&login, now, counted, Some(device), keep.get(&login));
            if used > allowed && !already {
                if let Some(list) = self.reserved.get_mut(&login) {
                    list.pop();
                }
            } else {
                allow.push(pane.id.clone());
            }
        }
        self.reserved.retain(|_, list| !list.is_empty());
        allow
    }

    /// Marks one unopened reservation of `device` on `login` for `key` as bound to its actual opening.
    fn bind_reservation(&mut self, login: &str, device: &str, key: &str, now: Instant) {
        if let Some(list) = self.reserved.get_mut(login) {
            if let Some(r) = list.iter_mut().find(|r| r.device == device && r.key == key && !r.bound) {
                r.bound = true;
                r.at = now;
            }
        }
    }

    /// Removes every reservation of `device`/`session`.
    fn release_reservations(&mut self, device: &str, session: &str) {
        for list in self.reserved.values_mut() {
            list.retain(|r| !(r.device == device && r.session == session));
        }
        self.reserved.retain(|_, list| !list.is_empty());
    }

    /// The stop button asks about a play of this key, just like in_the_way. The gate can still
    /// report a live preview after the player has closed; another title or live channel is not this one.
    fn play_on(&self, login: &str, device: &str, key: &str) -> Option<&Row> {
        let rows: Vec<&Row> = self.rows.get(login)?.iter().filter(|r| r.device == device && r.open.kind == Use::Play && r.open.key == key).collect();
        rows.iter().find(|r| r.paused.is_none()).copied().or_else(|| rows.first().copied())
    }

    /// Whether a device other than `but` uses `login` in a way background work must leave alone.
    fn used_by_others(&self, login: &str, but: &str, now: Instant) -> bool {
        self.rows.get(login).into_iter().flatten().any(|r| r.device != but && (!r.open.kind.watched() || r.blocks(now)))
    }

    /// Logins and devices someone other than `but` is watching on, one pair per device watching.
    fn watching_devices(&self, but: Option<&str>, now: Instant) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for (login, rows) in &self.rows {
            for r in rows.iter().filter(|r| Some(r.device.as_str()) != but && r.blocks(now)) {
                if !out.iter().any(|(l, d)| l == login && d == &r.device) {
                    out.push((login.clone(), r.device.clone()));
                }
            }
        }
        out
    }

    /// Logins someone other than `but` is watching on.
    fn watched(&self, but: Option<&str>, now: Instant) -> Vec<String> {
        let mut logins: Vec<String> = self.watching_devices(but, now).into_iter().map(|(l, _)| l).collect();
        logins.sort();
        logins.dedup();
        logins
    }

    fn linger(&self, live: bool) -> Duration {
        let unmeasured = if live { LINGER_LIVE } else { LINGER };
        self.lags[usize::from(live)].iter().max().map_or(unmeasured, |d| (*d * 6 / 5).clamp(Duration::from_secs(30), GIVE_UP))
    }

    /// How long the provider usually counts one after it closed: the middle of the last few times. None before any.
    fn usual(&self, live: bool) -> Option<Duration> {
        let mut lags = self.lags[usize::from(live)].clone();
        lags.sort();
        lags.get(lags.len() / 2).copied()
    }

    fn measured(&mut self, live: bool, lag: Duration) {
        let lags = &mut self.lags[usize::from(live)];
        lags.push(lag);
        if lags.len() > 8 {
            lags.remove(0);
        }
    }

    /// The streams of ours on `login` that ended and may still be counted, the last one last.
    fn just_ended(&self, login: &str, now: Instant) -> Vec<&Ended> {
        let counted = |e: &&Ended| now.saturating_duration_since(e.at) < self.linger(e.live);
        self.ended.get(login).into_iter().flatten().filter(counted).collect()
    }

    /// Those it may still count when it takes longer than it usually does.
    fn lately(&self, login: &str, now: Instant) -> Vec<&Ended> {
        self.ended.get(login).into_iter().flatten().filter(|e| now.saturating_duration_since(e.at) < LATELY.max(self.linger(e.live))).collect()
    }

    /// Whether all that may still be counted is what core read for itself: a page's next file doesn't wait for that. After
    /// a film or channel somebody watched it does: a read would be counted for minutes in its turn, just as they go on
    /// with it on another device.
    fn only_reads(&self, login: &str, now: Instant) -> bool {
        let ended = self.just_ended(login, now);
        !ended.is_empty() && ended.iter().all(|e| e.read)
    }

    /// `clock`: now, in ms. `own`: what this core has open itself, as (login, live).
    fn keep(&self, own: &[(String, bool)], name: &str, now: Instant, clock: i64) -> Kept {
        let end = |login: &String, e: &Ended| KeptEnd {
            login: login.clone(),
            name: e.name.clone(),
            live: e.live,
            at: Some(clock - now.saturating_duration_since(e.at).as_millis() as i64),
            held: e.held.as_secs(),
            told: e.told,
            read: e.read,
        };
        let open = |login: &String, name: &str, live| KeptEnd { login: login.clone(), name: name.into(), live, at: None, held: 0, told: false, read: false };
        let mut all: Vec<KeptEnd> = self.ended.iter().flat_map(|(l, es)| es.iter().map(move |e| end(l, e))).collect();
        all.extend(self.rows.iter().flat_map(|(l, rows)| rows.iter().map(move |r| open(l, &r.name, r.open.live))));
        all.extend(own.iter().map(|(l, live)| open(l, name, *live)));
        all.sort_by(|a, b| (&a.login, a.at, &a.name).cmp(&(&b.login, b.at, &b.name)));
        Kept { ended: all, lags: self.lags.clone().map(|l| l.iter().map(Duration::as_secs).collect()) }
    }

    /// What was open when `kept` was written ended with this core, or soon after.
    fn restore(&mut self, kept: Kept, now: Instant, clock: i64) {
        self.lags = kept.lags.map(|l| l.into_iter().map(Duration::from_secs).collect());
        for k in kept.ended {
            let ago = Duration::from_millis(k.at.map_or(0, |at| (clock - at).max(0)) as u64);
            // A computer that has only just started has no earlier moment to name.
            let at = now.checked_sub(ago).unwrap_or(now);
            ended(&mut self.ended, &k.login, Ended { name: k.name, live: k.live, at, held: Duration::from_secs(k.held), told: k.told, read: k.read });
        }
        self.sweep(now);
    }
}

fn ended(all: &mut HashMap<String, Vec<Ended>>, login: &str, e: Ended) {
    let of = all.entry(login.to_string()).or_default();
    of.push(e);
    of.sort_by_key(|e| e.at);
    if of.len() > 16 {
        of.remove(0);
    }
}

/// The stream of a provider's account, as far as it can be known. Every answer about it is one of these, by [`Slot::of`].
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
pub(crate) enum Slot {
    /// Nothing says anything about now.
    #[serde(rename = "unknown")]
    Unknown,
    /// The provider counts none, asked since the last thing that happened there.
    #[serde(rename = "free")]
    Free,
    /// A device of the account is on it.
    #[serde(rename = "ours")]
    Ours,
    /// Nobody is on it. One of ours closed, and the provider goes on counting it for minutes.
    #[serde(rename = "ended")]
    Counted,
    /// It counts more than ours: someone else is on the account.
    #[serde(rename = "others")]
    Elsewhere,
}

impl Slot {
    /// `ours`: how many of its streams may be ours now; `lately`: how many were, and may still be counted when it takes
    /// long; `just`: those that usually are. `counted`: only a count asked for after the last of them closed, and after the
    /// last refusal: an earlier one tells of another moment. `new`: this core has only just started, and may not know of
    /// every one of them.
    fn of(ours: usize, lately: usize, just: usize, counted: Option<usize>, new: bool) -> Slot {
        match counted {
            _ if ours > 0 && counted.is_none_or(|n| new || n <= ours + lately) => Slot::Ours,
            None if just > 0 => Slot::Counted,
            None => Slot::Unknown,
            Some(0) => Slot::Free,
            Some(n) if n <= ours + lately => Slot::Counted,
            Some(_) if new => Slot::Unknown,
            Some(_) => Slot::Elsewhere,
        }
    }
}

#[derive(Default)]
pub struct Logins {
    state: Mutex<State>,
    /// Goes up when something was opened or closed in this core, or its player moved on.
    news: Mutex<u64>,
    /// Goes up when a home server came or went.
    server: AtomicU64,
    changed: Condvar,
}

/// When this core started, near enough.
static STARTED: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
static LOGINS: std::sync::LazyLock<Logins> = std::sync::LazyLock::new(Logins::default);

#[cfg(test)]
thread_local! {
    static NEWS_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn news_count() -> usize { NEWS_CALLS.with(|c| c.get()) }

/// Something here was opened, closed, or paused: the server is told without waiting for the next turn. Never waits.
pub(crate) fn news() {
    #[cfg(test)]
    NEWS_CALLS.with(|c| c.set(c.get() + 1));
    *LOGINS.news.lock().unwrap() += 1;
    LOGINS.changed.notify_all();
}

/// Starts this core's part: an app's core tells the server, the server watches what it is told.
pub fn start(core: &Arc<Core>) {
    std::sync::LazyLock::force(&STARTED);
    // An app's core listens too: with no server to ask, it knows its linked devices from their own word.
    let weak = Arc::downgrade(core);
    core.lan.on_presence(move |device, p| {
        if let Some(core) = weak.upgrade() {
            heard(&core, device, p);
        }
    });
    // An app that is a server too does both: it follows its own player, and watches what it is told.
    if core.link.in_app() {
        let core = core.clone();
        let _ = std::thread::Builder::new().name("core-logins".into()).spawn(move || tell(&core));
    }
    if !cfg!(target_os = "android") {
        let core = core.clone();
        let _ = std::thread::Builder::new().name("core-logins-kept".into()).spawn(move || {
            while !core.link.serves() { std::thread::sleep(Duration::from_secs(5)); }
            watch(&core)
        });
    }
}

fn clip(s: &str, most: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(most).collect()
}

#[cfg(test)]
thread_local! {
    static ITEM_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Reads a presence row's CastItem once: its media key and its title both come from it.
fn read_item(v: &Value) -> Option<CastItem> {
    #[cfg(test)]
    ITEM_READS.with(|c| c.set(c.get() + 1));
    serde_json::from_value::<CastItem>(v["item"].clone()).ok()
}

/// One stream in a presence: `item` as a CastItem, or a plain `mediaKey` for a catch-up key a CastItem can't hold.
struct Present {
    playlist: String,
    key: String,
    live: bool,
    item: Option<CastItem>,
}

fn present_key(v: &Value) -> Option<Present> {
    let item = read_item(v);
    if let Some(i) = &item {
        if let Some(key) = i.media_key() {
            let (playlist, live) = (i.playlist.clone(), i.kind == "live");
            return Some(Present { playlist, key, live, item });
        }
    }
    let key = v["mediaKey"].as_str()?;
    let mut parts = key.splitn(3, '|');
    let (kind, playlist, rest) = (parts.next()?, parts.next()?, parts.next()?);
    (matches!(kind, "movie" | "ep" | "live" | "past") && !playlist.is_empty() && !rest.is_empty())
        .then(|| Present { playlist: playlist.to_string(), key: key.to_string(), live: kind == "live", item })
}

/// A presence's streams, one per pane, or its old single item when it has no usable panes. The second value is the row id.
fn pane_views(p: &Value) -> Vec<(&Value, String, Present)> {
    let mut out = Vec::new();
    if let Some(panes) = p["panes"].as_array() {
        let mut ids = HashSet::new();
        for pane in panes.iter().take(MOST_PANES) {
            let Some(read) = present_key(pane) else { continue };
            let Some(id) = pane["id"].as_str().filter(|id| !id.is_empty()) else { continue };
            let id = clip(id, 32);
            if ids.insert(id.clone()) {
                out.push((pane, format!("{PANE}{id}"), read));
            }
        }
    }
    if out.is_empty() {
        if let Some(read) = present_key(p) {
            out.push((p, PLAYER.to_string(), read));
        }
    }
    out
}

/// One presence row as a logins row; each pane inherits the device's who and art from the top-level presence.
fn open_of(p: &Value, v: &Value, id: String, read: Present) -> Option<Open> {
    let Present { playlist, key, live: key_live, item } = read;
    let text = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let title = if text("title").is_empty() { item.map_or_else(String::new, |i| i.title) } else { text("title") };
    let pick = |k: &str| if v.get(k).is_some_and(|x| !x.is_null()) { v[k].clone() } else { p[k].clone() };
    Some(Open {
        id,
        kind: Use::Play,
        title,
        playlist,
        key,
        generation: v["generation"].as_u64().or_else(|| p["generation"].as_u64()).unwrap_or(0),
        detail: text("detail"),
        live: key_live || v["kind"].as_str() == Some("live"),
        paused: (v["playing"] == false).then_some(0),
        who: pick("who"),
        art: pick("art"),
    })
}

/// What a presence says is open: a row per pane (`mv:<id>`), falling back to the old single player.
fn players(p: &Value) -> Vec<Open> {
    pane_views(p).into_iter().filter_map(|(v, id, read)| open_of(p, v, id, read)).collect()
}

/// The local presence's rows, one per pane: (row id, playlist, key, live).
fn present_keys(p: &Value) -> Vec<(String, String, String, bool)> {
    pane_views(p).into_iter().map(|(_, id, read)| (id, read.playlist, read.key, read.live)).collect()
}

/// One local row: its row id (`player` or `mv:<id>`), its login, its media key, and whether it is live.
type LocalRow = (String, String, String, bool);

/// The local player's rows with their login: one per pane, or the old single player's.
fn local_keys(core: &Core, p: &Value) -> Vec<LocalRow> {
    present_keys(p).into_iter().filter_map(|(id, playlist, key, live)| Some((id, core.api.login_of_playlist(core, &playlist)?, key, live))).collect()
}

/// The generation the app gives its current play of `key` on `login`, if it is playing that key.
fn local_play_generation(core: &Core, login: &str, key: &str) -> Option<u64> {
    let p = crate::lanpeer::local_presence();
    let top = p["generation"].as_u64().unwrap_or(0);
    let id = local_keys(core, &p).into_iter().find(|(_, l, k, _)| l == login && k == key)?.0;
    let pane = id.strip_prefix(PANE).and_then(|id| p["panes"].as_array().into_iter().flatten().find(|x| x["id"].as_str() == Some(id)));
    Some(pane.and_then(|x| x["generation"].as_u64()).unwrap_or(top))
}

/// Keep the rows whose playlist belongs to a login; free channels, own files and unknown playlists have none.
fn with_login(open: Vec<Open>, login_of: impl Fn(&str) -> Option<String>) -> Vec<(String, Open)> {
    open.into_iter().filter_map(|o| Some((login_of(&o.playlist)?, o))).collect()
}

/// One played row's hold: its login, media key, when this core first heard it, whether it was live.
type PlayingRow = (String, String, Instant, bool);
/// A row that ended: its login, media key, how long it was open, whether it was live, and whether no remaining row
/// plays that login and key, so the gate may be told it ended.
type Gone = (String, String, Duration, bool, bool);

/// Add `now`'s rows and return each row that left or changed key, with its login, key, how long it was open and
/// whether it was live, and whether no remaining row plays that login and key. Pure.
fn track_keys(playing: &mut HashMap<String, PlayingRow>, now: &[LocalRow], at: Instant) -> Vec<Gone> {
    let mut gone = Vec::new();
    playing.retain(|id, (login, key, since, live)| {
        let stays = now.iter().any(|(i, l, k, _)| i == id && l.as_str() == login.as_str() && k.as_str() == key.as_str());
        if !stays {
            gone.push((login.clone(), key.clone(), at.saturating_duration_since(*since), *live));
        }
        stays
    });
    for (id, login, key, live) in now {
        playing.entry(id.clone()).or_insert_with(|| (login.clone(), key.clone(), at, *live));
    }
    let mut told = HashSet::new();
    gone.into_iter().map(|(login, key, held, live)| {
        let last = !playing.values().any(|(l, k, ..)| l.as_str() == login.as_str() && k.as_str() == key.as_str())
            && told.insert((login.clone(), key.clone()));
        (login, key, held, live, last)
    }).collect()
}

/// A linked device's presence.
fn heard(core: &Core, device: &str, p: &Value) {
    let open: Vec<(String, Open)> = with_login(players(p), |pl| core.api.login_of_playlist(core, pl)).into_iter().map(|(l, o)| (l, tidy(o))).collect();
    let name = clip(p["name"].as_str().unwrap_or("Device"), 60);
    let (changed, kept) = {
        let mut state = LOGINS.state.lock().unwrap();
        let was = state.shown(device);
        let shape = state.kept_shape(device);
        state.set(device, &name, open, app_row, Instant::now());
        (was != state.shown(device), shape != state.kept_shape(device))
    };
    if kept { news(); }
    if changed { say_who_watches(); }
    give_way();
}

/// What `device` plays, it plays on another network.
pub(crate) fn is_far(device: &str) {
    for r in LOGINS.state.lock().unwrap().rows.values_mut().flatten().filter(|r| r.device == device && app_row(&r.open.id)) { r.far = true; }
}

/// The app around this core shows who watches elsewhere: it asks again now, not every few seconds.
fn say_who_watches() {
    crate::lanpeer::receive(json!({ "type": "watching" }));
}

/// One presence per far device, with its active player rows: the first row also fills the old top-level fields.
fn far_values(state: &State, now: Instant) -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = Vec::new();
    for r in state.rows.values().flatten().filter(|r| r.far && app_row(&r.open.id) && !r.released) {
        let pane = json!({ "id": r.open.id.trim_start_matches(PANE), "title": r.open.title, "detail": r.open.detail,
            "kind": if r.open.live { "live" } else { "movie" }, "playing": r.paused.is_none() });
        if let Some((_, p)) = out.iter_mut().find(|(d, _)| *d == r.device) {
            if let Some(panes) = p["panes"].as_array_mut() {
                panes.push(pane);
            }
        } else {
            out.push((r.device.clone(), json!({
                "title": r.open.title, "detail": r.open.detail, "playing": r.paused.is_none(), "who": r.open.who, "art": r.open.art, "name": r.name,
                "received": crate::link::now_ms() - now.saturating_duration_since(r.heard).as_millis() as i64, "panes": [pane],
            })));
        }
    }
    out
}

/// What the account's devices that aren't on this network say they play, in the shape of a presence.
pub(crate) fn far() -> Vec<(String, Value)> {
    let now = Instant::now();
    let mut state = LOGINS.state.lock().unwrap();
    state.sweep(now);
    far_values(&state, now)
}

/// The link to `device` closed. It may have gone, or only left the network: what it played counts for a few seconds
/// more, and it is asked over the account server.
pub(crate) fn link_closed(device: &str) {
    let gone = Instant::now().checked_sub(SILENT - Duration::from_secs(8));
    {
        let mut state = LOGINS.state.lock().unwrap();
        for r in state.rows.values_mut().flatten().filter(|r| r.device == device && !r.far) {
            r.heard = gone.map_or(r.heard, |at| at.min(r.heard));
        }
    }
    say_who_watches();
    crate::relay::ask();
}

/// The same from a device on another network, over the account server (relay.rs).
pub(crate) fn heard_far(core: &Core, device: &str, p: &Value) {
    heard(core, device, p);
    let mut state = LOGINS.state.lock().unwrap();
    for r in state.rows.values_mut().flatten().filter(|r| r.device == device && app_row(&r.open.id)) {
        r.far = true;
        crate::skips::note_away();
    }
}

fn tidy(o: Open) -> Open {
    let who = o.who["id"].as_str().map_or(Value::Null, |id| json!({ "id": clip(id, 40), "name": clip(o.who["name"].as_str().unwrap_or(""), 24), "colour": o.who["colour"].as_i64().unwrap_or(0) }));
    // A picture of the film database's only: this comes from another device, and is fetched here.
    let art = o.art.as_str().filter(|a| a.len() < 80 && a.starts_with('/') && !a[1..].contains('/')).map_or(Value::Null, |a| json!(a));
    Open { id: clip(&o.id, 40), title: clip(&o.title, 120), detail: clip(&o.detail, 120), who, art, ..o }
}

/// The server's own background work leaves the logins someone watches on.
fn give_way() {
    let watching = LOGINS.state.lock().unwrap().watching_devices(None, Instant::now());
    for (login, device) in watching {
        GATE.away(&login, &device);
    }
}

/// POST /api/logins/use on the server: {device, name, open: [..]}, everything that device has open. The answer says on
/// which playlists someone else is watching, so its background work leaves them.
pub fn used(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
    let server_device = core.link.identity().map(|(id, _)| id).unwrap_or_default();
    used_with(core.link.serves(), &server_device, |pl| core.api.login_of_playlist(core, pl), body)
}

/// [`used`] with the things it reads of the core passed in, so a test can stand in for a server's playlists.
fn used_with(serves: bool, server_device: &str, login_of: impl Fn(&str) -> Option<String>, body: Option<&[u8]>) -> (u16, Value) {
    #[derive(Deserialize)]
    struct Told {
        device: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        open: Vec<Open>,
    }
    let Some(told) = body.and_then(|b| serde_json::from_slice::<Told>(b).ok()).filter(|t| !t.device.is_empty() && t.open.len() <= 32) else {
        return (400, json!({ "error": "expected {device, name, open}" }));
    };
    if !serves {
        return (404, json!({ "error": "only a server keeps this" }));
    }
    let device = clip(&told.device, 80);
    let playlists: Vec<String> = told.open.iter().map(|o| o.playlist.clone()).collect();
    let watching = told.open.iter().any(|o| o.kind.watched());
    let open = with_login(told.open, &login_of).into_iter().map(|(l, o)| (l, tidy(o))).collect();
    let now = Instant::now();
    // This and the device's presence say the same, and either may come first.
    let (watching_devices, changed) = {
        let mut state = LOGINS.state.lock().unwrap();
        let was = state.shown(&device);
        state.set(&device, &clip(&told.name, 60), open, |_| true, now);
        news();
        (state.watching_devices(Some(&device), now), was != state.shown(&device))
    };
    if changed { say_who_watches(); }
    if watching {
        crate::skips::note_device();
    }
    give_way();
    let held: Vec<String> = GATE.held().into_iter().filter(|h| h.kind.watched()).map(|h| h.login).collect();
    let watched: Vec<String> = watching_devices.iter().map(|(l, _)| l.clone()).chain(held.iter().cloned()).collect();
    let leave: Vec<String> = playlists
        .iter()
        .filter(|uid| login_of(uid).is_some_and(|l| watched.contains(&l)))
        .cloned()
        .collect();
    let mut leave_devices: Vec<Value> = Vec::new();
    for uid in &playlists {
        let Some(login) = login_of(uid) else { continue };
        for (l, d) in &watching_devices {
            if l.as_str() == login.as_str() {
                leave_devices.push(json!({ "playlist": uid, "device": d }));
            }
        }
        if !server_device.is_empty() && held.contains(&login)
            && !watching_devices.iter().any(|(l, d)| l.as_str() == login.as_str() && d.as_str() == server_device)
        {
            leave_devices.push(json!({ "playlist": uid, "device": server_device }));
        }
    }
    (200, json!({ "leave": leave, "leaveDevices": leave_devices }))
}

/// The server's own background work: whether no other device is on `login`.
pub fn free_of_others(login: &str) -> bool {
    let mut state = LOGINS.state.lock().unwrap();
    let now = Instant::now();
    state.sweep(now);
    !state.used_by_others(login, "", now)
}

/// Whether the one stream the account counts, as it said a moment ago, is a file core read and closed: it is counted for
/// minutes after. ([`claimed`] judges the same for the other devices.)
pub(crate) fn only_the_last(core: &Core, login: &str) -> bool {
    core.provider.last_count(login).0 == Some(1) && LOGINS.state.lock().unwrap().only_reads(login, Instant::now())
}

/// Whether the provider can't be counting anything on `key`'s login, as far as is known: nobody is on it, and nothing of
/// ours ended there lately. What it answers then is about the stream that was asked for.
pub(crate) fn quiet(core: &Core, key: &str) -> bool {
    let me = core.link.identity().map(|(id, _)| id).unwrap_or_default();
    login_for(core, key, None).is_none_or(|(login, _)| nothing_counted(&login, &me))
}

fn nothing_counted(login: &Value, me: &str) -> bool {
    let known = login["streams"] == 0 || (login["streams"].is_null() && login["new"] != true);
    let others = login["ours"].as_array().is_some_and(|o| o.iter().any(|o| o["device"] != me));
    // A home server running an older version doesn't say how many ended.
    known && !others && login["justEnded"].as_u64().unwrap_or(u64::from(login["ended"].is_object())) == 0
}

/// How many players of ours are on `login` now, on any device.
pub fn watching(login: &str) -> usize {
    let here = GATE.held().iter().filter(|h| h.login == login && h.kind.watched()).count();
    let now = Instant::now();
    let mut state = LOGINS.state.lock().unwrap();
    state.sweep(now);
    here + state.rows.get(login).into_iter().flatten().filter(|r| r.blocks(now)).count()
}

/// A row that stands for a claim until its device tells what it opened with it.
const CLAIM: &str = "claim";

/// POST /api/logins/claim on the server: {device, name, playlist, kind}: may that device open a connection for
/// background work now? {"leave": bool}. One device at a time gets it; the rest wait or do without.
pub fn claimed(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
    #[derive(Deserialize)]
    struct Claim {
        device: String,
        #[serde(default)]
        name: String,
        playlist: String,
        kind: Use,
    }
    let Some(c) = body.and_then(|b| serde_json::from_slice::<Claim>(b).ok()).filter(|c| !c.device.is_empty() && !c.kind.watched()) else {
        return (400, json!({ "error": "expected {device, name, playlist, kind}" }));
    };
    let Some(login) = core.api.login_of_playlist(core, &c.playlist).filter(|_| core.link.serves()) else {
        return (404, json!({ "error": "no such playlist here" }));
    };
    let device = clip(&c.device, 80);
    let kind = match c.kind {
        Use::Details => Kind::Look,
        Use::Save => Kind::Save,
        _ => Kind::Idle,
    };
    // An app with an older core asks while it is in use itself.
    if kind != Kind::Save && !crate::api::may_look(core.provider.streams_allowed(&login), crate::api::reading_time(core)) {
        return (200, json!({ "leave": false }));
    }
    let just_ended = {
        let mut state = LOGINS.state.lock().unwrap();
        let now = Instant::now();
        state.sweep(now);
        if state.used_by_others(&login, &device, now) {
            return (200, json!({ "leave": false }));
        }
        // Put down first, checked second: the server's own work looks here after taking its place in the gate.
        let open = Open { id: CLAIM.into(), kind: c.kind, playlist: c.playlist, key: String::new(), generation: 0, title: String::new(), detail: String::new(), paused: None, live: false, who: Value::Null, art: Value::Null };
        let rows = state.rows.entry(login.clone()).or_default();
        // Its last file may have closed a moment ago, before it said so.
        let its_own = rows.iter().any(|r| r.device == device && !r.open.kind.watched());
        rows.retain(|r| r.device != device || r.open.id != CLAIM);
        rows.push(Row { device: device.clone(), name: clip(&c.name, 60), open, since: now, heard: now, paused: None, released: false, far: false });
        its_own || state.only_reads(&login, now)
    };
    // A count alone doesn't stop what a person asked for: the provider says so if it won't have it.
    let free = || kind == Kind::Save || match count_within(core, &login, Duration::from_secs(3)) {
        Some(0) => true,
        // What is counted is the stream that ended last: a page's next file doesn't wait for that.
        Some(1) => just_ended && kind == Kind::Look,
        _ => false,
    };
    let leave = GATE.make_way(&login, kind) && free();
    if !leave {
        if let Some(rows) = LOGINS.state.lock().unwrap().rows.get_mut(&login) {
            rows.retain(|r| r.device != device || r.open.id != CLAIM);
        }
    }
    (200, json!({ "leave": leave }))
}

/// The provider's count, waited for no longer than whoever asks does: a slow one answers for the next to ask.
fn count_within(core: &Core, login: &str, within: Duration) -> Option<usize> {
    let (provider, login) = (core.provider.clone(), login.to_string());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(provider.count(&login, ASK)));
    rx.recv_timeout(within).ok().flatten()
}

/// An app's core, before background work on `login`: does the home server let it? None: there is none to ask.
pub(crate) fn claim(core: &Core, login: &str, kind: Kind) -> Option<bool> {
    let (device, _) = core.link.identity()?;
    let kind = match kind {
        Kind::Look => Use::Details,
        Kind::Save => Use::Save,
        Kind::Idle => Use::Idle,
    };
    let playlist = core.api.playlist_of_login(core, login)?;
    let v = post(core, "claim", &json!({ "device": device, "name": core.link.name(), "playlist": playlist, "kind": kind }), Duration::from_secs(4))?;
    v["leave"].as_bool()
}

/// Whether this core itself keeps the account's reservations: it serves as the home server, or no home server is
/// configured for it at all. A known server that can't be reached is not this.
fn authority_here(core: &Core) -> bool {
    core.link.serves() || (servers(core).is_empty() && far_server(core).is_none())
}

/// Reserves `panes` on the account's authority for `session`, replacing what that session held there. Some: the ids
/// the authority allowed; None: it couldn't be reached (or gave no proper answer), so the caller must fall back
/// conservatively. This core is the authority when it serves or no home server is configured.
pub(crate) fn reserve(core: &Core, session: &str, panes: &[Reserving]) -> Option<Vec<String>> {
    let device = core.link.identity().map(|(id, _)| id).unwrap_or_default();
    let name = core.link.name();
    if authority_here(core) {
        let login_of = |pl: &str| core.api.login_of_playlist(core, pl);
        let limit = |login: &str| {
            let (streams, allowed, age) = core.provider.last_count(login);
            (allowed.max(core.provider.streams_allowed(login)), streams.filter(|_| age.is_none_or(|s| s <= FRESH_COUNT)))
        };
        let allow = LOGINS.state.lock().unwrap().reserve_panes(Instant::now(), &device, session, panes, login_of, limit);
        news();
        return Some(allow);
    }
    if !core.link.in_app() { return None; }
    let v = post(core, "reserve", &json!({ "device": device, "name": name, "session": session, "panes": panes }), Duration::from_secs(2))?;
    v["allow"].as_array()?.iter().map(|x| x.as_str().map(str::to_string)).collect()
}

/// Releases `session`'s reservations on the account's authority.
pub(crate) fn release_reserved(core: &Core, session: &str) {
    let device = core.link.identity().map(|(id, _)| id).unwrap_or_default();
    if authority_here(core) {
        LOGINS.state.lock().unwrap().release_reservations(&device, session);
        news();
        return;
    }
    if core.link.in_app() {
        let _ = post(core, "release", &json!({ "device": device, "session": session }), Duration::from_millis(800));
    }
}

/// Binds a reservation to the actual provider opening on `login` for `key`; no reservation means this is an ordinary
/// play and nothing changes.
pub(crate) fn bound_opening(core: &Core, login: &str, key: &str) {
    let device = core.link.identity().map(|(id, _)| id).unwrap_or_default();
    if authority_here(core) {
        let now = Instant::now();
        let mut state = LOGINS.state.lock().unwrap();
        state.sweep_reserved(now);
        state.bind_reservation(login, &device, key, now);
        return;
    }
    if core.link.in_app() {
        let Some(playlist) = core.api.playlist_of_login(core, login) else { return };
        let _ = post(core, "bind", &json!({ "device": device, "playlist": playlist, "k": key }), Duration::from_millis(800));
    }
}

/// POST /api/logins/reserve on the server: {device, session, panes}: the panes this device claims for a Multiview
/// session. Replaces that session's old reservations and answers which ids fit the logins now.
pub(crate) fn reserved(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
    #[derive(Deserialize)]
    struct Ask {
        device: String,
        session: String,
        #[serde(default)]
        panes: Vec<Reserving>,
    }
    let Some(a) = body.and_then(|b| serde_json::from_slice::<Ask>(b).ok()) else {
        return (400, json!({ "error": "expected {device, name, session, panes}" }));
    };
    let valid = |s: &str, most: usize| !s.is_empty() && s.len() <= most && !s.chars().any(char::is_control);
    if !valid(&a.device, 80) || !valid(&a.session, 80) || a.panes.len() > 4 || !core.link.serves() {
        return if !core.link.serves() { (404, json!({ "error": "only a server keeps this" })) } else { (400, json!({ "error": "expected {device, session, panes}" })) };
    }
    let (device, session) = (clip(&a.device, 80), clip(&a.session, 80));
    let panes: Vec<Reserving> = a.panes.into_iter().filter_map(|p| {
        let (id, key, playlist) = (clip(&p.id, 64), clip(&p.key, 300), clip(&p.playlist, 80));
        (!id.is_empty() && !key.is_empty() && !playlist.is_empty()).then(|| Reserving {
            id, key, playlist, title: clip(&p.title, 120), detail: clip(&p.detail, 120), live: p.live,
        })
    }).collect();
    let login_of = |pl: &str| core.api.login_of_playlist(core, pl);
    let limit = |login: &str| {
        let (streams, allowed, age) = core.provider.last_count(login);
        (allowed.max(core.provider.streams_allowed(login)), streams.filter(|_| age.is_none_or(|s| s <= FRESH_COUNT)))
    };
    let allow = LOGINS.state.lock().unwrap().reserve_panes(Instant::now(), &device, &session, &panes, login_of, limit);
    (200, json!({ "allow": allow }))
}

/// POST /api/logins/release on the server: {device, session}: drops that session's reservations.
pub(crate) fn released(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
    let v = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).unwrap_or(Value::Null);
    let (Some(device), Some(session)) = (v["device"].as_str(), v["session"].as_str()) else {
        return (400, json!({ "error": "expected {device, session}" }));
    };
    let valid = |s: &str| !s.is_empty() && s.len() <= 80 && !s.chars().any(char::is_control);
    if !valid(device) || !valid(session) || !core.link.serves() {
        return if !core.link.serves() { (404, json!({ "error": "only a server keeps this" })) } else { (400, json!({ "error": "expected {device, session}" })) };
    }
    LOGINS.state.lock().unwrap().release_reservations(&clip(device, 80), &clip(session, 80));
    news();
    (200, json!({ "ok": true }))
}

/// POST /api/logins/bind on the server: {device, playlist, k}: the reservation became an actual provider opening.
pub(crate) fn bound(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
    let v = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).unwrap_or(Value::Null);
    let (Some(device), Some(playlist), Some(key)) = (v["device"].as_str(), v["playlist"].as_str(), v["k"].as_str()) else {
        return (400, json!({ "error": "expected {device, playlist, k}" }));
    };
    if device.is_empty() || playlist.is_empty() || key.is_empty() || device.len() > 80 || key.len() > 300 || !core.link.serves() {
        return if !core.link.serves() { (404, json!({ "error": "only a server keeps this" })) } else { (400, json!({ "error": "expected {device, playlist, k}" })) };
    }
    let Some(login) = core.api.login_of_playlist(core, playlist) else { return (200, json!({ "bound": false })) };
    let now = Instant::now();
    let mut state = LOGINS.state.lock().unwrap();
    state.sweep_reserved(now);
    let device = clip(device, 80);
    let found = state.reserved.get(&login).is_some_and(|l| l.iter().any(|r| r.device == device && r.key == key && !r.bound));
    if found { state.bind_reservation(&login, &device, key, now); }
    (200, json!({ "bound": found }))
}

/// What a file is, from the home server, which reads it once for every device, or with none from the device that reads
/// for the others (home.rs). None: it doesn't know, or not soon.
pub fn details(key: &str) -> Option<Value> {
    let path = format!("/api/probe?k={}", crate::search::enc(key));
    let known = |got: crate::home::Got| serde_json::from_slice::<Value>(&got.body).ok().filter(|v| v["duration"].is_number());
    // A device that can't read files itself waits as long as the reading takes.
    let within = Duration::from_secs(if crate::skips::tools().is_some() { 8 } else { 25 });
    crate::home::get(&path, within).and_then(known)
}

/// How long after a film was opened the app's player has to say that it plays it.
const BEGUN: Duration = Duration::from_secs(15);

/// How long the address of a stream, asked of the home server by no app of ours, counts as someone watching it when
/// nothing more is heard: a browser may be playing it, or it was only looked up.
const ASKED: Duration = Duration::from_secs(30);

/// A gate-held row as the login table shows it, keeping the playing key so another device can tell its channel.
fn held_open(h: &crate::api::gate::Held, kind: Use, playlist: String) -> Open {
    Open {
        id: format!("core-{}", h.id),
        kind,
        playlist,
        key: h.key.clone().unwrap_or_default(),
        generation: 0,
        title: String::new(),
        detail: String::new(),
        paused: None,
        live: h.live,
        who: Value::Null,
        art: Value::Null,
    }
}

/// Everything this core has open, as (login, what, owner device). In an app its player's own word comes first: the
/// gate only knows that a player was sent somewhere, not that it closed.
fn own_rows(core: &Core) -> Vec<(String, Open, String)> {
    let me = core.link.identity().map(|(id, _)| id).unwrap_or_default();
    let mut out: Vec<(String, Open, String)> = Vec::new();
    let mut add = |login: String, o: Open, device: String| {
        let o = tidy(o);
        if !out.iter().any(|(l, old, _)| *l == login && old.id == o.id) {
            out.push((login, o, device));
        }
    };
    if core.link.in_app() {
        for mut o in players(&crate::lanpeer::local_presence()) {
            o.who = core.link.who();
            if let Some(login) = core.api.login_of_playlist(core, &o.playlist) {
                add(login, o, me.clone());
            }
        }
    }
    for o in crate::multiview::opens(core) {
        if let Some(login) = core.api.login_of_playlist(core, &o.playlist) {
            add(login, o, me.clone());
        }
    }
    drop(add);
    for h in GATE.held() {
        let shown = |(l, o, _): &(String, Open, String)| *l == h.login && app_row(&o.id);
        // Sent to a stream, but no player says it is there: it never began, or it is a preview.
        let unowned = if h.live { SILENT } else { BEGUN };
        if h.kind.watched() && (out.iter().any(shown) || (core.link.in_app() && h.since.elapsed() > unowned)) {
            continue;
        }
        if !core.link.in_app() && h.kind == Use::Play && !h.said && h.since.elapsed() > ASKED { continue; }
        let Some(playlist) = core.api.playlist_of_login(core, &h.login) else { continue };
        // A live channel the player doesn't own up to is a preview.
        let kind = if core.link.in_app() && h.live && h.kind == Use::Play { Use::Preview } else { h.kind };
        let open = held_open(&h, kind, playlist);
        let device = owner_device(core, &me, &h.by);
        out.push((h.login, open, device));
    }
    out
}

/// Everything this core has open, as (login, what). An app tells the server under its own device id.
pub(crate) fn here(core: &Core) -> Vec<(String, Open)> {
    own_rows(core).into_iter().map(|(login, o, _)| (login, o)).collect()
}

/// The account device a player belongs to: an away tunnel's device, a linked address's device, else this core's own.
fn owner_device(core: &Core, me: &str, by: &Player) -> String {
    match by {
        Player::Away(id) => id.clone(),
        Player::Near(Some(ip)) => core.lan.at(*ip).unwrap_or_else(|| me.to_string()),
        Player::Near(None) => me.to_string(),
    }
}

/// Whether `by` is the player of `device`, as a stopped row names it.
fn owned_by(core: &Core, me: &str, device: &str, by: &Player) -> bool {
    owner_device(core, me, by) == device
}

/// Where the account's home server may be, as (secret, address), in the same order on every device. Never a helper. More
/// than one server: one that was replaced, or left the account and came back, leaves its old record behind, so whoever
/// asks goes on to the next when one is gone or knows another secret.
fn servers(core: &Core) -> Vec<(String, String)> {
    let mut all: Vec<_> = core.link.server_records().into_iter().filter(|r| !r.helper && !r.secret.is_empty()).collect();
    all.sort_by(|a, b| (&a.name, &a.secret).cmp(&(&b.name, &b.secret)));
    all.into_iter().flat_map(|r| r.near.into_iter().chain(r.far).map(move |base| (r.secret.clone(), base))).collect()
}

/// Whether the home server answered when it was last asked ([`served`]).
static SEEN: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
/// When it last couldn't be reached ([`ask`]).
static AWAY: Mutex<Option<Instant>> = Mutex::new(None);

/// A home server linked itself to this device, or its link closed: what was known of it is asked again now, not when
/// the waits are over.
pub(crate) fn server_changed() {
    *AWAY.lock().unwrap() = None;
    // Not waited for: whoever asks it right now finds out for himself.
    if let Ok(mut seen) = SEEN.try_lock() {
        *seen = None;
    }
    LOGINS.server.fetch_add(1, Ordering::SeqCst);
    news();
}

/// Whether the account's home server answers, as of a minute ago at most. It then does the background reading for every
/// device, and shares what it finds.
pub fn served(core: &Core) -> bool {
    if far_server(core).is_some() { return true; }
    let mut seen = SEEN.lock().unwrap();
    if let Some((at, up)) = *seen {
        if at.elapsed() < Duration::from_secs(60) {
            return up;
        }
    }
    let agent = ureq::AgentBuilder::new().redirects(0).timeout_connect(Duration::from_millis(1500)).timeout(Duration::from_secs(4)).build();
    // By something it only answers with its secret: one that knows another secret now does nothing for this device. (An
    // older server doesn't have it, but does the reading.)
    let up = servers(core).iter().any(|(secret, b)| {
        let answer = agent.get(&format!("{b}/api/logins")).set("Authorization", &format!("Bearer {secret}")).call();
        matches!(answer, Ok(_) | Err(ureq::Error::Status(404, _)))
    });
    *seen = Some((Instant::now(), up));
    up
}

static AGENT: std::sync::LazyLock<ureq::Agent> =
    std::sync::LazyLock::new(|| ureq::AgentBuilder::new().redirects(0).timeout_connect(Duration::from_millis(1500)).build());

/// Whether there is a home server to ask: one is known, and it wasn't out of reach moments ago.
pub(crate) fn reachable(core: &Core) -> bool {
    !servers(core).is_empty() && !only_far(core) && !AWAY.lock().unwrap().is_some_and(|at| at.elapsed() < Duration::from_secs(30))
}

/// What the home server has at `path`; of a list, only its changes.
pub(crate) fn fetch(core: &Core, path: &str, within: Duration) -> Option<crate::home::Got> {
    if only_far(core) { return None; }
    ask_as(core, |base| AGENT.get(&format!("{base}{path}")), None, within, |r| {
        let delta = r.header("X-Core-Delta").is_some();
        let now = r.header("X-Core-Now").and_then(|t| t.parse().ok());
        if path.contains("since=") && !delta {
            // The whole list: tens of MB, and not what was asked for.
            return None;
        }
        let mut body = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(r.into_reader(), 32 << 20), &mut body).ok()?;
        Some(crate::home::Got { body, delta, now })
    })
}

fn ask(core: &Core, request: impl Fn(&str) -> ureq::Request, body: Option<&Value>, within: Duration) -> Option<Value> {
    ask_as(core, request, body, within, |r| r.into_json().ok())
}

/// One request to the server, at the first of its addresses that answers; that one is asked first for the next few
/// minutes. When none does, nobody waits for it again for half a minute.
fn ask_as<T>(core: &Core, request: impl Fn(&str) -> ureq::Request, body: Option<&Value>, within: Duration, read: impl Fn(ureq::Response) -> Option<T>) -> Option<T> {
    static LAST: Mutex<Option<((String, String), Instant)>> = Mutex::new(None);
    if AWAY.lock().unwrap().is_some_and(|at| at.elapsed() < Duration::from_secs(30)) {
        return None;
    }
    let mut bases = servers(core);
    if bases.is_empty() {
        return None;
    }
    // Not for good: with two servers every device has to come back to the first.
    let last = LAST.lock().unwrap().clone().filter(|(_, since)| since.elapsed() < Duration::from_secs(300));
    if let Some((last, _)) = &last {
        bases.sort_by_key(|b| b != last);
    }
    for (secret, base) in bases {
        let r = request(&base).timeout(within).set("Authorization", &format!("Bearer {secret}"));
        let r = match body {
            Some(v) => r.send_string(&v.to_string()),
            None => r.call(),
        };
        match r {
            Ok(r) => {
                let at = (secret, base);
                if last.is_none_or(|(l, _)| l != at) {
                    *LAST.lock().unwrap() = Some((at, Instant::now()));
                }
                return read(r);
            }
            // Its record is an old one: the server has another secret now, or another took its address.
            Err(ureq::Error::Status(401 | 403, _)) => {}
            // It answered, but not with that (an older server, or it can't say): its other addresses won't either.
            Err(ureq::Error::Status(..)) => return None,
            Err(ureq::Error::Transport(t)) if !matches!(t.kind(), ureq::ErrorKind::ConnectionFailed | ureq::ErrorKind::Dns) => return None,
            Err(_) => {}
        }
    }
    *AWAY.lock().unwrap() = Some(Instant::now());
    None
}

/// The home server's library, for an app that manages it (api/manage.rs).
pub(crate) fn manage(core: &Core, path: &str, body: Option<&Value>, within: Duration) -> Option<Value> {
    // Someone is waiting for this one: that it was away a moment ago doesn't answer him.
    *AWAY.lock().unwrap() = None;
    ask(core, |base| if body.is_some() { AGENT.post(&format!("{base}{path}")) } else { AGENT.get(&format!("{base}{path}")) }, body, within)
}

/// Tells the home server what a stream turned out to be here.
pub(crate) fn tell_seen(core: &Core, seen: &Value) {
    let _ = ask(core, |base| AGENT.post(&format!("{base}/api/live/seen")), Some(seen), Duration::from_secs(5));
}

fn post(core: &Core, what: &str, body: &Value, within: Duration) -> Option<Value> {
    if let Some(server) = far_server(core) { return over_link(core, &server, &format!("/api/logins/{what}"), Some(body), within); }
    ask(core, |base| AGENT.post(&format!("{base}/api/logins/{what}")), Some(body), within)
}

/// The home server, when this device is linked to it over the account server and not to be asked at its address. A server
/// asks no other: two would ask each other in turn.
fn far_server(core: &Core) -> Option<String> { crate::far::server().filter(|_| !core.link.serves()) }

/// Its addresses are its own network's, where this device isn't: each would be waited for.
fn only_far(core: &Core) -> bool { far_server(core).is_some() && servers(core).iter().all(|(_, base)| crate::api::at_home(base)) }

fn over_link(core: &Core, server: &str, path: &str, body: Option<&Value>, within: Duration) -> Option<Value> {
    serde_json::from_slice(&core.lan.ask_with(server, path, body, within)?.body).ok()
}

/// A linked device's question to this one, the home server: who has the streams, or what it has open, wants or asks to stop.
pub(crate) fn answer_link(core: &Core, path: &str, body: Option<&Value>) -> Option<Value> {
    if !core.link.serves() { return None; }
    let body = body.map(|b| b.to_string().into_bytes());
    Some(match path {
        "/api/logins" => table(core),
        "/api/logins/use" => used(core, body.as_deref()).1,
        "/api/logins/claim" => claimed(core, body.as_deref()).1,
        "/api/logins/stop" => stop(core, body.as_deref()).1,
        "/api/logins/reserve" => reserved(core, body.as_deref()).1,
        "/api/logins/release" => released(core, body.as_deref()).1,
        "/api/logins/bind" => bound(core, body.as_deref()).1,
        _ => return None,
    })
}

fn get(core: &Core, within: Duration) -> Option<Value> {
    if let Some(server) = far_server(core) {
        // Its passes are for its own network.
        crate::pass::PASSES.store(false, Ordering::Relaxed);
        return over_link(core, &server, "/api/logins", None, within);
    }
    let at = std::cell::RefCell::new(String::new());
    let v = ask(core, |base| { *at.borrow_mut() = base.to_string(); AGENT.get(&format!("{base}/api/logins")) }, None, within)?;
    crate::pass::PASSES.store(v["passes"] == true && crate::api::at_home(&at.borrow()), Ordering::Relaxed);
    Some(v)
}

/// Where the home server passes `key` on, for this device's player (pass.rs). None: it doesn't.
pub(crate) fn passed(core: &Core, key: &str) -> Option<String> {
    let at = std::cell::RefCell::new(String::new());
    let v: Value = ask(core, |base| { *at.borrow_mut() = base.to_string(); AGENT.post(&format!("{base}/api/pass")) }, Some(&json!({ "k": key })), Duration::from_secs(8))?;
    let base = at.into_inner();
    let secret = servers(core).into_iter().find(|(_, b)| *b == base)?.0;
    crate::api::at_home(&base).then(|| Some(format!("{base}/s/{secret}{}", v["path"].as_str()?)))?
}

/// Whether one of the devices, or this one, plays on `login`, or stands still in what it plays.
pub(crate) fn plays_on(core: &Core, login: &str) -> bool {
    watching(login) > 0 || local_keys(core, &crate::lanpeer::local_presence()).iter().any(|(_, l, ..)| l.as_str() == login)
}

/// The connection this server had for all of them is closed: the provider counts it from now (pass.rs).
pub(crate) fn line_ended(core: &Core, login: &str, live: bool, held: Duration) {
    let e = Ended { name: core.link.name(), live, at: Instant::now(), held, told: true, read: false };
    ended(&mut LOGINS.state.lock().unwrap().ended, login, e);
}

/// Core opened a provider connection just to learn where a media URL leads, and closed it. It is still a stream
/// the provider may count for minutes.
pub(crate) fn read_closed(core: &Core, login: &str, held: Duration) {
    let e = Ended { name: core.link.name(), live: false, at: Instant::now(), held, told: true, read: true };
    ended(&mut LOGINS.state.lock().unwrap().ended, login, e);
}

/// Every pane the player still reports keeps the gate's direct row alive and playback current; catch-up sends no
/// progress, only presence. A player that stopped reporting is no longer kept current and ages out as before.
fn keep_playing(now: &[LocalRow]) {
    if now.is_empty() {
        return;
    }
    crate::skips::note_playback();
    for (_, login, key, _) in now {
        GATE.heard(login, key, false);
    }
}

/// One turn of `tell`'s work on the local player: refresh the rows it reports, then end the panes that left or moved on.
fn follow_players(core: &Core, playing: &mut HashMap<String, PlayingRow>, now: &[LocalRow], at: Instant) {
    keep_playing(now);
    for (login, key, held, live, last) in track_keys(playing, now, at) {
        if last {
            GATE.heard(&login, &key, true);
        }
        // This device's own is in no row, but it is counted as long as any other's.
        let e = Ended { name: core.link.name(), live, at, held, told: true, read: false };
        ended(&mut LOGINS.state.lock().unwrap().ended, &login, e);
    }
}

/// An app's core: tells the server what is open here when that changes, and again while anything is.
fn tell(core: &Core) {
    let (mut seen, mut told, mut at, mut paused) = (0, Vec::<Open>::new(), Instant::now(), HashMap::<String, Instant>::new());
    // With no server to tell, it is looked for again after a while; the player is followed all the same.
    let mut again = Instant::now();
    let mut server = 0;
    let mut playing = HashMap::<String, PlayingRow>::new();
    loop {
        {
            let n = LOGINS.news.lock().unwrap();
            seen = *LOGINS.changed.wait_timeout_while(n, TELL, |n| *n == seen).unwrap().0;
        }
        // Each pane that closed or moved on: the gate only knew that it was sent there, and hears once per key.
        let at_now = Instant::now();
        let now = local_keys(core, &crate::lanpeer::local_presence());
        follow_players(core, &mut playing, &now, at_now);
        // A server's `watch` does this.
        if !core.link.serves() {
            note_reads(core);
        }
        give_way();
        let served = LOGINS.server.load(Ordering::SeqCst);
        if served != server {
            // Another one, or the same started anew: it knows nothing of this device yet.
            (server, again) = (served, Instant::now());
            told.clear();
        }
        if Instant::now() < again {
            continue;
        }
        let mut open: Vec<Open> = here(core).into_iter().map(|(_, o)| o).collect();
        for o in open.iter_mut().filter(|o| app_row(&o.id) && o.paused.is_some()) {
            let since = *paused.entry(o.id.clone()).or_insert_with(Instant::now);
            o.paused = Some(since.elapsed().as_secs());
        }
        paused.retain(|id, _| open.iter().any(|o| o.id == *id && o.paused.is_some()));
        let same = open.len() == told.len()
            && open.iter().zip(&told).all(|(a, b)| (&a.id, a.kind, &a.title, a.paused.is_some()) == (&b.id, b.kind, &b.title, b.paused.is_some()));
        if same && (open.is_empty() || at.elapsed() < TELL) {
            continue;
        }
        let Some((device, _)) = core.link.identity() else { continue };
        let answer = post(core, "use", &json!({ "device": device, "name": core.link.name(), "open": open }), Duration::from_secs(4));
        at = Instant::now();
        let Some(answer) = answer else {
            // No server, or an old one: as before there was one. What is open is told again when it is back.
            again = Instant::now() + Duration::from_secs(30);
            told.clear();
            continue;
        };
        let mut told_devices: Vec<&str> = Vec::new();
        for e in answer["leaveDevices"].as_array().into_iter().flatten() {
            let (Some(uid), Some(device)) = (e["playlist"].as_str(), e["device"].as_str()) else { continue };
            if let Some(login) = core.api.login_of_playlist(core, uid) {
                GATE.away(&login, device);
                told_devices.push(uid);
            }
        }
        // A server too old to name the devices, or one whose own player holds it: counts as one watcher.
        for uid in answer["leave"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if !told_devices.contains(&uid) {
                if let Some(login) = core.api.login_of_playlist(core, uid) {
                    GATE.away(&login, "leave");
                }
            }
        }
        told = open;
    }
}

/// What core itself had open and closed: files it read.
fn note_reads(core: &Core) {
    let closed = GATE.closed_since();
    if closed.is_empty() {
        return;
    }
    let mut state = LOGINS.state.lock().unwrap();
    for c in closed {
        ended(&mut state.ended, &c.login, Ended { name: core.link.name(), live: c.live, at: c.at, held: c.held, told: true, read: c.read });
    }
}

/// The server: how long does the provider go on counting a stream of ours after it ended? Written to the log, and used
/// to tell "just ended" from "someone else".
fn watch(core: &Core) {
    let file = crate::base_dir().join("cache").join("logins.json");
    let clock = || crate::link::now_ms();
    if let Some(kept) = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice::<Kept>(&b).ok()) {
        LOGINS.state.lock().unwrap().restore(kept, Instant::now(), clock());
    }
    let (mut seen, mut asked, mut saved) = (0, Instant::now(), Kept::default());
    loop {
        {
            // At once when something opened or closed here: a restart may come at any moment.
            let n = LOGINS.news.lock().unwrap();
            seen = *LOGINS.changed.wait_timeout_while(n, ASK, |n| *n == seen).unwrap().0;
        }
        let now = Instant::now();
        let own: Vec<(String, bool)> = GATE.held().into_iter().map(|h| (h.login, h.live)).collect();
        note_reads(core);
        let kept = {
            let mut state = LOGINS.state.lock().unwrap();
            state.sweep(now);
            state.keep(&own, &core.link.name(), now, clock())
        };
        if !kept.like(&saved) {
            let part = file.with_extension("part");
            let written = serde_json::to_vec(&kept).is_ok_and(|b| std::fs::write(&part, b).is_ok() && std::fs::rename(&part, &file).is_ok());
            if written {
                saved = kept;
            }
        }
        give_way();
        if asked.elapsed() < ASK {
            continue;
        }
        asked = Instant::now();
        let logins: Vec<String> = LOGINS.state.lock().unwrap().ended.keys().cloned().collect();
        for login in logins {
            if own.iter().any(|(l, _)| *l == login) || LOGINS.state.lock().unwrap().rows.contains_key(&login) {
                // Another stream of ours: the count says nothing about these any more.
                if let Some(all) = LOGINS.state.lock().unwrap().ended.get_mut(&login) {
                    all.iter_mut().for_each(|e| e.told = false);
                }
                continue;
            }
            if core.provider.count(&login, Duration::ZERO) != Some(0) {
                continue;
            }
            let mut state = LOGINS.state.lock().unwrap();
            // Whatever ended while it was being asked stays.
            let Some(all) = state.ended.get_mut(&login) else { continue };
            let (gone, stay): (Vec<Ended>, Vec<Ended>) = std::mem::take(all).into_iter().partition(|e| e.at <= asked);
            *all = stay;
            // The last to close says how long, unless another kind may have been what was counted.
            if let Some(e) = gone.last().filter(|e| e.told && gone.iter().all(|o| o.live == e.live)) {
                let lag = e.at.elapsed();
                let (playlist, kind) = (core.provider.name_of(&login), if e.live { "channel" } else { "file" });
                eprintln!("logins ({playlist}): a {kind} on {}, open {} s, was counted for {} s after it closed", e.name, e.held.as_secs(), lag.as_secs());
                state.measured(e.live, lag);
            }
        }
    }
}

/// How long a play waits to hear who has the stream.
const PATIENCE: Duration = Duration::from_millis(300);
/// The same over the account server, there and back.
const PATIENCE_FAR: Duration = Duration::from_millis(1200);
/// How lately a device must have been heard from to keep another from playing: nearby ones speak every 5 s, others 15.
const FRESH: u64 = 20;
/// On another network, over the account server: once a minute.
const FRESH_FAR: u64 = 75;

/// GET /api/logins/ask?k=<media key>: would playing this need a stream another of our devices is on? {"holder": null},
/// or who to ask, as the app shows it. Answered in a moment whatever the server does, and only ever about devices
/// known to be watching: a count alone, someone else's stream or a doubtful row never holds up a play.
///
/// With it, why the provider may refuse one all the same: `verdict`, and in `ended` what was the last to stop (`here`: on
/// this device), how many seconds ago, how many the provider usually goes on counting one, whether it was a channel
/// (`live`), and whether core only read a file (`read`). `refused`: the seconds since the provider first refused it, if it
/// does: what it counted before that has been proven wrong.
pub fn asked(core: &Core, key: &str, refused: Option<u64>) -> Value {
    let Some((mut login, holder)) = login_for(core, key, None) else { return json!({ "holder": null }) };
    if let Some(ago) = refused { without_older(&mut login, ago); }
    let me = core.link.identity().map(|(id, _)| id).unwrap_or_default();
    let mut ended = login["ended"].clone();
    if ended.is_object() {
        ended["here"] = json!(ended["name"] == core.link.name().as_str());
    }
    json!({ "holder": holder, "verdict": slot_without(&login, &me), "ended": ended })
}

/// Leaves out of `login` a count from before the provider first refused, `ago` seconds since.
fn without_older(login: &mut Value, ago: u64) {
    if login["asked"].as_u64().is_some_and(|asked| asked >= ago) { login["streams"] = Value::Null; }
}

/// What the provider's count means to `me`, which only waits for a stream though its row says that it plays.
fn slot_without(login: &Value, me: &str) -> Slot {
    let ours = login["ours"].as_array().map_or(0, |o| o.iter().filter(|o| o["device"] != me).count());
    // A home server running an older version doesn't say how many ended.
    let just = login["justEnded"].as_u64().unwrap_or(u64::from(login["ended"].is_object())) as usize;
    let lately = login["lately"].as_u64().map_or(just, |n| n as usize);
    let fresh = login["asked"].as_u64().is_none_or(|s| s <= FRESH_COUNT);
    Slot::of(ours, lately, just, login["streams"].as_u64().filter(|_| fresh).map(|n| n as usize), login["new"] == true)
}

pub fn holder(core: &Core, key: &str) -> Option<Value> {
    holder_for(core, key, None)
}

/// Who is in the way of `key`, from the view of a request that came from `by` (the asking player's address). A
/// server's own players count too, unless they are this request's own local player at the same address.
pub(crate) fn holder_for(core: &Core, key: &str, by: Option<&Player>) -> Option<Value> {
    login_for(core, key, by)?.1
}

/// The home server's view of the logins when it answers: it sees other networks too.
fn located(core: &Core) -> Option<Value> {
    let told = core.link.in_app().then(|| core.api.core()).flatten().and_then(|core| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(get(&core, Duration::from_secs(2))));
        rx.recv_timeout(if crate::far::server().is_some() { PATIENCE_FAR } else { PATIENCE }).ok().flatten()
    });
    told.filter(|t| t["logins"].is_array())
}

/// What other devices are watching, from the home server if it answers, else this core's cached rows. Asks no provider.
pub(crate) fn snapshot(core: &Core) -> Value {
    table_view(core, true, false)
}

/// This core's cached rows alone, without asking the home server or refreshing any provider's count.
pub(crate) fn snapshot_local(core: &Core) -> Value {
    #[cfg(test)]
    SNAPSHOT_LOCAL_CALLS.with(|n| n.set(n.get() + 1));
    table_view(core, false, false)
}

/// The same local table for a caller that already read the provider logins.
pub(crate) fn snapshot_local_with(core: &Core, logins: &[(String, String, Vec<String>)]) -> Value {
    #[cfg(test)]
    SNAPSHOT_LOCAL_CALLS.with(|n| n.set(n.get() + 1));
    table_mode_with(core, false, logins)
}

#[cfg(test)]
thread_local! { static SNAPSHOT_LOCAL_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
pub(crate) fn snapshot_local_calls() -> usize { SNAPSHOT_LOCAL_CALLS.with(|n| n.get()) }

#[cfg(test)]
pub(crate) fn reset_snapshot_local_calls() { SNAPSHOT_LOCAL_CALLS.with(|n| n.set(0)); }

/// The one door to the table for multiview: `remote` asks the home server first, `refresh` lets the provider be asked again.
pub(crate) fn table_view(core: &Core, remote: bool, refresh: bool) -> Value {
    remote.then(|| located(core)).flatten().unwrap_or_else(|| table_mode(core, refresh))
}

/// Whether a gate hold still stands for a stream playing here, by the rule `here` shows rows by. `claimed`: the app's
/// player says it plays this key, so the hold's age doesn't matter (catch-up sends no progress and its hold lapses).
pub(crate) fn hold_counts(core: &Core, h: &crate::api::gate::Held, claimed: bool) -> bool {
    if !h.kind.watched() {
        return false;
    }
    if core.link.in_app() {
        return claimed || h.since.elapsed() <= if h.live { SILENT } else { BEGUN };
    }
    h.kind != Use::Play || h.said || h.since.elapsed() <= ASKED
}

/// One playlist's login row in `table`, with devices this core had stopped taken out of `ours`.
fn playlist_login(table: &Value, core: &Core, playlist: &str) -> Option<Value> {
    let mut login = table["logins"].as_array()?.iter().find(|l| l["playlists"].as_array().is_some_and(|p| p.iter().any(|u| u.as_str() == Some(playlist))))?.clone();
    // One that this device had stopped itself is out of the way, whatever the server still says.
    let ours = login["ours"].as_array_mut()?;
    let state = LOGINS.state.lock().unwrap();
    ours.retain(|o| !state.rows.values().flatten().any(|r| r.released && o["device"] == r.device));
    drop(state);
    Some(login)
}

/// How many fresh other-device watchers `playlist` has in `table`, and the first row (the holder card, before its name).
pub(crate) fn watchers(table: &Value, core: &Core, playlist: &str) -> Option<(usize, Option<Value>)> {
    let me = core.link.identity().map(|(id, _)| id).unwrap_or_default();
    let login = playlist_login(table, core, playlist)?;
    let watching = fresh_watchers(&login, &me);
    Some((watching.len(), watching.first().map(|r| (**r).clone())))
}

/// What `playlist`'s login is using in `table`: device rows, other devices' reservations, the provider's fresh count
/// and streams of ours it may still be releasing. None: the table has no such login.
pub(crate) fn reading_of(login: &Value, me: &str) -> Reading {
    let watching = fresh_watchers(login, me);
    let blocker = watching.first().map(|r| (**r).clone());
    let mut matched: HashMap<(String, String), usize> = HashMap::new();
    for o in &watching {
        if let (Some(d), Some(k)) = (o["device"].as_str(), o["key"].as_str()) {
            *matched.entry((d.to_string(), k.to_string())).or_default() += 1;
        }
    }
    let mut reserved = 0;
    for r in login["reserved"].as_array().into_iter().flatten() {
        let Some(d) = r["device"].as_str() else { continue };
        if d == me { continue; }
        let k = r["key"].as_str().unwrap_or("");
        if !k.is_empty() {
            if let Some(n) = matched.get_mut(&(d.to_string(), k.to_string())) {
                if *n > 0 {
                    *n -= 1;
                    continue;
                }
            }
        }
        reserved += 1;
    }
    let counted = login["streams"].as_u64()
        .filter(|_| login["asked"].as_u64().is_none_or(|s| s <= FRESH_COUNT)).map(|n| n as usize);
    let just = login["justEnded"].as_u64().or_else(|| login["lately"].as_u64())
        .unwrap_or(u64::from(login["ended"].is_object())) as usize;
    let lately = login["lately"].as_u64().map_or(just, |n| n as usize);
    let ended = if counted == Some(0) { 0 } else if counted.is_some() { just } else { lately.max(just) };
    Reading { watching: watching.len(), blocker, reserved, counted, ended }
}

pub(crate) fn reading(table: &Value, core: &Core, playlist: &str) -> Option<Reading> {
    let me = core.link.identity().map(|(id, _)| id).unwrap_or_default();
    let login = playlist_login(table, core, playlist)?;
    Some(reading_of(&login, &me))
}

/// The login `key` is played on, as the home server or this core has it, and who is in the way there.
fn login_for(core: &Core, key: &str, by: Option<&Player>) -> Option<(Value, Option<Value>)> {
    let playlist = key.split('|').nth(1)?.to_string();
    let login_key = core.api.login_of_playlist(core, &playlist)?;
    let me = core.link.identity()?.0;
    // No server, or none that answers: the devices linked to this one say themselves what they play.
    let table = located(core).unwrap_or_else(|| table(core));
    let mut login = table["logins"].as_array()?.iter().find(|l| l["playlists"].as_array().is_some_and(|p| p.iter().any(|u| *u == playlist)))?.clone();
    // One that this device had stopped itself is out of the way, whatever the server still says.
    let ours = login["ours"].as_array_mut()?;
    let state = LOGINS.state.lock().unwrap();
    ours.retain(|o| !state.rows.values().flatten().any(|r| r.released && o["device"] == r.device));
    drop(state);
    // A server's own players sit under its own device id. Count them for a request from another player, but not for
    // this core's own local player at the request's own address (a seek or the next film of one device).
    let own = core.link.serves() && match by {
        Some(player) => !GATE.playing_at(&login_key, player),
        None => !core.link.in_app(),
    };
    let watching = if own {
        match by { Some(Player::Away(id)) => fresh_rows(&login, Some(id.as_str())), _ => fresh_any(&login) }
    } else {
        fresh_watchers(&login, &me)
    };
    let Some(mut holder) = in_the_way_watching(&login, watching) else { return Some((login, None)) };
    // A home server running an older version can still supply the old fallback.
    holder["name"] = json!(crate::device::playback_name(holder["name"].as_str().unwrap_or_default(), holder["device"].as_str()?));
    holder["mine"] = json!(holder["who"]["id"] == core.link.profile().as_str());
    Some((login, Some(holder)))
}

/// Who has it now, for the device that is told to let go of its stream.
pub(crate) fn by(core: &Core) -> Value {
    json!({ "name": core.link.name(), "who": core.link.who() })
}

/// The fresh rows watching `login`, with or without this device's own rows.
fn fresh_rows<'a>(login: &'a Value, me: Option<&str>) -> Vec<&'a Value> {
    // Its account has nothing open, asked just now, though it has "played" for a while: it closed without a word.
    let nothing_open = login["streams"] == 0 && login["asked"].as_u64().is_some_and(|s| s <= 10);
    login["ours"].as_array().into_iter().flatten().filter(|o| {
        me.is_none_or(|me| o["device"] != me)
            && o["blocks"] == true
            && o["kind"] == "play"
            && o["heard"].as_u64().is_some_and(|s| s <= if o["far"] == true { FRESH_FAR } else { FRESH })
            && (o["paused"] == true || !nothing_open || o["seconds"].as_u64().unwrap_or(0) < 30)
    }).collect()
}

/// The fresh rows of other devices watching `login`.
fn fresh_watchers<'a>(login: &'a Value, me: &str) -> Vec<&'a Value> {
    fresh_rows(login, Some(me))
}

/// The fresh rows of every device watching `login`, including this server's own players.
fn fresh_any<'a>(login: &'a Value) -> Vec<&'a Value> {
    fresh_rows(login, None)
}

/// Whoever of `watching` must be asked before a play: none while the account has a stream to spare. A channel's
/// preview is nobody's film: it isn't asked about.
fn in_the_way_watching(login: &Value, watching: Vec<&Value>) -> Option<Value> {
    let first = watching.first().map(|r| (**r).clone())?;
    let allowed = login["allowed"].as_u64().unwrap_or(1).max(1) as usize;
    (watching.len() >= allowed).then_some(first)
}

/// Whoever of `login`'s other-device watchers must be asked before `me` plays.
fn in_the_way(login: &Value, me: &str) -> Option<Value> {
    in_the_way_watching(login, fresh_watchers(login, me))
}

/// Whether the server can really end this own watched row on `login`: the exact gate ffmpeg stream row it names, or
/// the app's own player here, which a release reaches. A provider URL handed to a browser or TV is out of its hands,
/// and another device's stream of the same key is not this row.
fn own_stoppable(core: &Core, login: &str, o: &Open) -> bool {
    if o.key.is_empty() || !o.kind.watched() {
        return false;
    }
    if let Some(id) = o.id.strip_prefix("core-").and_then(|s| s.parse::<u64>().ok()) {
        return GATE.has_stream_id(login, &o.key, id);
    }
    core.link.in_app()
        && local_keys(core, &crate::lanpeer::local_presence()).iter().any(|(id, l, k, _)| id == &o.id && l.as_str() == login && k.as_str() == o.key.as_str())
}

/// POST /api/logins/stop {k, device}: has that device let go of its stream, and answers once it has: {"ok": true}, or
/// {"ok": false, "error"} to show. Told directly when that device is linked to this one, over the account server when it
/// said there what it plays, else by the home server. `mine`: the asker's own profile plays there, so one that has gone
/// to sleep isn't waited for: should it be streaming after all, the provider refuses the next one, and that is said.
pub fn stop(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
    let v = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).unwrap_or(Value::Null);
    let failed = |e: &str| (200, json!({ "ok": false, "error": e }));
    let (Some(device), Some(key)) = (v["device"].as_str(), v["k"].as_str()) else {
        return (400, json!({ "error": "expected {k, device}" }));
    };
    let Some(playlist) = key.split('|').nth(1) else {
        return (400, json!({ "error": "expected {k, device}" }));
    };
    let mut v = v.clone();
    // The home server passes on who asked it.
    if !v["by"].is_object() { v["by"] = by(core); }
    let linked = core.lan.linked().iter().any(|d| d == device);
    if core.link.in_app() && !linked && !crate::relay::can_stop(device) {
        return match post(core, "stop", &v, LET_GO + Duration::from_secs(4)) {
            Some(answer) => {
                if answer["ok"] == true {
                    if let Some(login) = core.api.login_of_playlist(core, playlist) {
                        let me = core.link.identity().map(|(id, _)| id).unwrap_or_default();
                        GATE.took_over_owned(&login, device, key, |by| owned_by(core, &me, device, by));
                    }
                }
                (200, answer)
            }
            None => failed("That device can't be reached from here."),
        };
    }
    let Some(login) = core.api.login_of_playlist(core, playlist) else { return (404, json!({ "error": "no such playlist here" })) };
    let me = core.link.identity().map(|(id, _)| id).unwrap_or_default();
    if me == device {
        // This server's own player: only what it can really end is stopped; a browser or TV holding a provider URL
        // isn't, and says so as before. A running ffmpeg owned by this server's own player, or the app here via
        // release, can be.
        let mine = |by: &Player| owned_by(core, &me, &me, by);
        let (mut stopped, mut replaced) = (false, false);
        if core.link.in_app() {
            if let Some(generation) = local_play_generation(core, &login, key) {
                crate::lanpeer::receive(json!({ "type": "release", "by": v["by"], "key": key, "generation": generation }));
                let told = Instant::now();
                while told.elapsed() < Duration::from_secs(2) {
                    match local_play_generation(core, &login, key) {
                        None => { stopped = true; break; }
                        Some(now) if now != generation => { stopped = true; replaced = true; break; }
                        _ => {}
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        if replaced { return (200, json!({ "ok": true })); }
        if GATE.stop_stream(&login, key, &mine) {
            stopped = true;
        }
        if stopped {
            GATE.heard_owned(&login, key, true, &mine);
            return (200, json!({ "ok": true }));
        }
        return failed("A web player is using it. Close it in that browser.");
    }
    let state_of = || -> Option<(String, bool, u64)> {
        let mut state = LOGINS.state.lock().unwrap();
        state.sweep(Instant::now());
        let row = state.play_on(&login, device, key)?;
        Some((crate::device::playback_name(&row.name, device), row.paused.is_some(), row.open.generation))
    };
    let Some((name, was_paused, generation)) = state_of() else {
        GATE.took_over_owned(&login, device, key, |by| owned_by(core, &me, device, by));
        return (200, json!({ "ok": true }));
    };
    let still = || -> Option<(String, bool)> {
        let mut state = LOGINS.state.lock().unwrap();
        state.sweep(Instant::now());
        let row = state.play_on(&login, device, key).filter(|r| r.open.generation == generation)?;
        Some((crate::device::playback_name(&row.name, device), row.paused.is_some()))
    };
    let newer = || -> bool {
        let mut state = LOGINS.state.lock().unwrap();
        state.sweep(Instant::now());
        state.play_on(&login, device, key).is_some_and(|r| r.open.generation != generation)
    };
    let release = json!({ "type": "release", "by": v["by"], "key": key, "generation": generation });
    if !core.lan.command(device, release) && (linked || !crate::relay::stop(core, device, &v["by"], key, generation)) {
        return failed(&format!("{name} can't be reached from here."));
    }
    let took_over = || if !newer() { GATE.took_over_owned(&login, device, key, |by| owned_by(core, &me, device, by)); };
    let told = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(100));
        match still() {
            None => {
                took_over();
                return (200, json!({ "ok": true }));
            }
            // The older app keeps the title, paused, with its stream closed. One that was paused before can't show that
            // it closed it, so it gets the time to.
            Some((_, true)) if !was_paused || told.elapsed() > Duration::from_secs(2) => {
                if let Some(rows) = LOGINS.state.lock().unwrap().rows.get_mut(&login) {
                    rows.iter_mut().filter(|r| r.device == device).for_each(|r| r.released = true);
                }
                took_over();
                return (200, json!({ "ok": true }));
            }
            Some(_) if v["mine"] == true && told.elapsed() > LET_GO_MINE => {
                if let Some(rows) = LOGINS.state.lock().unwrap().rows.get_mut(&login) {
                    rows.iter_mut().filter(|r| r.device == device).for_each(|r| r.released = true);
                }
                took_over();
                return (200, json!({ "ok": true }));
            }
            _ if told.elapsed() > LET_GO => return failed(&format!("{name} didn't stop.")),
            _ => {}
        }
    }
}

/// How long a device told to stop has to do it.
const LET_GO: Duration = Duration::from_secs(8);
const LET_GO_MINE: Duration = Duration::from_millis(2500);

/// GET /api/logins: who is on each of the account's playlists. An app's core passes on the server's answer; with none,
/// it says what it knows itself (`"server": false`).
pub fn view(core: &Core) -> Value {
    if core.link.in_app() {
        if let Some(v) = get(core, Duration::from_secs(4)).filter(|v| v["logins"].is_array()) {
            return v;
        }
    }
    table(core)
}

/// Whether someone who isn't one of our devices is on any login, as far as the last count says.
pub fn strangers(core: &Core) -> bool {
    table(core)["logins"].as_array().is_some_and(|l| l.iter().any(|l| l["verdict"] == json!(Slot::Elsewhere)))
}

/// How long background work rests after finding a login in use: a minute for our own devices; for someone else 10
/// minutes, then 30 at a time for as long as they stay (`again`).
pub fn rest_for(strangers: bool, again: bool) -> Duration {
    Duration::from_secs(match (strangers, again) {
        (false, _) => 60,
        (true, false) => 600,
        (true, true) => 1800,
    })
}

fn table(core: &Core) -> Value {
    table_mode(core, true)
}

/// Schedules the provider's next count only for a view that asks for one; a cached holder lookup passes false.
pub(crate) fn refresh_counts(refresh: bool, count_soon: impl FnOnce()) {
    if refresh {
        count_soon();
    }
}

/// `refresh`: ask the provider to count again in the background. Never when only a holder is being looked up.
fn table_mode(core: &Core, refresh: bool) -> Value {
    let logins = core.provider.logins();
    table_mode_with(core, refresh, &logins)
}

/// The table for provider logins the caller has already read, so a reply need not read and sort them twice.
fn table_mode_with(core: &Core, refresh: bool, logins: &[(String, String, Vec<String>)]) -> Value {
    let now = Instant::now();
    let own = own_rows(core);
    let me = core.link.identity().map(|(id, _)| id).unwrap_or_default();
    let near = core.lan.linked();
    let mut state = LOGINS.state.lock().unwrap();
    state.sweep(now);
    state.sweep_reserved(now);
    let new = STARTED.elapsed() < SILENT.max(state.linger(false));
    let logins: Vec<Value> = logins
        .iter()
        .map(|(login, name, playlists)| {
            let mut ours: Vec<Value> = Vec::new();
            for r in state.rows.get(login).into_iter().flatten() {
                ours.push(json!({ "device": r.device, "name": crate::device::playback_name(&r.name, &r.device), "kind": r.open.kind, "title": r.open.title, "detail": r.open.detail, "key": r.open.key, "who": r.open.who, "art": r.open.art,
                    "seconds": now.saturating_duration_since(r.since).as_secs(), "heard": now.saturating_duration_since(r.heard).as_secs(),
                    "paused": r.paused.is_some(), "pausedFor": r.paused.map(|at| now.saturating_duration_since(at).as_secs()),
                    "blocks": r.blocks(now), "far": r.far, "canStop": near.contains(&r.device) || (r.far && crate::relay::can_stop(&r.device)) }));
            }
            for (_, o, device) in own.iter().filter(|(l, _, _)| l == login) {
                // A browser playing through this server isn't a device of the account.
                let name = if o.kind.watched() && !core.link.in_app() { "A web player".into() } else { core.link.name() };
                ours.push(json!({ "device": device, "name": name, "kind": o.kind, "title": o.title, "detail": o.detail, "key": o.key, "who": o.who, "art": o.art, "seconds": 0, "heard": 0,
                    "paused": o.paused.is_some(), "pausedFor": o.paused, "blocks": o.kind.watched(), "canStop": o.kind.watched() && own_stoppable(core, login, o) }));
            }
            let (streams, allowed, age) = core.provider.last_count(login);
            let (just_ended, lately) = (state.just_ended(login, now), state.lately(login, now));
            // What was counted before the last one closed isn't about now.
            let closed = lately.last().map(|e| e.at);
            let streams = streams.filter(|_| closed.is_none_or(|closed| core.provider.counted_at(login).is_some_and(|asked| asked >= closed)));
            let reserved: Vec<Value> = state.reserved.get(login).map_or_else(Vec::new, |rs| rs.iter()
                .map(|r| json!({ "device": r.device, "id": r.id, "key": r.key })).collect());
            json!({
                "playlists": playlists, "name": name, "ours": ours, "allowed": allowed, "streams": streams, "asked": age,
                "ended": lately.last().map(|e| json!({ "name": e.name, "seconds": now.saturating_duration_since(e.at).as_secs(), "usual": state.usual(e.live).map(|d| d.as_secs()), "live": e.live, "read": e.read })),
                "justEnded": just_ended.len(), "lately": lately.len(), "new": new, "reserved": reserved,
                "verdict": Slot::of(ours.len(), lately.len(), just_ended.len(), streams.filter(|_| age.is_some_and(|s| s <= FRESH_COUNT)), new),
            })
        })
        .collect();
    drop(state);
    refresh_counts(refresh, || core.provider.count_soon(ASK));
    json!({ "server": core.link.serves(), "passes": crate::pass::on(core), "logins": logins })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(id: &str, kind: Use, title: &str) -> (String, Open) {
        ("a".into(), Open { id: id.into(), kind, playlist: "p".into(), key: String::new(), generation: 0, title: title.into(), detail: String::new(), paused: None, live: false, who: Value::Null, art: Value::Null })
    }
    /// A device that waits plays nothing yet: a stream still counted is one that ended, or a stranger's.
    #[test]
    fn a_waiting_device_is_not_what_is_counted() {
        let login = |streams: Value, ended: u64, others: &[&str]| json!({ "streams": streams, "justEnded": ended, "new": false,
            "ours": std::iter::once(&"me").chain(others).map(|d| json!({ "device": d })).collect::<Vec<_>>() });
        let says = |streams: Value, ended: u64, others: &[&str]| slot_without(&login(streams, ended, others), "me");
        assert_eq!(says(json!(1), 1, &[]), Slot::Counted);
        assert_eq!(says(json!(1), 0, &[]), Slot::Elsewhere);
        assert_eq!(says(json!(0), 0, &[]), Slot::Free);
        assert_eq!(says(json!(1), 0, &["tv"]), Slot::Ours);
        assert_eq!(says(Value::Null, 1, &[]), Slot::Counted, "one closed a moment ago is counted, whether or not that was asked");
        assert_eq!(says(Value::Null, 0, &[]), Slot::Unknown);
        assert_eq!(says(json!(2), 0, &["tv"]), Slot::Elsewhere);
        assert_eq!(serde_json::to_value([Slot::Free, Slot::Counted, Slot::Elsewhere]).unwrap(), json!(["free", "ended", "others"]), "as older apps know them");
        let mut old = login(json!(1), 0, &[]);
        old["asked"] = json!(FRESH_COUNT + 1);
        assert_eq!(slot_without(&old, "me"), Slot::Unknown, "what was counted a while ago accuses nobody");
        let mut long = login(json!(1), 0, &[]);
        long["lately"] = json!(1);
        assert_eq!(slot_without(&long, "me"), Slot::Counted, "counted for longer than usual");
        assert!(nothing_counted(&login(json!(0), 0, &[]), "me") && !nothing_counted(&json!({ "streams": 0, "ours": [], "ended": { "name": "TV" } }), "me"), "an older server");
        let quiet = |streams: Value, ended: u64, others: &[&str]| nothing_counted(&login(streams, ended, others), "me");
        assert!(quiet(json!(0), 0, &[]) && quiet(Value::Null, 0, &[]));
        assert!(!quiet(json!(1), 0, &[]) && !quiet(json!(0), 1, &[]) && !quiet(json!(0), 0, &["tv"]));
    }

    /// 2026-12-31: a count of none from before the refusal had the player say that the copy was at fault, and ten seconds
    /// later that the provider was still counting a file.
    #[test]
    fn a_count_from_before_the_refusal_says_nothing() {
        let login = |asked: u64, ended: u64| json!({ "streams": 0, "asked": asked, "justEnded": ended, "new": false, "ours": [] });
        let says = |asked: u64, ended: u64, refused: u64| { let mut l = login(asked, ended); without_older(&mut l, refused); slot_without(&l, "me") };
        assert_eq!(says(8, 1, 3), Slot::Counted);
        assert_eq!(says(8, 0, 3), Slot::Unknown, "nobody is accused");
        assert_eq!(says(1, 0, 3), Slot::Free, "asked since, it stands");
    }

    fn names(s: &State) -> Vec<String> {
        s.rows.get("a").into_iter().flatten().map(|r| format!("{} {:?} {}", r.device, r.open.kind, r.open.title)).collect()
    }

    #[test]
    fn a_device_has_what_it_last_said_and_nothing_once_silent() {
        let (mut s, t) = (State::default(), Instant::now());
        s.set("tv", "TV", vec![open("player", Use::Play, "X"), open("core-1", Use::Idle, "")], |_| true, t);
        s.set("phone", "Phone", vec![open("core-1", Use::Details, "")], |_| true, t);
        assert_eq!(names(&s), ["tv Play X", "tv Idle ", "phone Details "]);
        s.set("tv", "TV", vec![open("player", Use::Play, "X")], |_| true, t + Duration::from_secs(30));
        assert_eq!(names(&s), ["tv Play X", "phone Details "]);
        assert!(s.ended["a"].last().unwrap().told);
        s.sweep(t + SILENT);
        assert_eq!(names(&s), ["tv Play X"], "the phone went quiet");
        let last = s.ended["a"].iter().find(|e| e.name == "Phone").unwrap();
        assert!(!last.told && last.at == t, "its end is only a guess");
        s.sweep(t + Duration::from_secs(30) + SILENT);
        assert!(s.rows.is_empty());
    }

    #[test]
    fn presence_and_the_devices_core_are_one_player() {
        let (mut s, t) = (State::default(), Instant::now());
        s.set("tv", "TV", vec![open("player", Use::Play, "X"), open("core-7", Use::Idle, "")], |_| true, t);
        // Presence speaks for the player only.
        s.set("tv", "TV", vec![open("player", Use::Play, "Y")], |id| id == PLAYER, t);
        assert_eq!(names(&s), ["tv Play Y", "tv Idle "]);
        s.set("tv", "TV", vec![], |id| id == PLAYER, t);
        assert_eq!(names(&s), ["tv Idle "]);
    }

    #[test]
    fn a_preview_does_not_keep_a_stop_waiting() {
        let (mut s, t) = (State::default(), Instant::now());
        s.set("tv", "TV", vec![open("core-1", Use::Preview, ""), open(PLAYER, Use::Play, "X")], |_| true, t);
        assert_eq!(s.play_on("a", "tv", "").unwrap().open.title, "X");
        s.set("tv", "TV", vec![], |id| id == PLAYER, t);
        assert!(s.play_on("a", "tv", "").is_none());
        assert_eq!(names(&s), ["tv Preview "]);
    }

    #[test]
    fn a_player_paused_for_long_doesnt_block() {
        let (mut s, t) = (State::default(), Instant::now());
        let paused = |secs| {
            let mut o = open("player", Use::Play, "X");
            o.1.paused = Some(secs);
            vec![o]
        };
        let after = |m: u64| t + Duration::from_secs(m * 60);
        s.set("tv", "TV", vec![open("player", Use::Play, "X")], |_| true, t);
        assert_eq!(s.watched(None, t), ["a"]);
        assert!(s.watched(Some("tv"), t).is_empty(), "not in its own way");
        // Presence says "paused" each time, never since when.
        for m in 0..=14 {
            s.set("tv", "TV", paused(0), |_| true, after(m));
            s.sweep(after(m));
        }
        assert_eq!(s.watched(None, after(14)), ["a"]);
        s.rows.get_mut("a").unwrap()[0].heard = after(16);
        assert!(s.watched(None, after(16)).is_empty(), "still in the table, but no longer in the way");
        assert_eq!(names(&s), ["tv Play X"]);
        s.set("tv", "TV", vec![open("player", Use::Play, "X")], |_| true, after(16));
        assert_eq!(s.watched(None, after(16)), ["a"], "it went on");
        s.set("tv", "TV", paused(16 * 60), |_| true, after(17));
        assert!(s.watched(None, after(17)).is_empty(), "a core knows since when");
    }

    #[test]
    fn one_device_at_a_time_reads_in_the_background() {
        let (mut s, t) = (State::default(), Instant::now());
        assert!(!s.used_by_others("a", "tv", t));
        s.set("tv", "TV", vec![open("claim", Use::Details, "")], |_| true, t);
        assert!(!s.used_by_others("a", "tv", t) && s.used_by_others("a", "phone", t) && !s.used_by_others("b", "phone", t));
        let mut paused = open("player", Use::Play, "X");
        paused.1.paused = Some(PAUSED.as_secs());
        s.set("tv", "TV", vec![paused], |_| true, t);
        assert!(!s.used_by_others("a", "phone", t), "paused for long: not in the way");
    }

    #[test]
    fn background_work_keeps_trying_when_someone_else_is_on_it() {
        let minutes = |s, a| rest_for(s, a).as_secs() / 60;
        assert_eq!([minutes(false, false), minutes(false, true), minutes(true, false), minutes(true, true)], [1, 1, 10, 30]);
    }

    #[test]
    fn a_restart_forgets_no_stream_of_ours() {
        let (mut s, t) = (State::default(), Instant::now());
        let mut channel = open("player", Use::Play, "One");
        channel.1.live = true;
        s.set("tv", "TV", vec![channel], |_| true, t);
        s.set("tv", "TV", vec![], |_| true, t);
        s.set("phone", "Phone", vec![open("player", Use::Play, "X")], |_| true, t);
        s.measured(true, Duration::from_secs(70));
        let kept = s.keep(&[("b".into(), false)], "Server", t, 1_000_000);
        assert!(kept.like(&s.keep(&[("b".into(), false)], "Server", t, 1_000_000)));
        let text = serde_json::to_string(&kept).unwrap();
        assert!(!text.contains("One") && !text.contains('X'), "no titles");

        let mut new = State::default();
        let later = t + Duration::from_secs(60);
        new.restore(serde_json::from_str(&text).unwrap(), later, 1_060_000);
        assert_eq!(new.lags[1], [Duration::from_secs(70)]);
        assert_eq!(new.linger(true), Duration::from_secs(84));
        let names = |s: &State, l: &str, at| s.just_ended(l, at).iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&new, "a", later), ["TV", "Phone"]);
        assert_eq!(names(&new, "b", later), ["Server"], "what this core had open itself");
        assert_eq!(names(&new, "a", t + Duration::from_secs(90)), ["Phone"], "a channel is counted out sooner than a file");
        assert!(names(&new, "a", later + LINGER).is_empty());
    }

    /// A film that was stopped a moment ago is about to be gone on with elsewhere: no page's file is read in between.
    #[test]
    fn reads_follow_reads_but_not_a_film() {
        let (mut s, t) = (State::default(), Instant::now());
        assert!(!s.only_reads("a", t), "nothing ended");
        s.set("tv", "TV", vec![open("core-1", Use::Details, "")], |_| true, t);
        s.set("tv", "TV", vec![], |_| true, t);
        assert!(s.only_reads("a", t));
        s.set("tv", "TV", vec![open(PLAYER, Use::Play, "X")], |_| true, t);
        s.set("tv", "TV", vec![], |_| true, t);
        assert!(!s.only_reads("a", t));
        let late = t + Duration::from_secs(500);
        assert!(s.just_ended("a", late).is_empty() && s.lately("a", late).len() == 2, "past the usual, but still ours");
        assert!(s.lately("a", t + LATELY).is_empty());
    }

    #[test]
    fn who_is_asked_before_a_play() {
        let row = |device: &str, more: Value| {
            let mut o = json!({ "device": device, "kind": "play", "blocks": true, "heard": 3, "seconds": 600, "paused": false });
            o.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            o
        };
        let none = || json!({});
        let who = |streams: Value, asked: u64, allowed: u64, ours: Vec<Value>| {
            in_the_way(&json!({ "streams": streams, "asked": asked, "allowed": allowed, "ours": ours }), "me").map(|o| o["device"].as_str().unwrap().to_string())
        };
        let tv = || Some("tv".to_string());
        assert_eq!(who(json!(1), 5, 1, vec![row("tv", none())]), tv());
        assert_eq!(who(json!(1), 5, 1, vec![]), None, "a count alone never stops a play");
        assert_eq!(who(json!(1), 5, 1, vec![row("me", none())]), None, "one's own");
        assert_eq!(who(json!(1), 5, 1, vec![row("tv", json!({ "kind": "idle" })), row("tv", json!({ "kind": "details" }))]), None);
        assert_eq!(who(json!(1), 5, 1, vec![row("tv", json!({ "kind": "preview" }))]), None);
        assert_eq!(who(json!(1), 5, 1, vec![row("tv", json!({ "blocks": false }))]), None, "paused for long, or told to stop");
        assert_eq!(who(json!(1), 5, 1, vec![row("tv", json!({ "heard": 30 }))]), None, "not heard from lately");
        assert_eq!(who(json!(0), 5, 1, vec![row("tv", none())]), None, "it has nothing open");
        assert_eq!(who(json!(0), 5, 1, vec![row("tv", json!({ "seconds": 5 }))]), tv(), "it has only just begun");
        assert_eq!(who(json!(0), 60, 1, vec![row("tv", none())]), tv(), "an old count says nothing");
        assert_eq!(who(json!(0), 5, 1, vec![row("tv", json!({ "paused": true }))]), tv(), "paused: its owner is asked");
        assert_eq!(who(json!(null), 0, 1, vec![row("tv", none())]), tv());
        assert_eq!(who(json!(1), 5, 2, vec![row("tv", none())]), None, "one to spare");
        assert_eq!(who(json!(2), 5, 2, vec![row("tv", none()), row("phone", none())]), tv());
    }

    #[test]
    fn a_device_told_to_stop_blocks_again_once_it_plays() {
        let (mut s, t) = (State::default(), Instant::now());
        let say = |s: &mut State, title: &str, paused: Option<u64>| {
            let mut o = open("player", Use::Play, title);
            o.1.paused = paused;
            s.set("tv", "TV", vec![o], |_| true, t);
        };
        say(&mut s, "X", Some(0));
        s.rows.get_mut("a").unwrap()[0].released = true;
        say(&mut s, "X", Some(0));
        assert!(s.watched(None, t).is_empty(), "still paused where it was stopped");
        say(&mut s, "X", None);
        assert_eq!(s.watched(None, t), ["a"]);
        s.rows.get_mut("a").unwrap()[0].released = true;
        say(&mut s, "Y", Some(0));
        assert_eq!(s.watched(None, t), ["a"], "another title");
    }

    #[test]
    fn background_work_is_in_nobodys_way() {
        let (mut s, t) = (State::default(), Instant::now());
        s.set("tv", "TV", vec![open("core-1", Use::Idle, ""), open("core-2", Use::Details, "")], |_| true, t);
        assert!(s.watched(None, t).is_empty());
    }

    #[test]
    fn what_the_providers_count_means() {
        assert_eq!(Slot::of(0, 0, 0, Some(0), false), Slot::Free);
        assert_eq!(Slot::of(0, 1, 1, Some(0), false), Slot::Free, "already counted out");
        assert_eq!(Slot::of(1, 0, 0, Some(0), false), Slot::Ours, "paused, or not counted yet");
        assert_eq!(Slot::of(1, 0, 0, Some(1), false), Slot::Ours);
        assert_eq!(Slot::of(0, 1, 1, Some(1), false), Slot::Counted);
        assert_eq!(Slot::of(0, 0, 0, Some(1), false), Slot::Elsewhere);
        assert_eq!(Slot::of(1, 0, 0, Some(2), false), Slot::Elsewhere, "ours and one more");
        assert_eq!(Slot::of(1, 1, 1, Some(2), false), Slot::Ours);
        assert_eq!(Slot::of(0, 2, 2, Some(2), false), Slot::Counted);
        assert_eq!(Slot::of(0, 0, 0, None, false), Slot::Unknown);
        assert_eq!(Slot::of(1, 0, 0, None, false), Slot::Ours);
        assert_eq!(Slot::of(0, 0, 0, Some(1), true), Slot::Unknown, "just started: nobody has told it yet");
        assert_eq!(Slot::of(1, 0, 0, Some(2), true), Slot::Ours);
        assert_eq!(Slot::of(0, 0, 0, Some(0), true), Slot::Free);
    }

    #[test]
    fn how_long_an_ended_stream_counts_is_learnt() {
        let mut s = State::default();
        assert_eq!(s.linger(false), LINGER);
        s.measured(false, Duration::from_secs(100));
        s.measured(false, Duration::from_secs(50));
        assert_eq!((s.usual(false), s.usual(true)), (Some(Duration::from_secs(100)), None));
        assert_eq!(s.linger(false), Duration::from_secs(120));
        for _ in 0..8 {
            s.measured(false, Duration::from_secs(1));
        }
        assert_eq!(s.linger(false), Duration::from_secs(30));
    }

    #[test]
    fn whose_profile_watches_comes_with_what_it_watches() {
        let item = json!({ "kind": "movie", "playlist": "p1", "id": "7", "title": "X", "positionMs": 1, "durationMs": 2 });
        let who = |id: &str| json!({ "id": id, "name": "Sam", "colour": 2 });
        let said = |who: Value, art: &str| {
            let rows = players(&json!({ "title": "X", "playing": true, "item": item, "who": who, "art": art }));
            assert_eq!(rows.len(), 1);
            tidy(rows.into_iter().next().unwrap())
        };
        let o = said(who("ab"), "/poster.jpg");
        assert_eq!((&o.who["name"], &o.art), (&json!("Sam"), &json!("/poster.jpg")));
        for bad in ["https://elsewhere.example/x.jpg", "//elsewhere.example/x.jpg", "/a/b.jpg", "x.jpg"] { assert!(said(who("ab"), bad).art.is_null(), "{bad}"); }
        assert!(said(json!("Sam"), "").who.is_null());
        // It goes to the home server and back whole, and what an older app tells it has neither.
        assert_eq!(serde_json::from_value::<Open>(json!(o)).unwrap(), o);
        assert!(serde_json::from_value::<Open>(json!({ "id": "player", "kind": "play", "playlist": "p1" })).unwrap().who.is_null());
        // Another profile on the same title is news; the same again isn't.
        let (mut s, t) = (State::default(), Instant::now());
        let mut say = |who: Value| { s.set("tv", "TV", vec![("a".into(), said(who, ""))], |_| true, t); s.shown("tv") };
        let sam = say(who("ab"));
        assert!(sam == say(who("ab")) && sam != say(who("cd")));
    }

    #[test]
    fn older_apps_presence_is_understood() {
        let p = json!({ "device": "tv", "name": "Living room TV", "title": "X", "detail": "S1 · E2", "kind": "episode", "playing": true,
            "item": { "kind": "episode", "playlist": "p1", "id": "7", "series": "3", "title": "X", "positionMs": 1, "durationMs": 2 } });
        let rows = players(&p);
        assert_eq!(rows.len(), 1, "the old single player is one row");
        let o = &rows[0];
        assert_eq!((o.id.as_str(), o.playlist.as_str(), o.title.as_str(), o.detail.as_str(), o.paused), ("player", "p1", "X", "S1 · E2", None));
        assert!(o.who.is_null() && o.art.is_null(), "it doesn't say who");
        assert!(players(&json!({ "device": "tv", "remote": true })).is_empty(), "nothing playing");
        assert!(players(&json!({ "title": "A recording", "kind": "recording" })).is_empty(), "not from a playlist");
    }

    /// Each presence row's CastItem is read once, for both its key and its title, not once per asker.
    #[test]
    fn a_presence_item_is_read_once_per_row() {
        let p = json!({ "title": "X", "playing": true,
            "item": { "kind": "movie", "playlist": "p1", "id": "7", "title": "X", "positionMs": 1, "durationMs": 2 } });
        let reads = || ITEM_READS.with(|c| { let n = c.get(); c.set(0); n });
        ITEM_READS.with(|c| c.set(0));
        assert_eq!(players(&p).len(), 1);
        assert_eq!(reads(), 1, "players read the same item more than once");
        assert_eq!(present_keys(&p).len(), 1);
        assert_eq!(reads(), 1, "present_keys read the item more than once");
        let two = presence(json!([pane("p0", film("One", "p1", "7"), true), pane("p1", live("Two", "p1", "8"), true)]));
        assert_eq!(players(&two).len(), 2);
        assert_eq!(reads(), 2, "two panes are two reads");
        assert_eq!(present_keys(&two).len(), 2);
        assert_eq!(reads(), 2, "two panes are two reads for keys too");
        let past = json!({ "title": "Catch-up", "playing": true, "mediaKey": "past|p1|5|1700000000|60" });
        assert_eq!(players(&past).len(), 1);
        assert_eq!(reads(), 1, "a plain mediaKey needs one item read, not three");
    }

    /// A position tick from another device keeps its rows alive without waking the logins threads every second.
    #[test]
    fn a_remote_position_tick_does_not_wake_logins_work() {
        let _one = PLAYLIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tag = std::process::id();
        let dir = std::env::temp_dir().join(format!("jasktv-heard-wake-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let core = bare_core(&dir);
        let uid = format!("heard{tag}");
        core.link.put_record("pl", &uid, json!({ "kind": "M3U", "url": format!("http://p-heard-{tag}.invalid"), "username": "u", "name": "P", "enabled": true })).unwrap();
        let login = core.api.login_of_playlist(&core, &uid).unwrap();
        let device = format!("dev-heard-{tag}");
        let p = json!({ "name": "TV", "title": "Dune", "kind": "movie", "playing": true,
            "item": { "kind": "movie", "playlist": uid.as_str(), "id": "1", "title": "Dune", "positionMs": 1, "durationMs": 2 },
            "positionMs": 1, "durationMs": 2, "at": 1 });
        heard(&core, &device, &p);
        let base = news_count();
        let mut tick = p.clone();
        tick["positionMs"] = json!(5000);
        tick["item"]["positionMs"] = json!(5000);
        tick["at"] = json!(5);
        heard(&core, &device, &tick);
        assert_eq!(news_count(), base, "a remote position tick woke the logins loops");
        let mut paused = p.clone();
        paused["playing"] = json!(false);
        heard(&core, &device, &paused);
        assert_eq!(news_count(), base + 1, "a remote pause wakes them");
        heard(&core, &device, &json!({ "name": "TV" }));
        assert_eq!(news_count(), base + 2, "closing the remote player wakes them");
        GATE.took_over(&login, &device, "");
        let mut state = LOGINS.state.lock().unwrap();
        state.rows.remove(&login);
        state.ended.remove(&login);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn presence(panes: Value) -> Value {
        json!({ "title": "Chosen", "detail": "S1 · E1", "playing": true, "who": { "id": "ab", "name": "Sam" }, "art": "/poster.jpg", "panes": panes })
    }

    fn pane(id: &str, item: Value, playing: bool) -> Value {
        let (title, kind) = (item["title"].clone(), item["kind"].clone());
        json!({ "id": id, "item": item, "title": title, "detail": "S1 · E1", "kind": kind, "playing": playing })
    }

    fn live(id: &str, uid: &str, n: &str) -> Value { json!({ "kind": "live", "playlist": uid, "id": n, "title": id }) }
    fn film(id: &str, uid: &str, n: &str) -> Value { json!({ "kind": "movie", "playlist": uid, "id": n, "title": id }) }

    #[test]
    fn two_panes_become_two_rows_with_distinct_ids_and_their_own_state() {
        let p = presence(json!([pane("p0", live("One", "p1", "7"), true), pane("p1", film("Two", "p1", "8"), false)]));
        let rows = players(&p);
        assert_eq!(rows.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(), ["mv:p0", "mv:p1"]);
        assert_eq!(rows.iter().map(|o| o.title.as_str()).collect::<Vec<_>>(), ["One", "Two"]);
        assert_eq!(rows.iter().map(|o| (o.playlist.as_str(), o.live, o.paused)).collect::<Vec<_>>(), [("p1", true, None), ("p1", false, Some(0))]);
        assert!(rows.iter().all(|o| o.who["name"] == "Sam" && o.art == "/poster.jpg"), "each pane takes the device's profile and poster");
        // A catch-up key arrives as a plain mediaKey (no CastItem can hold `past|`).
        let past = presence(json!([{ "id": "p2", "mediaKey": "past|p1|5|1700000000|60", "title": "Catch-up", "playing": true }]));
        let rows = players(&past);
        assert_eq!((rows.len(), rows[0].playlist.as_str(), rows[0].live), (1, "p1", false));
        // A broken pane is skipped; with no usable pane the old top-level item still stands for one row.
        let mixed = json!({ "playing": true, "item": { "kind": "movie", "playlist": "p1", "id": "9", "title": "Old" },
            "panes": [{ "id": "p0", "item": { "kind": "movie", "playlist": "p1", "id": "" } }, { "id": "", "item": film("Two", "p1", "8") }] });
        assert_eq!(players(&mixed).iter().map(|o| o.id.as_str()).collect::<Vec<_>>(), ["player"], "falls back to the old item");
    }

    #[test]
    fn removing_one_pane_ends_only_that_row() {
        let (mut s, t) = (State::default(), Instant::now());
        let rows = |p: &Value| with_login(players(p), |pl| (pl == "p1").then(|| "a".to_string()));
        let both = presence(json!([pane("p0", live("One", "p1", "7"), true), pane("p1", film("Two", "p1", "8"), true)]));
        s.set("tv", "TV", rows(&both), app_row, t);
        assert_eq!(names(&s), ["tv Play One", "tv Play Two"]);
        let one = presence(json!([pane("p1", film("Two", "p1", "8"), true)]));
        s.set("tv", "TV", rows(&one), app_row, t);
        assert_eq!(names(&s), ["tv Play Two"], "the pane that left is gone, the other stayed");
        let gone = &s.ended["a"];
        assert_eq!(gone.len(), 1, "only the removed pane ended");
        assert!(gone[0].live && gone[0].told && !gone[0].read, "the live pane ended and told the server");
        // A different pane with the same id on the same login updates its row; a different login ends and adds.
        let moved = presence(json!([pane("p1", live("Three", "p2", "1"), true)]));
        s.set("tv", "TV", with_login(players(&moved), |pl| (pl == "p2").then(|| "b".to_string())), app_row, t);
        assert!(names(&s).is_empty(), "nothing left on login a");
        assert_eq!(s.rows["b"].len(), 1);
        assert_eq!(s.rows["b"][0].open.title, "Three");
        assert_eq!(s.ended["a"].len(), 2, "the old login-A row ended too");
    }

    #[test]
    fn a_pane_that_leaves_is_ended_with_its_own_hold_and_the_others_keep_theirs() {
        let t = Instant::now();
        let mut playing = HashMap::new();
        let row = |id: &str, k: &str, live: bool| (id.to_string(), "a".to_string(), k.to_string(), live);
        assert!(track_keys(&mut playing, &[row("p0", "live|a|1", true), row("p1", "live|a|2", true)], t).is_empty());
        let later = t + Duration::from_secs(5);
        let gone = track_keys(&mut playing, &[row("p1", "live|a|2", true), row("p2", "movie|a|3", false)], later);
        assert_eq!(gone, vec![("a".to_string(), "live|a|1".to_string(), Duration::from_secs(5), true, true)]);
        assert_eq!(playing.len(), 2, "the pane that stayed and the one added");
        assert_eq!(playing["p1"], ("a".to_string(), "live|a|2".to_string(), t, true), "its hold started when it was first heard");
        assert_eq!(playing["p2"], ("a".to_string(), "movie|a|3".to_string(), later, false));
        let gone = track_keys(&mut playing, &[], later + Duration::from_secs(1));
        assert_eq!(gone.len(), 2, "closing everything ends each pane once");
        assert!(gone.contains(&("a".to_string(), "live|a|2".to_string(), Duration::from_secs(6), true, true)));
        assert!(gone.contains(&("a".to_string(), "movie|a|3".to_string(), Duration::from_secs(1), false, true)));
        assert!(playing.is_empty());
    }

    #[test]
    fn two_panes_with_one_key_are_ended_one_row_at_a_time() {
        let t = Instant::now();
        let rows = |p: &Value| -> Vec<LocalRow> {
            present_keys(p).into_iter().filter_map(|(id, playlist, key, live)| (playlist == "p1").then(|| (id, "a".to_string(), key, live))).collect()
        };
        let both = presence(json!([pane("p0", live("Same", "p1", "7"), true), pane("p1", live("Same", "p1", "7"), true)]));
        let mut playing = HashMap::new();
        assert_eq!(rows(&both).len(), 2, "two panes with one key are two rows");
        assert!(track_keys(&mut playing, &rows(&both), t).is_empty());
        let later = t + Duration::from_secs(5);
        let one = presence(json!([pane("p1", live("Same", "p1", "7"), true)]));
        assert_eq!(
            track_keys(&mut playing, &rows(&one), later),
            vec![("a".to_string(), "live|p1|7".to_string(), Duration::from_secs(5), true, false)],
            "the closed pane ends, but the gate still holds the key for the open one"
        );
        assert_eq!(playing.len(), 1, "the open pane keeps its hold");
        assert_eq!(playing["mv:p1"], ("a".to_string(), "live|p1|7".to_string(), t, true));
        assert_eq!(
            track_keys(&mut playing, &[], later + Duration::from_secs(1)),
            vec![("a".to_string(), "live|p1|7".to_string(), Duration::from_secs(6), true, true)],
            "the last pane on the key tells the gate"
        );
    }

    #[test]
    fn a_row_that_changes_key_ends_its_old_stream_first() {
        let t = Instant::now();
        let mut playing = HashMap::new();
        let row = |k: &str| vec![("mv:p0".to_string(), "a".to_string(), k.to_string(), true)];
        assert!(track_keys(&mut playing, &row("live|a|1"), t).is_empty());
        let later = t + Duration::from_secs(7);
        assert_eq!(
            track_keys(&mut playing, &row("live|a|2"), later),
            vec![("a".to_string(), "live|a|1".to_string(), Duration::from_secs(7), true, true)]
        );
        assert_eq!(playing["mv:p0"], ("a".to_string(), "live|a|2".to_string(), later, true), "the new key starts its own hold");
    }

    #[test]
    fn free_and_own_rows_have_no_login_so_used_and_presence_leave_them_out() {
        let open = |id: &str, playlist: &str| Open { id: id.into(), kind: Use::Play, playlist: playlist.into(), key: String::new(), generation: 0, title: String::new(),
            detail: String::new(), paused: None, live: false, who: Value::Null, art: Value::Null };
        let rows = vec![open("mv:p0", "p1"), open("mv:p1", "free"), open("mv:p2", "own"), open("mv:p3", "own:film")];
        let kept = with_login(rows, |pl| (pl == "p1").then(|| "login-a".to_string()));
        assert_eq!(kept.len(), 1);
        assert_eq!((kept[0].0.as_str(), kept[0].1.id.as_str()), ("login-a", "mv:p0"));
        // What a free/own pane's presence says also keeps no playlist login.
        let free_film = json!({ "id": "p1", "mediaKey": "add|free|1", "title": "Free film", "playing": true });
        let free = presence(json!([pane("p0", live("Free", "free", "nasa"), true), free_film]));
        let mapped = with_login(players(&free), |pl| (pl == "p1").then(|| "login-a".to_string()));
        assert!(mapped.is_empty(), "free rows never become counting rows");
    }

    #[test]
    fn used_keeps_a_row_per_pane_ignores_free_and_own_and_ends_only_the_removed_pane() {
        let device = format!("mv-test-{}", std::process::id());
        let login = format!("mv-login-{}", std::process::id());
        let login_of = |pl: &str| (pl == "p1" || pl == "p2").then(|| login.clone());
        let row = |id: &str, playlist: &str| json!({ "id": id, "kind": "play", "playlist": playlist, "title": id, "live": id == "mv:p0" });
        let body = |open: Value| json!({ "device": device, "name": "Test TV", "open": open }).to_string();
        let ids = |s: &State| s.rows.get(&login).into_iter().flatten().map(|r| r.open.id.clone()).collect::<Vec<_>>();
        let (code, _) = used_with(true, "server", &login_of, Some(body(json!([row("mv:p0", "p1"), row("mv:p1", "p2"), row("mv:p2", "free"), row("mv:p3", "own:film")])).as_bytes()));
        assert_eq!(code, 200);
        let rows: Vec<(String, bool)> = {
            let state = LOGINS.state.lock().unwrap();
            state.rows[&login].iter().map(|r| (r.open.id.clone(), r.open.live)).collect()
        };
        assert_eq!(rows, [("mv:p0".to_string(), true), ("mv:p1".to_string(), false)], "two paid panes; free and own take no row");
        // Removing a pane takes its row with it, and only that row.
        let (code, _) = used_with(true, "server", &login_of, Some(body(json!([row("mv:p1", "p2")])).as_bytes()));
        assert_eq!(code, 200);
        {
            let state = LOGINS.state.lock().unwrap();
            assert_eq!(ids(&state), ["mv:p1"]);
            assert_eq!(state.ended.get(&login).map_or(0, Vec::len), 1, "the removed pane was ended");
        }
        // Removing the last one clears the device; malformed bodies are refused before any lookup.
        let (code, _) = used_with(true, "server", &login_of, Some(body(json!([])).as_bytes()));
        assert_eq!(code, 200);
        let malformed: [&[u8]; 4] = [b"not json", b"{}", br#"{"device":""}"#, br#"{"device":"d","open":"no"}"#];
        let no_lookup = |_: &str| -> Option<String> { panic!("no lookup for a bad body") };
        for bad in malformed {
            assert_eq!(used_with(true, "server", no_lookup, Some(bad)).0, 400, "{:?}", String::from_utf8_lossy(bad));
        }
        assert_eq!(used_with(false, "server", no_lookup, Some(body(json!([])).as_bytes())).0, 404);
        let mut state = LOGINS.state.lock().unwrap();
        assert!(ids(&state).is_empty());
        state.ended.remove(&login);
    }

    #[test]
    fn far_devices_show_each_active_pane_once() {
        let (mut s, t) = (State::default(), Instant::now());
        for (id, title, paused) in [("mv:p0", "One", false), ("mv:p1", "Two", true), ("player", "Old", false)] {
            let mut o = open(id, Use::Play, title).1;
            o.paused = paused.then_some(0);
            let rows = s.rows.entry("a".into()).or_default();
            rows.push(Row { device: "tv".into(), name: "TV".into(), open: o, since: t, heard: t, paused: paused.then_some(t), released: false, far: true });
        }
        let far = far_values(&s, t);
        assert_eq!(far.len(), 1, "one entry per device");
        assert_eq!(far[0].0, "tv");
        assert_eq!(far[0].1["panes"].as_array().unwrap().len(), 3);
        assert_eq!(far[0].1["panes"][0]["id"], "p0", "the pane id loses its row prefix");
        assert_eq!((far[0].1["title"].as_str(), far[0].1["playing"].as_bool()), (Some("One"), Some(true)));
        assert_eq!(far[0].1["panes"][1]["playing"], false);
    }

    #[test]
    fn a_gate_held_live_play_keeps_its_playing_key_for_the_login_table() {
        let h = crate::api::gate::Held { id: 7, login: "a".into(), kind: Use::Play, key: Some("live|p1|7".into()), live: true, by: Player::Near(None), since: Instant::now(), said: false };
        let o = held_open(&h, Use::Play, "p1".into());
        assert_eq!(o.key, "live|p1|7");
        assert!(o.live);
        let no_key = crate::api::gate::Held { id: 8, login: "a".into(), kind: Use::Idle, key: None, live: false, by: Player::Near(None), since: Instant::now(), said: false };
        assert!(held_open(&no_key, Use::Idle, "p1".into()).key.is_empty());
    }
    #[test]
    fn a_released_stream_is_reconciled_with_rows_the_provider_and_the_ending() {
        let (mut s, t) = (State::default(), Instant::now());
        s.set("tv", "TV", vec![open(PLAYER, Use::Play, "X")], |_| true, t);
        assert_eq!(s.slots("a", t, Some(1)), (1, false), "the row is the one upstream");
        s.set("tv", "TV", vec![], |_| true, t);
        assert_eq!(s.slots("a", t, Some(1)), (1, true), "closed, still counted by the provider");
        assert_eq!(s.slots("a", t, Some(0)), (0, false), "a fresh zero means it has let go");
        assert_eq!(s.slots("a", t, None), (1, true), "an unknown count keeps the closed stream reserved");
        s.set("tv", "TV", vec![open(PLAYER, Use::Play, "Y")], |_| true, t);
        assert_eq!(s.slots("a", t, Some(1)), (2, true), "a new film and the old one are two upstreams");
        let row = json!({ "streams": 1, "asked": 5, "justEnded": 1, "lately": 1, "ours": [] });
        let r = reading_of(&row, "me");
        assert_eq!((r.counted, r.ended, r.watching), (Some(1), 1, 0), "rows alone would say free");
        let old = json!({ "streams": 1, "asked": FRESH_COUNT + 1, "justEnded": 0, "lately": 2, "ours": [] });
        let r = reading_of(&old, "me");
        assert_eq!((r.counted, r.ended), (None, 2), "a stale count still leaves what ended reserved");
        let free = json!({ "streams": 0, "asked": 2, "justEnded": 3, "lately": 3, "ours": [] });
        assert_eq!(reading_of(&free, "me").ended, 0, "the provider said zero: nothing is being released");
        let overlap = json!({ "streams": null, "asked": 5, "justEnded": 0, "lately": 0,
            "reserved": [{ "device": "tv", "key": "live|p|1" }],
            "ours": [{ "device": "tv", "kind": "play", "blocks": true, "heard": 2, "key": "live|p|1", "seconds": 100, "paused": false }] });
        let r = reading_of(&overlap, "me");
        assert_eq!((r.watching, r.reserved), (1, 0), "one upstream with both a row and a reservation counts once");
    }

    #[test]
    fn reservations_are_serialised_expire_when_abandoned_and_bind_to_the_opening() {
        let (mut s, t) = (State::default(), Instant::now());
        let login_of = |pl: &str| (pl == "p").then(|| "a".to_string());
        let limit = |_: &str| (1usize, None);
        let pane = |id: &str, key: &str| Reserving { id: id.into(), key: key.into(), playlist: "p".into(), title: "A title".into(), detail: String::new(), live: false };
        let tv = s.reserve_panes(t, "tv", "s1", &[pane("p0", "movie|p|1")], login_of, limit);
        let phone = s.reserve_panes(t, "phone", "s1", &[pane("p0", "movie|p|2")], login_of, limit);
        assert_eq!(tv, ["p0"]);
        assert!(phone.is_empty(), "one device gets the last stream");
        // Abandoned: unopened after the hold, the other device may take it.
        let later = t + RESERVE_HOLD;
        let phone = s.reserve_panes(later, "phone", "s1", &[pane("p0", "movie|p|2")], login_of, limit);
        assert_eq!(phone, ["p0"], "an abandoned reservation expires");
        // Bound to the actual opening it stays held even after the claim's hold, until its row or window ends.
        s.release_reservations("phone", "s1");
        let tv = s.reserve_panes(later, "tv", "s2", &[pane("p1", "movie|p|3")], login_of, limit);
        assert_eq!(tv, ["p1"], "released slots come back and the bound claim takes one");
        s.bind_reservation("a", "tv", "movie|p|3", later);
        let phone = s.reserve_panes(later + RESERVE_HOLD, "phone", "s1", &[pane("p0", "movie|p|4")], login_of, limit);
        assert!(phone.is_empty(), "an opened reservation holds the stream past the unopened hold");
        let late = later + RESERVE_HOLD + RESERVE_OPENED;
        let phone = s.reserve_panes(late, "phone", "s1", &[pane("p0", "movie|p|4")], login_of, limit);
        assert_eq!(phone, ["p0"], "without a row it is given up after the bound window");
    }
    /// A core over `dir` with nothing in it; its link can be made an app that does not share.
    fn bare_core(dir: &std::path::Path) -> std::sync::Arc<Core> {
        let link = crate::link::Link::load(dir.join("state.json"), "", 0, "full", vec![]);
        let provider = crate::provider::Provider::new(dir.join("provider"), link.clone(), false);
        let matcher = crate::matcher::Matcher::new(dir.join("core.db"), link.clone(), provider.clone(), false).unwrap();
        let shared = crate::shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), dir.join("shared"));
        let guides = crate::guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), dir.join("guides"));
        let services = std::sync::Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
        let lan = crate::lanpeer::LanPeer::new(link.clone(), matcher.clone(), None);
        let images = std::sync::Arc::new(crate::images::Images::new(dir.join("images"), 0));
        let meta = std::sync::Arc::new(crate::meta::Meta::new(dir.join("meta")));
        let anime = crate::anime::Anime::nobody(&dir.join("anime"));
        let search = crate::search::Search::new(crate::Config::default(), services.clone());
        std::sync::Arc::new(Core {
            account_panel: String::new(), listen: "127.0.0.1:0".into(), tickets: Default::default(), hosts: Vec::new(),
            shared, guides, status_now: std::sync::atomic::AtomicBool::new(false), search, link, provider, matcher,
            services, lan, tv: Default::default(), images, meta, anime, library: None, media: None, api: crate::api::Api::new(dir.join("api")),
        })
    }

    /// A signed-in core over `dir`, with one M3U playlist on login `uid`, so rows have a device id and `table` sees it.
    fn signed_core(dir: &std::path::Path, uid: &str, url: &str) -> Arc<Core> {
        std::fs::create_dir_all(dir).unwrap();
        let saved = json!({
            "access_secret": "test-secret", "server": "https://account.example.invalid", "token": "jt1.test.token",
            "device_id": "device-1", "email": "tv@example.invalid", "account_key": jasktv_engine::crypto::key_to_text(&[7u8; 32]),
            "record_rev": 0, "tag": "tagtag12"
        });
        std::fs::write(dir.join("state.json"), saved.to_string()).unwrap();
        let mut pls = serde_json::Map::new();
        pls.insert(uid.to_string(), json!({ "kind": "M3U", "url": url, "username": "u", "name": "P", "enabled": true }));
        let pl = json!({ "profiles": true, "reminders": true, "pl": pls });
        std::fs::write(dir.join("synced.json"), pl.to_string()).unwrap();
        let link = crate::link::Link::load(dir.join("state.json"), "https://account.example.invalid", 0, "full", vec![]);
        let provider = crate::provider::Provider::new(dir.join("provider"), link.clone(), false);
        let matcher = crate::matcher::Matcher::new(dir.join("core.db"), link.clone(), provider.clone(), false).unwrap();
        let shared = crate::shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), dir.join("shared"));
        let guides = crate::guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), dir.join("guides"));
        let services = std::sync::Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
        let lan = crate::lanpeer::LanPeer::new(link.clone(), matcher.clone(), None);
        let images = std::sync::Arc::new(crate::images::Images::new(dir.join("images"), 0));
        let meta = std::sync::Arc::new(crate::meta::Meta::new(dir.join("meta")));
        let anime = crate::anime::Anime::nobody(&dir.join("anime"));
        let search = crate::search::Search::new(crate::Config::default(), services.clone());
        Arc::new(Core {
            account_panel: String::new(), listen: "127.0.0.1:0".into(), tickets: Default::default(), hosts: Vec::new(),
            shared, guides, status_now: std::sync::atomic::AtomicBool::new(false), search, link, provider, matcher,
            services, lan, tv: Default::default(), images, meta, anime, library: None, media: None, api: crate::api::Api::new(dir.join("api")),
        })
    }

    static PLAYLIST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn an_app_with_no_home_server_is_its_own_authority_for_reservations() {
        let dir = std::env::temp_dir().join(format!("jasktv-reserve-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let core = bare_core(&dir);
        core.link.set_in_app("test".into());
        assert!(!core.link.serves(), "a phone or PC with sharing off");
        core.link.put_record("pl", "lp", json!({ "kind": "XTREAM", "url": "http://p.invalid", "username": "u", "name": "P", "enabled": true })).unwrap();
        let session = format!("s-local-{}", std::process::id());
        let pane = Reserving { id: "p0".into(), key: "movie|lp|1".into(), playlist: "lp".into(), title: "A title".into(), detail: String::new(), live: false };
        assert_eq!(reserve(&core, &session, &[pane]), Some(vec!["p0".to_string()]), "no server configured: this core reserves locally");
        release_reserved(&core, &session);
        let left = LOGINS.state.lock().unwrap().reserved.values().flatten().any(|r| r.session == session);
        assert!(!left, "released locally too");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reserve_leaves_out_the_sessions_old_panes_and_never_refuses_an_open_one() {
        let (mut s, t) = (State::default(), Instant::now());
        let login_of = |pl: &str| (pl == "p").then(|| "a".to_string());
        let row = |id: &str, key: &str| {
            let mut o = open(id, Use::Play, "X").1;
            o.key = key.into();
            ("a".to_string(), o)
        };
        let pane = |id: &str, key: &str| Reserving { id: id.into(), key: key.into(), playlist: "p".into(), title: "A title".into(), detail: String::new(), live: false };
        s.set("tv", "TV", vec![row("mv:p0", "movie|p|1"), row("mv:p1", "movie|p|2")], |_| true, t);
        let allow = s.reserve_panes(t, "tv", "s1", &[pane("p0", "movie|p|1"), pane("p2", "movie|p|3")], login_of, |_| (2usize, None));
        assert_eq!(allow, ["p0", "p2"], "old pane B being replaced is left out of the count");
        let (mut s, t) = (State::default(), Instant::now());
        s.set("tv", "TV", vec![row("mv:pz", "movie|p|9")], |_| true, t);
        s.set("tv", "TV", vec![row("mv:p0", "movie|p|1")], |_| true, t);
        let allow = s.reserve_panes(t, "tv", "s1", &[pane("p0", "movie|p|1")], login_of, |_| (1usize, None));
        assert_eq!(allow, ["p0"], "a pane already playing is never refused for the stream it closed before");
    }

    #[test]
    fn a_servers_own_player_is_a_holder_too() {
        let row = json!({ "device": "me", "kind": "play", "blocks": true, "heard": 0, "seconds": 0, "paused": false, "key": "live|p|1" });
        let login = json!({ "streams": 1, "asked": 5, "allowed": 1, "ours": [row] });
        let watching = fresh_any(&login);
        assert_eq!(watching.len(), 1, "the server's own player row is counted");
        assert_eq!(in_the_way_watching(&login, watching).and_then(|h| h["device"].as_str().map(str::to_string)).as_deref(), Some("me"));
        assert!(in_the_way(&login, "me").is_none(), "other-device watchers still leave this device's own row out");
    }

    #[test]
    fn a_reported_direct_player_keeps_holding_the_login() {
        let _one = PLAYLIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tag = std::process::id();
        let dir = std::env::temp_dir().join(format!("jasktv-keep-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let core = bare_core(&dir);
        core.link.put_record("pl", "lk", json!({ "kind": "M3U", "url": format!("http://p-keep-{tag}.invalid"), "username": "u", "name": "P", "enabled": true })).unwrap();
        let login = core.api.login_of_playlist(&core, "lk").unwrap();
        let key = "movie|lk|1";
        assert!(GATE.play(&login, key, Player::Near(None), 1, false));
        GATE.age_play(&login, key, Duration::from_secs(121));
        assert!(GATE.play_age(&login, key).is_some_and(|age| age >= Duration::from_secs(120)));
        let before = crate::skips::last_play_ms();
        std::thread::sleep(Duration::from_millis(5));
        let mut playing = HashMap::new();
        follow_players(&core, &mut playing, &[("p0".to_string(), login.clone(), key.to_string(), false)], Instant::now());
        assert!(GATE.play_age(&login, key).is_some_and(|age| age < Duration::from_secs(5)), "the loop's turn refreshed the direct row");
        assert!(crate::skips::last_play_ms() > before, "the loop's turn kept playback current");
        assert!(crate::skips::playback_wanted(), "the reported player keeps playback wanted");
        GATE.heard(&login, key, true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_remote_viewers_use_both_slots_until_each_lets_go() {
        let login = format!("away-slots-{}", std::process::id());
        let key = "movie|p|1";
        let now = Instant::now();
        {
            let mut st = LOGINS.state.lock().unwrap();
            let row = |title: &str| {
                let mut o = open(PLAYER, Use::Play, title).1;
                o.key = key.into();
                (login.clone(), o)
            };
            st.set("tv", "TV", vec![row("A")], |_| true, now);
            st.set("phone", "Phone", vec![row("B")], |_| true, now);
        }
        give_way();
        assert!(GATE.play_checked(&login, "movie|p|9", Player::Near(None), 2, false).is_none(), "two remote viewers fill a two-stream login");
        GATE.took_over(&login, "tv", key);
        assert!(GATE.play_checked(&login, "movie|p|9", Player::Near(None), 2, false).is_some(), "stopping one leaves its slot free");
        assert!(GATE.play_checked(&login, "movie|p|10", Player::Near(Some("127.0.0.2".parse().unwrap())), 2, false).is_none(), "the other remote viewer still holds its slot");
        GATE.heard(&login, "movie|p|9", true);
        GATE.took_over(&login, "phone", key);
        let mut st = LOGINS.state.lock().unwrap();
        st.rows.remove(&login);
        st.ended.remove(&login);
    }

    #[test]
    fn a_web_player_row_is_not_stoppable_and_keeps_holding_the_login() {
        let _one = PLAYLIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tag = std::process::id();
        let dir = std::env::temp_dir().join(format!("jasktv-web-stop-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        let core = signed_core(&dir, "plweb", &format!("http://p-web-{tag}.invalid"));
        let key = "movie|plweb|1";
        let login = core.api.login_of_key(&core, key).unwrap();
        assert!(GATE.play(&login, key, Player::Near(None), 1, false));
        crate::skips::note_playback();
        let table = table(&core);
        let login_json = table["logins"].as_array().unwrap().iter().find(|l| l["playlists"].as_array().is_some_and(|p| p.iter().any(|u| u == "plweb"))).expect("login row");
        let row = login_json["ours"].as_array().unwrap().iter().find(|r| r["key"].as_str() == Some(key)).expect("own row");
        assert_eq!(row["canStop"], false, "a provider URL in a browser can't be closed from the server");
        let body = json!({ "k": key, "device": "device-1" }).to_string();
        let (code, v) = stop(&core, Some(body.as_bytes()));
        assert_eq!(code, 200);
        assert_eq!(v["ok"], false, "the server says it can't end what it doesn't run");
        assert!(v["error"].as_str().is_some_and(|e| e.contains("web player")), "{v}");
        assert!(GATE.play_age(&login, key).is_some(), "the play row still holds the login");
        let other = Player::Near(Some("127.0.0.2".parse().unwrap()));
        assert!(GATE.play_checked(&login, "movie|plweb|2", other, 1, false).is_none(), "a second player is still refused");
        GATE.heard(&login, key, true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stopping_the_servers_own_stream_leaves_another_devices_stream_alone() {
        let _one = PLAYLIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tag = std::process::id();
        let dir = std::env::temp_dir().join(format!("jasktv-own-stream-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        let core = signed_core(&dir, "plstream", &format!("http://p-stream-{tag}.invalid"));
        let (key1, key2) = ("movie|plstream|1", "movie|plstream|2");
        let login = core.api.login_of_key(&core, key1).unwrap();
        let one = GATE.stream(Some(login.as_str()), key1, Player::Near(None), 2, false).unwrap();
        let mut cmd = std::process::Command::new("sleep");
        cmd.arg("30");
        let _started = one.stop.spawn(&mut cmd).unwrap();
        let two = GATE.stream(Some(login.as_str()), key2, Player::Near(Some("127.0.0.2".parse().unwrap())), 2, false).unwrap();
        let mut cmd2 = std::process::Command::new("sleep");
        cmd2.arg("30");
        let _started2 = two.stop.spawn(&mut cmd2).unwrap();
        let body = json!({ "k": key1, "device": "device-1" }).to_string();
        let (code, v) = stop(&core, Some(body.as_bytes()));
        assert_eq!((code, v["ok"].as_bool()), (200, Some(true)));
        assert!(one.stop.stopped(), "the matching ffmpeg ended");
        assert!(!two.stop.stopped(), "the other device's stream on the login stayed");
        assert!(GATE.held().iter().any(|h| h.key.as_deref() == Some(key2)), "the other stream is still held");
        drop(two);
        drop(one);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_browser_row_is_not_stoppable_when_another_device_streams_the_same_key() {
        let _one = PLAYLIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tag = std::process::id();
        let dir = std::env::temp_dir().join(format!("jasktv-same-key-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        let core = signed_core(&dir, "plsame", &format!("http://p-same-{tag}.invalid"));
        let key = "movie|plsame|1";
        let login = core.api.login_of_key(&core, key).unwrap();
        let other = Player::Away("device-b".into());
        let one = GATE.stream(Some(login.as_str()), key, other.clone(), 2, false).unwrap();
        let mut cmd = std::process::Command::new("sleep");
        cmd.arg("30");
        let _started = one.stop.spawn(&mut cmd).unwrap();
        assert!(GATE.play_checked(&login, key, Player::Near(None), 2, false).is_some());
        crate::skips::note_playback();
        let table = table(&core);
        let login_json = table["logins"].as_array().unwrap().iter().find(|l| l["playlists"].as_array().is_some_and(|p| p.iter().any(|u| u == "plsame"))).expect("login row");
        let rows: Vec<&Value> = login_json["ours"].as_array().unwrap().iter().filter(|r| r["key"].as_str() == Some(key)).collect();
        let browser = rows.iter().find(|r| r["device"] == "device-1").expect("server browser row");
        let stream = rows.iter().find(|r| r["device"] == "device-b").expect("other device's stream row");
        assert_eq!(browser["canStop"], false, "the browser row has no stream of its own to end");
        assert_eq!(stream["canStop"], true, "the running ffmpeg row can be stopped");
        let body = json!({ "k": key, "device": "device-1" }).to_string();
        let (code, v) = stop(&core, Some(body.as_bytes()));
        assert_eq!(code, 200);
        assert_eq!(v["ok"], false, "stopping the browser row is refused");
        assert!(v["error"].as_str().is_some_and(|e| e.contains("web player")), "{v}");
        assert!(!one.stop.stopped(), "the other device's ffmpeg on the same key was not stopped");
        assert!(GATE.play_age(&login, key).is_some(), "the browser row still holds the login");
        let body = json!({ "k": key, "device": "device-b" }).to_string();
        let (code, v) = stop(&core, Some(body.as_bytes()));
        assert_eq!((code, v["ok"].as_bool()), (200, Some(true)));
        assert!(one.stop.stopped(), "the named device's ffmpeg ended");
        assert!(GATE.play_age(&login, key).is_some(), "the server's browser row on the same key stayed");
        GATE.heard(&login, key, true);
        drop(one);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stop_for_another_key_does_not_take_over_the_play_now_on_that_device() {
        let _one = PLAYLIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tag = std::process::id();
        let dir = std::env::temp_dir().join(format!("jasktv-stop-key-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        let core = signed_core(&dir, "plkey", &format!("http://p-key-{tag}.invalid"));
        let key_a = "live|plkey|1";
        let key_b = "live|plkey|2";
        let login = core.api.login_of_key(&core, key_a).unwrap();
        let device = "other-tv";
        let now = Instant::now();
        {
            let mut state = LOGINS.state.lock().unwrap();
            let mut o = open(PLAYER, Use::Play, "A").1;
            (o.key, o.generation) = (key_a.into(), 7);
            state.set(device, "Other TV", vec![(login.clone(), o)], |_| true, now);
        }
        let body = json!({ "k": key_b, "device": device }).to_string();
        let (code, v) = stop(&core, Some(body.as_bytes()));
        assert_eq!((code, v["ok"].as_bool()), (200, Some(true)), "the other play was already gone: {v}");
        {
            let state = LOGINS.state.lock().unwrap();
            let row = state.play_on(&login, device, key_a).unwrap();
            assert!(!row.released, "the row for the other channel was left alone");
        }
        LOGINS.state.lock().unwrap().rows.remove(&login);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_presence_generation_reaches_its_login_row() {
        let p = json!({ "device": "tv", "name": "Living room TV", "generation": 42, "title": "A", "playing": true,
            "item": { "kind": "live", "playlist": "p1", "id": "7", "title": "A" } });
        let rows = players(&p);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].generation, 42);
        let older = json!({ "device": "tv", "name": "Living room TV", "title": "A", "playing": true,
            "item": { "kind": "live", "playlist": "p1", "id": "7", "title": "A" } });
        assert_eq!(players(&older)[0].generation, 0, "an older app has no generation");
    }
}
