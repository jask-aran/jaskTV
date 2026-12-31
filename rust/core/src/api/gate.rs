//! Who may hold a connection to a playlist's provider. Most accounts allow one stream at a time, so everything in
//! core that opens one asks here first:
//!
//!  - A player sent to the provider ([Gate::play], [Gate::play_checked]) is admitted only while the login has a stream
//!    free, or the same player replaces its own: background work on the login is killed and the same player's earlier
//!    stream ended, but another player's stream or a remote viewer is never cut off without a takeover.
//!  - A core stream ([Gate::stream]) uses the same hard admission: direct players, remote viewers and streams count
//!    together, and an occupied login is refused.
//!  - Background work ([Gate::background]) gets it only while nothing plays here and the account reports no stream
//!    open, one at a time per login, and loses it the moment something plays. Reading a file's details for a page
//!    someone is looking at ([Kind::Look]) goes before idle fingerprinting ([Kind::Idle]).
//!
//! A login is its `provider::source_key`: two playlists with the same address and user name are one account. Another
//! device's streams are known from the home server's table ([Gate::away], logins.rs), and, for anyone else's, from the
//! account's own count of open streams, but only as it was when asked.

use crate::logins::Use;
use std::collections::HashMap;
use std::net::IpAddr;
use std::process::{ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// ffmpegs feeding players at once, over every login.
const STREAMS: usize = 6;
/// How long "the account has no stream open" is believed. Asking takes a request, and a page asks for a dozen files.
const FREE_FOR: Duration = Duration::from_secs(10);
/// How long the account may still count our own last connection after it closed. Seen on 2026-12-26: counted 61 s
/// after a channel closed, and no more at 71 s.
const LAG: Duration = Duration::from_secs(75);
/// How long a player sent to the provider may take to show in the account's count of open streams.
const HANDED: Duration = Duration::from_secs(5);
/// How long a player waits for a short request of ours to the same login to end: it can't be cut off.
const CLOSING: Duration = Duration::from_secs(1);
/// How long a player last heard from may still be on its login (as `skips::playback_wanted`).
const HEARD: Duration = Duration::from_secs(120);
/// How long another device's word that it is watching holds. It is heard every 5 s (nearby) or 15 s (elsewhere).
const AWAY: Duration = Duration::from_secs(25);

pub(crate) static GATE: LazyLock<Gate> = LazyLock::new(|| Gate::new(crate::skips::playback_wanted, crate::skips::idle_rests));

/// Whether background work may open a connection now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Leave {
    Yes,
    /// The account counts a stream; it may be our own last one.
    Counted,
    /// Someone of ours uses it, or it can't be known.
    No,
}

/// Background work, least important first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Kind {
    Idle,
    Look,
    /// Saving a film to the library: a person asked for it, but whoever plays goes first.
    Save,
}

impl Kind {
    /// Whether this ends at once for `other`. Reading a file's details waits for a save to pause by itself: closing and
    /// opening a stream for every page would cost the save minutes each time.
    fn yields(self, other: Kind) -> bool {
        self == Kind::Idle && other != Kind::Idle
    }
}

/// Stops a piece of work from another thread: the program it runs is killed, which closes its connection.
#[derive(Default)]
pub(crate) struct Stop {
    stopped: AtomicBool,
    /// Whether it ran a program: ending that closes its connection there and then.
    ran: AtomicBool,
    child: Mutex<Option<program::Program>>,
}

impl Stop {
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    fn ran(&self) -> bool {
        self.ran.load(Ordering::SeqCst)
    }

    /// Never waits (the UI thread may call it); the work's own thread collects the program.
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(c) = self.child.lock().unwrap().as_mut() {
            c.kill();
        }
    }

    /// Kills the program and waits until it is gone, its connection with it. It can't start another.
    pub fn end(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(mut c) = self.child.lock().unwrap().take() {
            c.end();
        }
    }

    /// Ends the program that is running, if one still is, but not the work: it may start another.
    pub fn end_program(&self) {
        if let Some(mut c) = self.child.lock().unwrap().take() {
            c.end();
        }
    }

    /// Starts `cmd`; its output, when that is piped, is the caller's. None: stopped already, or it didn't start.
    pub fn spawn(&self, cmd: &mut Command) -> Option<Option<ChildStdout>> {
        let mut held = self.child.lock().unwrap();
        if self.stopped() {
            return None;
        }
        let mut child = program::Program::start(cmd)?;
        let out = child.output();
        *held = Some(child);
        self.ran.store(true, Ordering::SeqCst);
        Some(out)
    }

    /// Waits for the program (killed after `limit`). Whether it finished by itself and well.
    pub fn wait(&self, limit: Duration) -> bool {
        let started = Instant::now();
        loop {
            {
                let mut held = self.child.lock().unwrap();
                let Some(c) = held.as_mut() else { return false };
                let late = started.elapsed() > limit;
                match c.finished() {
                    Ok(Some(good)) => {
                        *held = None;
                        return good && !self.stopped();
                    }
                    Ok(None) if !late => {}
                    _ => {
                        c.end();
                        *held = None;
                        return false;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// Runs `cmd` to its end and returns what it printed. None: it failed, was stopped, or took longer than `limit`.
    pub fn output(&self, cmd: &mut Command, limit: Duration) -> Option<Vec<u8>> {
        self.run(cmd, limit).and_then(|(bytes, good)| good.then_some(bytes))
    }

    /// As [`Self::output`], but what a program printed before it failed counts too.
    pub fn printed(&self, cmd: &mut Command, limit: Duration) -> Option<Vec<u8>> {
        let started = Instant::now();
        let (bytes, good) = self.run(cmd, limit)?;
        (good || (!self.stopped() && started.elapsed() < limit)).then_some(bytes)
    }

    fn run(&self, cmd: &mut Command, limit: Duration) -> Option<(Vec<u8>, bool)> {
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut out = self.spawn(cmd)??;
        std::thread::scope(|scope| {
            let read = scope.spawn(move || {
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(&mut out, &mut bytes).ok().map(|_| bytes)
            });
            let good = self.wait(limit);
            read.join().ok().flatten().map(|bytes| (bytes, good))
        })
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        self.end();
    }
}

/// Who is playing: a player on this network, by its source address, or an account device through Away From Home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Player {
    Near(Option<IpAddr>),
    Away(String),
}

struct Holder {
    id: u64,
    kind: Kind,
    stop: Arc<Stop>,
    /// It has the account's leave: it may have a connection open.
    open: bool,
    since: Instant,
}

/// Something open on a login, for the table of who uses it (logins.rs).
pub(crate) struct Held {
    pub id: u64,
    pub login: String,
    pub kind: Use,
    /// The media key it plays, when known: a player's pane and a core stream have one, background work has none.
    pub key: Option<String>,
    /// A live channel, as far as is known.
    pub live: bool,
    /// The player or account device that owns this row.
    pub by: Player,
    pub since: Instant,
    /// A player that has said where it is since it was sent there.
    pub said: bool,
}

/// One pane a player was sent to. Core doesn't see that stream; `playback_wanted` says whether it may still run.
struct Play {
    id: u64,
    /// A TV owns its row until its reader goes away, even if a local position arrives late.
    tv: bool,
    key: String,
    /// The player or account device that owns this row.
    by: Player,
    at: Instant,
    /// When it last said where it is.
    heard: Instant,
}

#[derive(Default)]
struct Login {
    holder: Option<Holder>,
    /// One per key, so several panes on one login are all held; a repeat replaces its own.
    play: Vec<Play>,
    /// When the account was last found to have no stream open.
    free: Option<Instant>,
    /// When our last background connection closed.
    released: Option<Instant>,
}

struct Running {
    id: u64,
    /// A room owns its reader until it closes. No player's replacement can take its place.
    room: bool,
    login: Option<String>,
    key: String,
    /// The player or account device that owns this stream.
    by: Player,
    stop: Arc<Stop>,
    since: Instant,
}

impl Running {
    fn live(&self) -> bool { self.key.starts_with("live|") }
}

#[derive(Default)]
struct State {
    logins: HashMap<String, Login>,
    streams: Vec<Running>,
    /// Logins someone watches on from another device of the account: device, and when that was last heard.
    away: HashMap<String, HashMap<String, Instant>>,
    /// Connections of core's own that closed since [`Gate::closed_since`] was last asked.
    closed: Vec<Closed>,
}

/// A connection of core's own that closed, which the provider goes on counting.
#[derive(Clone, Debug)]
pub(crate) struct Closed {
    pub login: String,
    pub at: Instant,
    pub held: Duration,
    /// Of a channel, which is counted for less long than a file.
    pub live: bool,
    /// Core opened it for itself: nobody watched.
    pub read: bool,
}

impl State {
    fn streaming(&self, login: &str) -> bool {
        self.streams.iter().any(|s| s.login.as_deref() == Some(login))
    }

    /// Whether a player here has this login's stream, as far as core knows.
    fn playing(&self, login: &str, wanted: bool) -> bool {
        self.streaming(login) || self.at_play(login).any(|p| wanted || p.tv)
    }

    /// The players sent to this login that may still be there.
    fn at_play<'a>(&'a self, login: &str) -> impl Iterator<Item = &'a Play> + 'a {
        self.logins.get(login).into_iter().flat_map(|l| l.play.iter()).filter(|p| p.tv || p.heard.elapsed() < HEARD)
    }

    /// How many other players or streams hold `login`: every fresh direct row and running stream counts, whether or
    /// not playback was recently noted, and each remote viewer counts once. This player's own earlier stream/pane is
    /// not counted.
    fn occupied_by_others(&self, login: &str, key: &str, by: &Player, beside: bool) -> usize {
        let here = |s: &Running| s.login.as_deref() == Some(login);
        let own = |s: &Running| !s.room && &s.by == by && (!beside || s.key == key);
        let streams = self.streams.iter().filter(|s| here(s) && !own(s)).count();
        let plays = self.at_play(login).filter(|p| p.tv || &p.by != by || (beside && p.key != key)).count();
        streams + plays + self.away_count(login, by)
    }

    /// Makes room on a login for `key` at `by`: ends the background work core runs there and that pane's own earlier
    /// stream (all of the player's without `beside`). Other players' streams are never cut off here: admission refused
    /// them already.
    fn clear(&mut self, login: &str, key: &str, by: &Player, beside: bool) {
        if let Some(h) = self.logins.get(login).and_then(|l| l.holder.as_ref()) {
            h.stop.end();
        }
        let here = |s: &Running| s.login.as_deref() == Some(login);
        let own = |s: &Running| !s.room && &s.by == by && (!beside || s.key == key);
        let mut ended = Vec::new();
        self.streams.retain(|s| {
            let ends = here(s) && own(s);
            if ends {
                if s.stop.ran() {
                    ended.push((s.since, s.live()));
                }
                s.stop.end();
            }
            !ends
        });
        for (since, live) in ended {
            self.note_closed(login, since, live, false);
        }
    }

    /// How many other devices of the account are watching on this login, as last heard.
    fn away_count(&self, login: &str, by: &Player) -> usize {
        let me = match by {
            Player::Away(id) => Some(id.as_str()),
            Player::Near(_) => None,
        };
        self.away.get(login).map_or(0, |devices| devices.iter()
            .filter(|(device, at)| at.elapsed() < AWAY && Some(device.as_str()) != me)
            .count())
    }

    /// Whether another device of the account is watching on this login (any login, with None).
    fn away(&self, login: Option<&str>) -> bool {
        let fresh = |at: &Instant| at.elapsed() < AWAY;
        login.map_or_else(|| self.away.values().flatten().any(|(_, at)| fresh(at)),
            |l| self.away.get(l).is_some_and(|d| d.values().any(fresh)))
    }

    fn note_closed(&mut self, login: &str, since: Instant, live: bool, read: bool) {
        if self.closed.len() < 32 {
            self.closed.push(Closed { login: login.to_string(), at: Instant::now(), held: since.elapsed(), live, read });
        }
    }

    /// Whether a player at another address may still be on this login: its stream isn't ours to look past.
    fn elsewhere(&self, login: &str, by: &Player) -> bool {
        self.at_play(login).any(|p| &p.by != by)
    }
}

pub(crate) struct Gate {
    state: Mutex<State>,
    changed: Condvar,
    ids: AtomicU64,
    /// Idle work running now, so `played` costs nothing while there is none.
    idle: AtomicUsize,
    /// Whether something was played here a moment ago (`skips::playback_wanted`).
    wanted: fn() -> bool,
    /// Whether idle work waits, for a player here or a device in use elsewhere (`skips::idle_rests`).
    rests: fn() -> bool,
}

impl Gate {
    pub fn new(wanted: fn() -> bool, rests: fn() -> bool) -> Gate {
        Gate { state: Mutex::default(), changed: Condvar::new(), ids: AtomicU64::new(1), idle: AtomicUsize::new(0), wanted, rests }
    }

    /// Something plays, on whichever login: idle work stops everywhere. Called for as long as it plays.
    pub fn played(&self) {
        if self.idle.load(Ordering::SeqCst) == 0 {
            return;
        }
        for l in self.state.lock().unwrap().logins.values() {
            if let Some(h) = l.holder.as_ref().filter(|h| h.kind == Kind::Idle) {
                h.stop.stop();
            }
        }
    }

    /// Another device of the account is watching on `login`: work in the background leaves it, and fingerprinting rests
    /// on every login, as for a player here. Never waits.
    pub fn away(&self, login: &str, device: &str) {
        let now = Instant::now();
        let mut state = self.state.lock().unwrap();
        for devices in state.away.values_mut() {
            devices.retain(|_, at| at.elapsed() < AWAY);
        }
        state.away.retain(|_, devices| !devices.is_empty());
        state.away.entry(login.to_string()).or_default().insert(device.to_string(), now);
        for (l, held) in &state.logins {
            if let Some(h) = held.holder.as_ref().filter(|h| l == login || h.kind == Kind::Idle) {
                h.stop.stop();
            }
        }
    }

    /// Another device's core wants `login` for background work: whether nothing here is on it. Fingerprinting leaves it
    /// for a page someone looks at, and is gone when this returns.
    pub fn make_way(&self, login: &str, kind: Kind) -> bool {
        let until = Instant::now() + CLOSING;
        let mut state = self.state.lock().unwrap();
        loop {
            if state.playing(login, (self.wanted)()) {
                return false;
            }
            match state.logins.get(login).and_then(|l| l.holder.as_ref()) {
                None => return true,
                Some(h) if h.kind.yields(kind) => h.stop.stop(),
                Some(_) => return false,
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = self.changed.wait_timeout(state, left).unwrap().0;
        }
    }

    /// Everything open here now, as far as core knows.
    pub fn held(&self) -> Vec<Held> {
        let wanted = (self.wanted)();
        let state = self.state.lock().unwrap();
        let mut out = Vec::new();
        for (login, l) in &state.logins {
            if let Some(h) = l.holder.as_ref().filter(|h| h.open) {
                let kind = match h.kind {
                    Kind::Look => Use::Details,
                    Kind::Save => Use::Save,
                    Kind::Idle => Use::Idle,
                };
                out.push(Held { id: h.id, login: login.clone(), kind, key: None, live: false, by: Player::Near(None), since: h.since, said: false });
            }
            if wanted || l.play.iter().any(|p| p.tv) {
                for p in state.at_play(login).filter(|p| wanted || p.tv) {
                    out.push(Held { id: p.id, login: login.clone(), kind: Use::Play, key: Some(p.key.clone()), live: p.key.starts_with("live|"), by: p.by.clone(), since: p.at, said: p.heard > p.at });
                }
            }
        }
        for s in &state.streams {
            if let Some(login) = &s.login {
                out.push(Held { id: s.id, login: login.clone(), kind: Use::Play, key: Some(s.key.clone()), live: s.room, by: s.by.clone(), since: s.since, said: true });
            }
        }
        out.sort_by_key(|h| h.id);
        out
    }

    /// Connections of core's own that closed since this was last asked.
    pub fn closed_since(&self) -> Vec<Closed> {
        std::mem::take(&mut self.state.lock().unwrap().closed)
    }

    /// The player of `key` on `login` said where it is; `done`: it has closed.
    pub fn heard(&self, login: &str, key: &str, done: bool) {
        if let Some(l) = self.state.lock().unwrap().logins.get_mut(login) {
            // Not the next one's: a player says it closed one title as it opens another.
            let Some(at) = l.play.iter().position(|p| !p.tv && p.key == key) else { return };
            if done {
                l.play.remove(at);
                crate::logins::news();
            } else {
                l.play[at].heard = Instant::now();
            }
        }
    }

    /// [`Self::heard`] for the player of `key` owned by `owns`, so another device's row on the same key stays.
    pub fn heard_owned(&self, login: &str, key: &str, done: bool, owns: impl Fn(&Player) -> bool) {
        if let Some(l) = self.state.lock().unwrap().logins.get_mut(login) {
            if done {
                let before = l.play.len();
                l.play.retain(|p| p.tv || !(p.key == key && owns(&p.by)));
                if l.play.len() != before {
                    crate::logins::news();
                }
            } else if let Some(p) = l.play.iter_mut().find(|p| !p.tv && p.key == key && owns(&p.by)) {
                p.heard = Instant::now();
            }
        }
    }

    /// Lets background work whose program was just ended, or whose last short request is still open, close it: a
    /// moment, no more.
    fn closed<'a>(&'a self, login: &str, mut state: std::sync::MutexGuard<'a, State>) -> std::sync::MutexGuard<'a, State> {
        let until = Instant::now() + CLOSING;
        loop {
            let open = state.logins.get(login).and_then(|l| l.holder.as_ref()).is_some_and(|h| h.open && !h.stop.ran());
            let left = until.saturating_duration_since(Instant::now());
            if !open || left.is_zero() {
                return state;
            }
            state = self.changed.wait_timeout(state, left).unwrap().0;
        }
    }

    /// Whether core holds the login itself, or sent a player to it so lately that the account's own count of open
    /// streams may not show it yet. After that the account is the one to ask. `alone`: whoever asks is the only player
    /// this core has, so what it was last sent to is over.
    pub fn in_use(&self, login: &str, alone: bool) -> bool {
        let state = self.state.lock().unwrap();
        state.streaming(login)
            || state.away(Some(login))
            || state.logins.get(login).is_some_and(|l| {
                l.holder.is_some() || l.play.iter().any(|p| p.tv || (!alone && p.at.elapsed() < HANDED))
            })
    }

    /// [`Self::play_checked`] as the old caller sees it: false also when the login refused the player.
    pub fn play(&self, login: &str, key: &str, by: Player, allowed: usize, beside: bool) -> bool {
        self.play_checked(login, key, by, allowed, beside).unwrap_or(false)
    }

    /// A player at `by` is being sent to `key` on `login`, whose account allows `allowed` streams. Some: the player
    /// was admitted, and whether core may look up where its address leads (`false`: the login may be streaming
    /// already, so don't risk another provider connection). None: the login is occupied by another player, stream or
    /// remote viewer; a person takes it over by stopping that device first ([`Self::took_over`]). Background work on
    /// the login yields and the same player's earlier stream is ended, but other players' streams are never cut off.
    /// `beside`: this key is another pane of the same player, so its other rows stay; without it the player's own rows
    /// go first, as a single player did. Each key replaces its own. Ask before `note_playback`, which makes everything
    /// look like it is playing.
    pub fn play_checked(&self, login: &str, key: &str, by: Player, allowed: usize, beside: bool) -> Option<bool> {
        let wanted = (self.wanted)();
        let mut state = self.state.lock().unwrap();
        if let Some(h) = state.logins.get(login).and_then(|l| l.holder.as_ref()) {
            h.stop.end();
        }
        state = self.closed(login, state);
        if state.occupied_by_others(login, key, &by, beside) >= allowed.max(1) {
            return None;
        }
        state.clear(login, key, &by, beside);
        let before = wanted && state.at_play(login).any(|p| p.key == key);
        let elsewhere = state.elsewhere(login, &by) || state.streaming(login) || state.away(Some(login));
        let l = state.logins.entry(login.to_string()).or_default();
        let now = Instant::now();
        // Replace this player's row for this key and drop ones that went quiet, so panes from earlier films don't pile up.
        l.play.retain(|p| p.tv || (!(p.key == key && p.by == by) && (beside || p.by != by) && p.heard.elapsed() < HEARD));
        l.play.push(Play { tv: false, id: self.ids.fetch_add(1, Ordering::SeqCst), key: key.to_string(), by, at: now, heard: now });
        l.free = None;
        crate::logins::news();
        Some(!before && !elsewhere)
    }

    /// The one local player that can hand its place on. A browser or a linked device's row isn't it.
    pub(crate) fn local_for_tv(&self, login: &str, key: &str, allowed: usize) -> Option<u64> {
        let state = self.state.lock().unwrap();
        let here = |by: &Player| matches!(by, Player::Near(Some(ip)) if ip.is_loopback());
        let mut rows = state.at_play(login).filter(|p| here(&p.by) && p.key == key).map(|p| p.id)
            .chain(state.streams.iter().filter(|s| s.login.as_deref() == Some(login) && here(&s.by) && s.key == key).map(|s| s.id));
        let id = rows.next()?;
        if rows.next().is_some() || state.occupied_by_others(login, key, &Player::Near(None), false) > allowed.max(1) { return None; }
        Some(id)
    }

    /// After the app has let go, an ffmpeg may still be closing. Only the direct row it named can be exchanged.
    pub(crate) fn tv(&'static self, login: &str, key: &str, allowed: usize, released: Option<u64>) -> Option<TvPlay> {
        let mut state = self.state.lock().unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        while state.streams.iter().any(|s| Some(s.id) == released) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() { return None; }
            state = self.changed.wait_timeout(state, left).unwrap().0;
        }
        let by = Player::Near(None);
        let old = state.at_play(login).any(|p| !p.tv && Some(p.id) == released && p.key == key);
        let busy = state.occupied_by_others(login, key, &by, false);
        if busy.saturating_sub(usize::from(old)) >= allowed.max(1) || state.at_play(login).any(|p| p.by == by)
            || state.streams.iter().any(|s| s.login.as_deref() == Some(login) && s.by == by) { return None; }
        if let Some(h) = state.logins.get(login).and_then(|l| l.holder.as_ref()) { h.stop.end(); }
        let id = self.ids.fetch_add(1, Ordering::SeqCst);
        let now = Instant::now();
        let l = state.logins.entry(login.to_string()).or_default();
        l.play.retain(|p| p.tv || p.key != key || Some(p.id) != released);
        l.play.push(Play { tv: true, id, key: key.to_string(), by, at: now, heard: now });
        l.free = None;
        crate::logins::news();
        Some(TvPlay { gate: self, id, login: login.to_string() })
    }

    /// Whether this core has a player or stream on `login` from `by` (the player of a request to it).
    pub fn playing_at(&self, login: &str, by: &Player) -> bool {
        let state = self.state.lock().unwrap();
        state.logins.get(login).is_some_and(|l| l.play.iter().any(|p| &p.by == by && (p.tv || p.heard.elapsed() < HEARD)))
            || state.streams.iter().any(|s| s.login.as_deref() == Some(login) && &s.by == by)
    }

    /// Ages a direct row in tests, as a player that stopped reporting would.
    #[cfg(test)]
    pub(crate) fn age_play(&self, login: &str, key: &str, by: Duration) {
        if let Some(p) = self.state.lock().unwrap().logins.get_mut(login).and_then(|l| l.play.iter_mut().find(|p| p.key == key)) {
            p.heard -= by;
        }
    }

    /// How long ago the direct row for `key` was last heard from, in tests.
    #[cfg(test)]
    pub(crate) fn play_age(&self, login: &str, key: &str) -> Option<Duration> {
        self.state.lock().unwrap().logins.get(login)?.play.iter().find(|p| p.key == key).map(|p| p.heard.elapsed())
    }

    /// Whether the gate stream with row `id` of `key` runs on `login` now: the one kind of server player a stop can end.
    pub(crate) fn has_stream_id(&self, login: &str, key: &str, id: u64) -> bool {
        self.state.lock().unwrap().streams.iter().any(|s| s.id == id && s.login.as_deref() == Some(login) && s.key == key)
    }

    /// Stops the gate streams for `key` on `login` owned by `owns`, and only those; returns whether one ran.
    pub fn stop_stream(&self, login: &str, key: &str, owns: impl Fn(&Player) -> bool) -> bool {
        let mut state = self.state.lock().unwrap();
        let mut stopped = false;
        let mut ended = Vec::new();
        state.streams.retain(|s| {
            let ends = s.login.as_deref() == Some(login) && s.key == key && owns(&s.by);
            if ends {
                stopped = true;
                if s.stop.ran() {
                    ended.push((s.since, s.live()));
                }
                s.stop.end();
            }
            !ends || s.room
        });
        for (since, live) in ended {
            state.note_closed(login, since, live, false);
        }
        if stopped {
            crate::logins::news();
            self.changed.notify_all();
        }
        stopped
    }

    /// A place for an ffmpeg that feeds a player at `by`. Its own earlier one on the login is gone when this returns (a
    /// new play or a seek replaces it; `beside` keeps the player's other panes), and background work yields. None:
    /// another player, another device's viewer or stream, or the account's own limit already has the login; a person
    /// takes it over by stopping that device first ([`Self::took_over`]). `login` None: a source without a limit. A
    /// player asking for a core stream gave up the address of `key`; `beside`: keep its other pane rows, otherwise
    /// clear every row of its `by`.
    pub fn stream(&'static self, login: Option<&str>, key: &str, by: Player, allowed: usize, beside: bool) -> Option<Streaming> {
        let mut state = self.state.lock().unwrap();
        let mut look = true;
        if let Some(login) = login {
            if let Some(h) = state.logins.get(login).and_then(|l| l.holder.as_ref()) {
                h.stop.end();
            }
            state = self.closed(login, state);
            if state.occupied_by_others(login, key, &by, beside) >= allowed.max(1) {
                return None;
            }
            state.clear(login, key, &by, beside);
            look = !state.elsewhere(login, &by) && !state.streaming(login) && !state.away(Some(login));
            let l = state.logins.entry(login.to_string()).or_default();
            l.free = None;
            if beside {
                l.play.retain(|p| p.tv || !(p.key == key && p.by == by));
            } else {
                l.play.retain(|p| p.tv || p.by != by);
            }
        }
        if state.streams.len() >= STREAMS {
            return None;
        }
        let (id, stop) = (self.ids.fetch_add(1, Ordering::SeqCst), Arc::new(Stop::default()));
        state.streams.push(Running { id, room: false, login: login.map(str::to_string), key: key.to_string(), by, stop: stop.clone(), since: Instant::now() });
        crate::logins::news();
        Some(Streaming { gate: self, id, stop, look })
    }

    /// A room adds a connection. Count even the host's own play and leave every other user alone.
    pub(crate) fn room_stream(&'static self, login: &str, key: &str, allowed: usize) -> Option<Streaming> {
        let mut state = self.state.lock().unwrap();
        let by = Player::Near(None);
        let occupied = state.at_play(login).count() + state.streams.iter().filter(|s| s.login.as_deref() == Some(login)).count() + state.away_count(login, &by);
        if occupied >= allowed || state.streams.len() >= STREAMS || state.logins.get(login).is_some_and(|l| l.holder.is_some()) {
            return None;
        }
        state.logins.entry(login.to_string()).or_default().free = None;
        let (id, stop) = (self.ids.fetch_add(1, Ordering::SeqCst), Arc::new(Stop::default()));
        state.streams.push(Running { id, room: true, login: Some(login.to_string()), key: key.to_string(), by, stop: stop.clone(), since: Instant::now() });
        crate::logins::news();
        Some(Streaming { gate: self, id, stop, look: false })
    }

    /// An explicit takeover of `login` has finished: `device` let go of `key`. Only that device's own row and
    /// stream for that key are let go; other devices and streams on the login stay.
    pub fn took_over(&self, login: &str, device: &str, key: &str) {
        let away = Player::Away(device.to_string());
        self.took_over_owned(login, device, key, |by| by == &away);
    }

    /// [`Self::took_over`] for a device whose players are identified by `owns` (an address can stand for a linked
    /// device here). Removes only the matching player's Play row and Running stream for this key.
    pub(crate) fn took_over_owned(&self, login: &str, device: &str, key: &str, owns: impl Fn(&Player) -> bool) {
        let mut state = self.state.lock().unwrap();
        let empty = state.away.get_mut(login).is_some_and(|devices| {
            devices.remove(device);
            devices.is_empty()
        });
        if empty {
            state.away.remove(login);
        }
        if let Some(l) = state.logins.get_mut(login) {
            l.play.retain(|p| p.tv || !(p.key == key && owns(&p.by)));
        }
        let mut ended = Vec::new();
        state.streams.retain(|s| {
            let ends = s.login.as_deref() == Some(login) && s.key == key && owns(&s.by);
            if ends {
                if s.stop.ran() {
                    ended.push((s.since, s.live()));
                }
                s.stop.end();
            }
            !ends || s.room
        });
        for (since, live) in ended {
            state.note_closed(login, since, live, false);
        }
        crate::logins::news();
        self.changed.notify_all();
    }

    /// Waits up to `wait` for the login, then holds it for background work, if `leave` says so: it asks the home server
    /// or the provider, and is told whether the account was found free moments ago. None: something plays, or the login
    /// is in use.
    pub fn background(&self, login: &str, kind: Kind, wait: Duration, leave: impl Fn(bool) -> Leave) -> Option<Lease<'_>> {
        let deadline = Instant::now() + wait;
        let mut state = self.state.lock().unwrap();
        let (mut lease, free, lagging) = loop {
            if self.taken(&state, login, kind) {
                return None;
            }
            let l = state.logins.entry(login.to_string()).or_default();
            let Some(h) = &l.holder else {
                let (id, stop) = (self.ids.fetch_add(1, Ordering::SeqCst), Arc::new(Stop::default()));
                l.holder = Some(Holder { id, kind, stop: stop.clone(), open: false, since: Instant::now() });
                if kind == Kind::Idle {
                    self.idle.fetch_add(1, Ordering::SeqCst);
                }
                let recent = |at: Option<Instant>, within| at.is_some_and(|t| t.elapsed() < within);
                break (
                    Lease { gate: self, login: login.to_string(), id, kind, stop, used: false },
                    recent(l.free, FREE_FOR),
                    recent(l.released, LAG),
                );
            };
            if h.kind.yields(kind) {
                h.stop.stop();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            state = self.changed.wait_timeout(state, left.min(Duration::from_millis(250))).unwrap().0;
        };
        drop(state);
        // Held first, asked second: nothing else here can open one in between. The account goes on counting the
        // connection we closed last: a page's next file doesn't wait for that, fingerprinting has the time to.
        match leave(free) {
            Leave::Yes => {}
            Leave::Counted if lagging && kind == Kind::Look => {}
            _ => return None,
        }
        if !lease.ok() {
            return None;
        }
        if let Some(l) = self.state.lock().unwrap().logins.get_mut(login) {
            if !free {
                l.free = Some(Instant::now());
            }
            if let Some(h) = l.holder.as_mut().filter(|h| h.id == lease.id) {
                h.open = true;
                h.since = Instant::now();
            }
        }
        crate::logins::news();
        lease.used = true;
        Some(lease)
    }

    /// Idle work rests while anything plays, on any login, or a device is in use: it costs the machine too.
    fn taken(&self, state: &State, login: &str, kind: Kind) -> bool {
        state.playing(login, (self.wanted)())
            || state.away(Some(login))
            || (kind == Kind::Idle && ((self.rests)() || state.away(None)))
    }
}

/// A receiver may fail before it reports a position, or be stopped while the film is opening.
pub(crate) struct TvPlay { gate: &'static Gate, id: u64, login: String }

impl Drop for TvPlay {
    fn drop(&mut self) {
        if let Some(l) = self.gate.state.lock().unwrap().logins.get_mut(&self.login) {
            l.play.retain(|p| p.id != self.id);
        }
        crate::logins::news();
        self.gate.changed.notify_all();
    }
}

/// A login held for background work, until dropped.
pub(crate) struct Lease<'a> {
    gate: &'a Gate,
    login: String,
    id: u64,
    kind: Kind,
    pub stop: Arc<Stop>,
    used: bool,
}

impl Lease<'_> {
    /// Whether it is still ours: ask before each new connection.
    pub fn ok(&self) -> bool {
        !self.stop.stopped() && !self.gate.taken(&self.gate.state.lock().unwrap(), &self.login, self.kind)
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.stop.end();
        {
            let mut state = self.gate.state.lock().unwrap();
            let mut since = None;
            if let Some(l) = state.logins.get_mut(&self.login) {
                if l.holder.as_ref().is_some_and(|h| h.id == self.id) {
                    since = l.holder.take().map(|h| h.since);
                }
                if self.used {
                    l.released = Some(Instant::now());
                }
            }
            if let Some(since) = since.filter(|_| self.used) {
                state.note_closed(&self.login, since, false, true);
                crate::logins::news();
            }
        }
        if self.kind == Kind::Idle {
            self.gate.idle.fetch_sub(1, Ordering::SeqCst);
        }
        self.gate.changed.notify_all();
    }
}

/// What a program prints, as long as it prints: one that leaves its reader waiting for `limit` is killed.
pub(crate) struct Fed {
    out: ChildStdout,
    /// Since when a read has been waiting.
    waiting: Arc<Mutex<Option<Instant>>>,
}

impl Fed {
    pub fn new(out: ChildStdout, stop: Arc<Stop>, limit: Duration) -> Fed {
        let waiting = Arc::new(Mutex::new(None::<Instant>));
        let watched = Arc::downgrade(&waiting);
        let _ = std::thread::Builder::new().name("core-fed".into()).spawn(move || {
            // Gone with its reader.
            while let Some(since) = watched.upgrade() {
                if since.lock().unwrap().is_some_and(|t| t.elapsed() > limit) {
                    stop.end();
                    return;
                }
                drop(since);
                std::thread::sleep((limit / 4).min(Duration::from_secs(1)));
            }
        });
        Fed { out, waiting }
    }
}

impl std::io::Read for Fed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        *self.waiting.lock().unwrap() = Some(Instant::now());
        let got = self.out.read(buf);
        *self.waiting.lock().unwrap() = None;
        got
    }
}

/// An ffmpeg feeding a player: killed when this is dropped, or when another play takes its login.
pub(crate) struct Streaming {
    gate: &'static Gate,
    id: u64,
    pub stop: Arc<Stop>,
    /// Whether core may connect to the provider itself first, to see where the address leads.
    pub look: bool,
}

impl Drop for Streaming {
    fn drop(&mut self) {
        self.stop.end();
        {
            let mut state = self.gate.state.lock().unwrap();
            // Not there: a newer play took its place, and holds the login now.
            if let Some(at) = state.streams.iter().position(|s| s.id == self.id) {
                let s = state.streams.remove(at);
                if let Some(login) = s.login.filter(|_| s.room || self.stop.ran()) {
                    state.note_closed(&login, s.since, s.key.starts_with("live|"), false);
                }
            }
        }
        crate::logins::news();
        self.gate.changed.notify_all();
    }
}

/// A program that ends with everything it started. On Windows `ffmpeg` is often a package manager's launcher
/// (Chocolatey's), which starts the real one as a second process: killing the launcher alone leaves that one
/// running, its connection to the provider with it. There both are kept in one job, and the job is ended.
#[cfg(windows)]
pub(crate) use program::job::Job;

mod program {
    use std::process::{Child, ChildStdout, Command};

    pub struct Program {
        child: Child,
        #[cfg(windows)]
        job: Option<job::Job>,
    }

    impl Program {
        pub fn start(cmd: &mut Command) -> Option<Program> {
            let child = cmd.spawn().ok()?;
            Some(Program {
                // At once: a launcher takes far longer than this to start its own program.
                #[cfg(windows)]
                job: job::Job::of(&child),
                child,
            })
        }

        pub fn output(&mut self) -> Option<ChildStdout> {
            self.child.stdout.take()
        }

        /// Never waits.
        pub fn kill(&mut self) {
            #[cfg(windows)]
            if let Some(job) = &self.job {
                job.kill();
            }
            let _ = self.child.kill();
        }

        /// Kills it and waits until all of it is gone.
        pub fn end(&mut self) {
            self.kill();
            let _ = self.child.wait();
            #[cfg(windows)]
            if let Some(job) = &self.job {
                job.wait();
            }
        }

        /// Whether it has ended by itself, and well.
        pub fn finished(&mut self) -> std::io::Result<Option<bool>> {
            Ok(self.child.try_wait()?.map(|s| s.success()))
        }
    }

    #[cfg(windows)]
    pub(crate) mod job {
        use std::ffi::c_void;
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

        #[link(name = "kernel32")]
        extern "system" {
            fn CreateJobObjectW(security: *const c_void, name: *const u16) -> *mut c_void;
            fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, len: u32) -> i32;
            fn QueryInformationJobObject(job: *mut c_void, class: i32, info: *mut c_void, len: u32, used: *mut u32) -> i32;
            fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
            fn TerminateJobObject(job: *mut c_void, code: u32) -> i32;
        }

        /// JOBOBJECT_BASIC_ACCOUNTING_INFORMATION (class 1).
        #[repr(C)]
        #[derive(Default)]
        struct Accounting {
            times: [i64; 4],
            page_faults: u32,
            total: u32,
            active: u32,
            terminated: u32,
        }

        /// JOBOBJECT_EXTENDED_LIMIT_INFORMATION (class 9).
        #[repr(C)]
        #[derive(Default)]
        struct Limits {
            times: [i64; 2],
            flags: u32,
            working_set: [usize; 2],
            active: u32,
            affinity: usize,
            priority: u32,
            scheduling: u32,
            io: [u64; 6],
            memory: [usize; 4],
        }
        /// JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: also when core itself goes away.
        const KILL_ON_CLOSE: u32 = 0x2000;

        pub struct Job(OwnedHandle);

        impl Job {
            /// None: Windows refused, and killing the program itself is all there is.
            pub fn of(child: &std::process::Child) -> Option<Job> {
                let limits = Limits { flags: KILL_ON_CLOSE, ..Default::default() };
                unsafe {
                    let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                    if raw.is_null() {
                        return None;
                    }
                    let job = Job(OwnedHandle::from_raw_handle(raw as _));
                    let set = SetInformationJobObject(raw, 9, &limits as *const Limits as _, size_of::<Limits>() as u32);
                    (set != 0 && AssignProcessToJobObject(raw, child.as_raw_handle() as _) != 0).then_some(job)
                }
            }

            pub fn kill(&self) {
                unsafe { TerminateJobObject(self.0.as_raw_handle() as _, 1) };
            }

            /// Ended programs take a moment to go; not for ever, whatever Windows says.
            pub fn wait(&self) {
                for _ in 0..200 {
                    let mut now = Accounting::default();
                    let asked = unsafe {
                        QueryInformationJobObject(self.0.as_raw_handle() as _, 1, &mut now as *mut Accounting as _,
                            size_of::<Accounting>() as u32, std::ptr::null_mut())
                    };
                    if asked == 0 || now.active == 0 {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
        }
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    /// `cmd` starts `ping` as a second process, as a launcher does; both print to the same pipe.
    fn launcher() -> Command {
        let mut c = Command::new("cmd");
        c.args(["/c", "ping -n 30 127.0.0.1"]);
        c
    }

    #[test]
    fn what_a_launcher_started_ends_too() {
        let stop = Stop::default();
        let mut c = launcher();
        c.stdout(Stdio::piped());
        let mut out = stop.spawn(&mut c).unwrap().unwrap();
        std::thread::sleep(Duration::from_secs(1));
        let started = Instant::now();
        stop.end();
        assert!(started.elapsed() < Duration::from_secs(1), "took {:?}", started.elapsed());
        // The pipe closes only once every program holding it is gone.
        std::io::Read::read_to_end(&mut out, &mut Vec::new()).unwrap();
        assert!(started.elapsed() < Duration::from_secs(2), "took {:?}", started.elapsed());
    }

    #[test]
    fn a_launched_program_that_hangs_is_given_up() {
        let started = Instant::now();
        assert!(Stop::default().output(&mut launcher(), Duration::from_secs(1)).is_none());
        assert!(started.elapsed() < Duration::from_secs(5), "took {:?}", started.elapsed());
    }

    #[test]
    fn a_program_that_ends_by_itself_is_read_whole() {
        let mut c = Command::new("cmd");
        c.args(["/c", "echo hi"]);
        assert_eq!(Stop::default().output(&mut c, Duration::from_secs(10)).as_deref(), Some(&b"hi\r\n"[..]));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const HERE: Player = Player::Near(Some(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)));
    const THERE: Player = Player::Near(Some(IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 9))));
    const NOW: Duration = Duration::ZERO;

    fn quiet() -> &'static Gate {
        Box::leak(Box::new(Gate::new(|| false, || false)))
    }
    fn playing() -> &'static Gate {
        Box::leak(Box::new(Gate::new(|| true, || true)))
    }
    fn sleeper() -> Command {
        let mut c = Command::new("sleep");
        c.arg("30");
        c
    }

    #[test]
    fn background_work_waits_for_a_free_account() {
        let g = quiet();
        assert!(g.background("a", Kind::Idle, NOW, |_| Leave::Counted).is_none(), "the account has a stream open");
        let lease = g.background("a", Kind::Idle, NOW, |_| Leave::Yes).expect("free");
        assert!(g.background("a", Kind::Idle, NOW, |_| Leave::Yes).is_none(), "one at a time");
        assert!(g.background("b", Kind::Idle, NOW, |_| Leave::Yes).is_some(), "another login is its own");
        drop(lease);
        // Asked seconds ago: a page's next file doesn't ask again.
        assert!(g.background("a", Kind::Look, NOW, |free| if free { Leave::Yes } else { panic!("asked again") }).is_some());
    }

    #[test]
    fn nothing_in_the_background_while_a_player_has_the_login() {
        let g = playing();
        assert!(g.play("a", "movie|1", HERE, 1, false));
        assert!(g.background("a", Kind::Look, NOW, |free| if free { Leave::Yes } else { panic!("no need to ask") }).is_none());
        assert!(g.background("b", Kind::Look, NOW, |_| Leave::Yes).is_some(), "another login's details can be read");
        assert!(g.background("b", Kind::Idle, NOW, |_| Leave::Yes).is_none(), "idle work rests whatever plays");
    }

    #[test]
    fn a_play_kills_background_work_at_once() {
        let g = quiet();
        let lease = g.background("a", Kind::Idle, NOW, |_| Leave::Yes).unwrap();
        lease.stop.spawn(&mut sleeper()).expect("started");
        let started = Instant::now();
        assert!(g.play("a", "movie|1", HERE, 1, false));
        assert!(started.elapsed() < Duration::from_millis(500), "took {:?}", started.elapsed());
        assert!(lease.stop.child.lock().unwrap().is_none(), "gone before the player is answered");
        assert!(!lease.ok() && lease.stop.spawn(&mut sleeper()).is_none(), "and it can't start another");
    }

    #[test]
    fn a_play_while_the_account_is_being_asked_wins() {
        let g = quiet();
        assert!(g
            .background("a", Kind::Look, NOW, |_| {
                g.play("a", "movie|1", HERE, 1, false);
                Leave::Yes
            })
            .is_none());
    }

    #[test]
    fn playing_anywhere_stops_idle_work_but_not_a_look() {
        let g = quiet();
        let idle = g.background("a", Kind::Idle, NOW, |_| Leave::Yes).unwrap();
        let look = g.background("b", Kind::Look, NOW, |_| Leave::Yes).unwrap();
        idle.stop.spawn(&mut sleeper()).unwrap();
        g.played();
        assert!(!idle.stop.wait(Duration::from_secs(5)) && idle.stop.stopped());
        assert!(look.ok());
    }

    #[test]
    fn a_look_goes_before_idle_work() {
        let g = quiet();
        let idle = g.background("a", Kind::Idle, NOW, |_| Leave::Yes).unwrap();
        idle.stop.spawn(&mut sleeper()).unwrap();
        std::thread::scope(|s| {
            s.spawn(move || {
                idle.stop.wait(Duration::from_secs(20));
            });
            let started = Instant::now();
            assert!(g.background("a", Kind::Look, Duration::from_secs(10), |_| Leave::Yes).is_some());
            assert!(started.elapsed() < Duration::from_secs(3));
        });
    }

    #[test]
    fn our_own_closed_connection_may_still_be_counted() {
        let g = quiet();
        drop(g.background("a", Kind::Look, NOW, |_| Leave::Yes));
        g.state.lock().unwrap().logins.get_mut("a").unwrap().free = None;
        assert!(g.background("a", Kind::Look, NOW, |_| Leave::Counted).is_some(), "a page's next file");
        g.state.lock().unwrap().logins.get_mut("a").unwrap().free = None;
        assert!(g.background("a", Kind::Idle, NOW, |_| Leave::Counted).is_none(), "fingerprinting waits until it is counted out");
        g.state.lock().unwrap().logins.get_mut("a").unwrap().released = Some(Instant::now() - LAG);
        assert!(g.background("a", Kind::Look, NOW, |_| Leave::Counted).is_none(), "by now it is someone else's");
    }

    #[test]
    fn idle_work_rests_while_a_device_is_in_use() {
        let g = Box::leak(Box::new(Gate::new(|| false, || true)));
        assert!(g.background("a", Kind::Idle, NOW, |free| if free { Leave::Yes } else { panic!("no need to ask") }).is_none());
        assert!(g.background("a", Kind::Look, NOW, |_| Leave::Yes).is_some());
    }

    #[test]
    fn one_ffmpeg_a_login_and_a_few_in_all() {
        let g = quiet();
        let first = g.stream(Some("a"), "movie|1", HERE, 1, false).unwrap();
        first.stop.spawn(&mut sleeper()).unwrap();
        let second = g.stream(Some("a"), "movie|1", HERE, 1, false).unwrap();
        assert!(first.stop.stopped() && first.stop.child.lock().unwrap().is_none(), "a seek ends the old one first");
        assert!(!second.stop.stopped());
        drop(first); // The old answer's thread ends later; the new one keeps its place.
        assert!(g.background("a", Kind::Look, NOW, |_| Leave::Yes).is_none(), "a stream here holds the login");
        let more: Vec<_> = (0..STREAMS - 1).map(|_| g.stream(None, "movie|1", HERE, 1, false).expect("room")).collect();
        assert!(g.stream(None, "movie|1", HERE, 1, false).is_none(), "full");
        assert!(g.stream(Some("a"), "movie|1", HERE, 1, false).is_some(), "but a login's own next one takes its place");
        drop(more);
        assert!(g.stream(None, "movie|1", HERE, 1, false).is_some());
    }

    #[test]
    fn an_account_that_allows_two_streams_keeps_both() {
        let g = quiet();
        let film = g.stream(Some("a"), "movie|1", HERE, 2, false).unwrap();
        let other = g.stream(Some("a"), "movie|2", THERE, 2, false).unwrap();
        assert!(!film.stop.stopped() && !other.look, "someone else's film goes on, and isn't risked for a look");
        let sought = g.stream(Some("a"), "movie|2", THERE, 2, false).unwrap();
        assert!(!film.stop.stopped() && other.stop.stopped(), "a seek replaces only one's own");
        assert!(g.stream(Some("a"), "movie|3", Player::Near(None), 2, false).is_none(), "past the limit another device is refused");
        assert!(!film.stop.stopped() && !sought.stop.stopped(), "neither existing stream is cut off");
        assert!(g.play_checked("a", "movie|1", HERE, 3, false).is_some() && !sought.stop.stopped(), "another slot admits a player without ending the other's stream");
        assert!(film.stop.stopped(), "only its own earlier stream is replaced");
        g.took_over_owned("a", "tv", "movie|2", |by| by == &THERE);
        assert!(sought.stop.stopped());
    }

    #[test]
    fn a_player_that_closed_or_went_quiet_frees_its_login() {
        let g = playing();
        let look = || g.background("a", Kind::Look, NOW, |_| Leave::Yes).is_some();
        g.play("a", "movie|1", HERE, 1, false);
        assert!(!look());
        g.heard("a", "movie|0", true);
        assert!(!look(), "that was the title before");
        g.heard("a", "movie|1", true);
        assert!(look(), "closed");
        // Something plays, on another login: this one was last heard from long ago.
        g.play("a", "movie|1", HERE, 1, false);
        g.state.lock().unwrap().logins.get_mut("a").unwrap().play[0].heard -= HEARD;
        assert!(look() && g.play("a", "movie|2", THERE, 1, false));
    }

    #[test]
    fn a_player_waits_a_moment_for_a_short_request_to_end() {
        let g = quiet();
        let lease = g.background("a", Kind::Look, NOW, |_| Leave::Yes).unwrap();
        std::thread::scope(|s| {
            s.spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                drop(lease);
            });
            let started = Instant::now();
            g.play("a", "movie|1", HERE, 1, false);
            let took = started.elapsed();
            assert!(took >= Duration::from_millis(150) && took < Duration::from_millis(900), "{took:?}");
        });
        let q = quiet();
        let _stuck = q.background("a", Kind::Look, NOW, |_| Leave::Yes).unwrap();
        let started = Instant::now();
        q.play("a", "movie|1", HERE, 1, false);
        assert!(started.elapsed() < CLOSING * 2, "but not for ever");
    }

    #[test]
    fn another_devices_play_ends_background_work() {
        let g = quiet();
        let idle = g.background("a", Kind::Idle, NOW, |_| Leave::Yes).unwrap();
        let look = g.background("b", Kind::Look, NOW, |_| Leave::Yes).unwrap();
        idle.stop.spawn(&mut sleeper()).unwrap();
        assert_eq!(g.held().len(), 2);
        g.away("b", "tv");
        assert!(!idle.ok() && !look.ok(), "fingerprinting rests whatever is watched");
        assert!(!idle.stop.wait(Duration::from_secs(5)));
        drop((idle, look));
        assert!(g.background("b", Kind::Look, NOW, |free| if free { Leave::Yes } else { panic!("no need to ask") }).is_none() && g.in_use("b", true));
        assert!(g.background("a", Kind::Look, NOW, |_| Leave::Yes).is_some(), "another login's details can be read");
        assert!(!g.play("b", "movie|1", HERE, 1, false) && g.held().is_empty(), "a busy login refuses until a takeover");
        g.took_over("b", "tv", "movie|1");
        assert!(g.play("b", "movie|1", HERE, 1, false), "after the takeover the play goes ahead");
        g.state.lock().unwrap().away.insert("a".into(), std::iter::once(("tv".to_string(), Instant::now() - AWAY)).collect());
        g.state.lock().unwrap().away.insert("b".into(), std::iter::once(("tv".to_string(), Instant::now() - AWAY)).collect());
        assert!(g.background("a", Kind::Idle, NOW, |_| Leave::Yes).is_some());
    }

    #[test]
    fn another_devices_details_go_before_fingerprints_here() {
        let g = quiet();
        assert!(g.make_way("a", Kind::Idle), "nothing here");
        let idle = g.background("a", Kind::Idle, NOW, |_| Leave::Yes).unwrap();
        idle.stop.spawn(&mut sleeper()).unwrap();
        assert!(!g.make_way("a", Kind::Idle), "the same is no better");
        std::thread::scope(|s| {
            s.spawn(move || {
                idle.stop.wait(Duration::from_secs(20));
            });
            assert!(g.make_way("a", Kind::Look));
        });
        let look = g.background("a", Kind::Look, NOW, |_| Leave::Yes);
        assert!(look.is_some() && !g.make_way("a", Kind::Look));
        drop(look);
        g.background("a", Kind::Look, NOW, |_| Leave::No);
        drop(g.stream(Some("a"), "movie|1", HERE, 1, false).map(|_s| assert!(!g.make_way("a", Kind::Look), "a player stays")));
    }

    #[test]
    fn someone_of_ours_is_never_taken_for_our_own_last_connection() {
        let g = quiet();
        drop(g.background("a", Kind::Look, NOW, |_| Leave::Yes));
        assert!(g.background("a", Kind::Look, NOW, |_| Leave::Counted).is_some());
        assert!(g.background("a", Kind::Look, NOW, |_| Leave::No).is_none());
    }

    #[test]
    fn a_save_gives_way_to_players_and_not_to_pages() {
        let g = quiet();
        let save = g.background("a", Kind::Save, NOW, |_| Leave::Yes).unwrap();
        assert!(g.background("a", Kind::Look, NOW, |_| Leave::Yes).is_none() && save.ok(), "a page waits its turn");
        assert!(!g.make_way("a", Kind::Look) && save.ok());
        g.away("b", "tv");
        assert!(save.ok(), "another login");
        g.away("a", "tv");
        assert!(!save.ok(), "someone watches on another device");
        drop(save);
        let g = quiet();
        let idle = g.background("a", Kind::Idle, NOW, |_| Leave::Yes).unwrap();
        assert!(g.background("a", Kind::Save, NOW, |_| Leave::Yes).is_none() && !idle.ok(), "fingerprinting leaves at once");
        drop(idle);
        let save = g.background("a", Kind::Save, NOW, |_| Leave::Yes).unwrap();
        g.play("a", "movie|1", HERE, 1, false);
        assert!(!save.ok());
    }

    #[test]
    fn what_closed_is_told_once() {
        let g = quiet();
        drop(g.background("a", Kind::Look, NOW, |_| Leave::Counted));
        assert!(g.closed_since().is_empty(), "it never opened anything");
        drop(g.background("a", Kind::Look, NOW, |_| Leave::Yes));
        let s = g.stream(Some("b"), "movie|1", HERE, 1, false).unwrap();
        s.stop.spawn(&mut sleeper()).unwrap();
        drop(s);
        assert_eq!(g.closed_since().into_iter().map(|c| c.login).collect::<Vec<_>>(), ["a", "b"]);
        assert!(g.closed_since().is_empty() && g.held().is_empty());
    }

    /// A room's channel was kept as a file core had read, and then waited out for as long as a film.
    #[test]
    fn what_closed_is_known_for_what_it_was() {
        let g = quiet();
        drop(g.background("a", Kind::Look, NOW, |_| Leave::Yes));
        let s = g.stream(Some("b"), "live|p|1", HERE, 1, false).unwrap();
        s.stop.spawn(&mut sleeper()).unwrap();
        drop(s);
        let of = |c: Closed| (c.login, c.live, c.read);
        assert_eq!(g.closed_since().into_iter().map(of).collect::<Vec<_>>(), [("a".into(), false, true), ("b".into(), true, false)]);
    }

    #[test]
    fn a_stream_ends_with_its_answer() {
        let g = quiet();
        let s = g.stream(None, "movie|1", HERE, 1, false).unwrap();
        s.stop.spawn(&mut sleeper()).unwrap();
        let stop = s.stop.clone();
        drop(s);
        assert!(stop.child.lock().unwrap().is_none() && g.state.lock().unwrap().streams.is_empty());
    }

    #[test]
    fn several_panes_on_a_login_are_held_and_closed_one_by_one() {
        let g = playing();
        assert!(g.play("a", "movie|1", HERE, 2, true), "first pane looks up its address");
        assert!(g.play("a", "movie|2", HERE, 2, true), "a pane here is not elsewhere");
        let held = g.held();
        assert_eq!(held.len(), 2, "both panes are held");
        assert_ne!(held[0].id, held[1].id);
        assert!(g.background("a", Kind::Look, NOW, |_| Leave::Yes).is_none(), "both panes hold the login");
        g.heard("a", "movie|1", true);
        assert_eq!(g.held().len(), 1, "closing one pane leaves the other");
        assert!(g.background("a", Kind::Look, NOW, |_| Leave::Yes).is_none(), "the other still holds it");
        g.heard("a", "movie|2", true);
        assert!(g.held().is_empty());
        assert!(g.background("a", Kind::Look, NOW, |_| Leave::Yes).is_some(), "closed");
    }

    #[test]
    fn another_device_does_not_look_past_panes_here() {
        let g = playing();
        assert!(g.play("a", "movie|1", HERE, 2, true));
        assert!(!g.play("a", "movie|2", THERE, 2, true), "another device sees a pane here");
        assert_eq!(g.held().len(), 2, "both panes are known");
        g.heard("a", "movie|1", true);
        assert_eq!(g.held().len(), 1, "only our pane closed");
    }

    #[test]
    fn a_duplicate_key_replaces_its_pane_without_a_leak() {
        let g = playing();
        assert!(g.play("a", "movie|1", HERE, 2, true));
        let first = g.state.lock().unwrap().logins.get("a").unwrap().play[0].id;
        assert!(!g.play("a", "movie|1", HERE, 2, true), "the same title may still be streaming");
        assert_eq!(g.held().len(), 1, "one row for one key");
        assert_ne!(g.held()[0].id, first, "the new play replaces the old");
        assert!(g.play("a", "movie|2", HERE, 2, true));
        assert!(!g.play("a", "movie|2", HERE, 2, true));
        assert_eq!(g.held().len(), 2, "and only its own row");
        assert_eq!(g.state.lock().unwrap().logins.get("a").unwrap().play.iter().filter(|p| p.key == "movie|2").count(), 1);
    }

    #[test]
    fn closing_an_unknown_key_changes_nothing() {
        let g = playing();
        assert!(g.play("a", "movie|1", HERE, 2, true));
        let first = g.held()[0].id;
        g.heard("a", "movie|9", true);
        g.heard("b", "movie|1", true);
        let held = g.held();
        assert_eq!(held.len(), 1, "unknown login or key is left alone");
        assert_eq!(held[0].id, first);
        assert_eq!(g.state.lock().unwrap().logins.get("a").unwrap().play.len(), 1);
        g.heard("a", "movie|1", true);
        assert!(g.held().is_empty());
    }

    #[test]
    fn a_new_pane_stops_background_work_and_keeps_the_others() {
        let g = quiet();
        let look = g.background("a", Kind::Look, NOW, |_| Leave::Yes).unwrap();
        look.stop.spawn(&mut sleeper()).unwrap();
        assert!(g.play("a", "movie|1", HERE, 2, true));
        assert!(look.stop.stopped(), "background work yields to a pane");
        assert!(g.play("a", "movie|2", HERE, 2, true));
        let state = g.state.lock().unwrap();
        let keys: Vec<&str> = state.logins.get("a").unwrap().play.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, vec!["movie|1", "movie|2"], "a second pane replaces no other");
    }

    #[test]
    fn five_channels_one_after_another_leave_one_row() {
        let g = playing();
        for n in 1..=5 {
            assert!(g.play("a", &format!("live|{n}"), HERE, 1, false));
        }
        let state = g.state.lock().unwrap();
        let keys: Vec<&str> = state.logins.get("a").unwrap().play.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, vec!["live|5"], "an ordinary play replaces the player's last row");
        drop(state);
        assert_eq!(g.held().len(), 1, "the household sees one channel");
    }

    #[test]
    fn an_ordinary_play_clears_the_panes_before_it() {
        let g = playing();
        assert!(g.play("a", "live|1", HERE, 2, true));
        assert!(g.play("a", "live|2", HERE, 2, true));
        assert_eq!(g.held().len(), 2, "panes stay beside each other");
        assert!(g.play("a", "live|3", HERE, 2, false));
        let state = g.state.lock().unwrap();
        let keys: Vec<&str> = state.logins.get("a").unwrap().play.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, vec!["live|3"], "an ordinary play clears the player's panes");
        drop(state);
        assert_eq!(g.held().len(), 1);
    }

    #[test]
    fn a_beside_stream_clears_only_its_own_pane() {
        let g = quiet();
        assert!(g.play("a", "movie|1", HERE, 2, true));
        assert!(g.play("a", "movie|2", HERE, 2, true));
        let _stream = g.stream(Some("a"), "movie|2", HERE, 2, true).unwrap();
        let state = g.state.lock().unwrap();
        let keys: Vec<&str> = state.logins.get("a").unwrap().play.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, vec!["movie|1"], "the other pane stays");
        drop(state);
        let g = quiet();
        assert!(g.play("a", "movie|1", HERE, 2, true));
        assert!(g.play("a", "movie|2", HERE, 2, true));
        let _stream = g.stream(Some("a"), "movie|2", HERE, 2, false).unwrap();
        assert!(g.state.lock().unwrap().logins.get("a").unwrap().play.is_empty(), "without beside the player's rows go");
    }

    #[test]
    fn core_looks_up_an_address_only_when_the_login_is_free() {
        let g = playing();
        assert!(g.play("a", "ep|1", THERE, 1, false), "another device takes the one stream");
        assert!(!g.play("a", "ep|1", HERE, 1, false), "the same title from this device is refused");
        assert!(g.stream(Some("a"), "ep|1", HERE, 1, false).is_none(), "another device's pane occupies the one stream");
        assert!(g.play("a", "ep|2", THERE, 1, false), "the player there moves on to the next episode");
        assert!(!g.play("a", "ep|3", HERE, 1, false), "another device is still refused");
        g.heard("a", "ep|2", true);
        let s = g.stream(Some("a"), "ep|1", THERE, 1, false).unwrap();
        assert!(s.look, "with the login free the address may be looked up");
        let q = quiet();
        assert!(q.play("a", "ep|1", HERE, 1, false) && q.play("a", "ep|1", HERE, 1, false), "nothing played lately");
    }

    #[test]
    fn a_login_core_holds_or_just_handed_out_is_in_use() {
        let g = quiet();
        assert!(!g.in_use("a", false));
        let lease = g.background("a", Kind::Look, NOW, |_| Leave::Yes);
        assert!(g.in_use("a", false) && !g.in_use("b", false));
        drop(lease);
        assert!(!g.in_use("a", false));
        drop(g.stream(Some("a"), "live|1", HERE, 1, false).map(|s| {
            assert!(g.in_use("a", false));
            s
        }));
        g.play("a", "live|1", HERE, 1, false);
        assert!(g.in_use("a", false), "sent there a moment ago");
        assert!(!g.in_use("a", true), "unless the only player there is asks");
        g.state.lock().unwrap().logins.get_mut("a").unwrap().play[0].at -= HANDED;
        assert!(!g.in_use("a", false), "the account's own count shows it by now");
    }

    #[test]
    fn an_ffmpeg_that_falls_silent_ends() {
        let g = quiet();
        let s = g.stream(None, "movie|1", HERE, 1, false).unwrap();
        let mut c = Command::new("sh");
        c.args(["-c", "echo hi; exec sleep 30"]).stdout(Stdio::piped());
        let out = s.stop.spawn(&mut c).unwrap().unwrap();
        let mut fed = Fed::new(out, s.stop.clone(), Duration::from_millis(300));
        let started = Instant::now();
        let mut text = String::new();
        std::io::Read::read_to_string(&mut fed, &mut text).unwrap();
        assert!(text == "hi\n" && started.elapsed() < Duration::from_secs(5) && s.stop.stopped());
    }

    #[test]
    fn a_program_that_hangs_is_killed() {
        let stop = Stop::default();
        let started = Instant::now();
        assert!(stop.output(&mut sleeper(), Duration::from_millis(100)).is_none());
        assert!(started.elapsed() < Duration::from_secs(5));
        let mut echo = Command::new("echo");
        echo.arg("hi");
        assert_eq!(stop.output(&mut echo, Duration::from_secs(5)).as_deref(), Some(&b"hi\n"[..]));
        // What came before a failure counts for some; what came before it was given up never does.
        let sh = |script: &str| {
            let mut c = Command::new("sh");
            c.args(["-c", script]);
            c
        };
        assert!(stop.output(&mut sh("echo hi; exit 1"), Duration::from_secs(5)).is_none());
        assert_eq!(stop.printed(&mut sh("echo hi; exit 1"), Duration::from_secs(5)).as_deref(), Some(&b"hi\n"[..]));
        assert!(stop.printed(&mut sh("echo hi; exec sleep 30"), Duration::from_millis(200)).is_none());
    }
    /// Two away devices arriving through loopback tunnels are two players, not one.
    #[test]
    fn two_away_devices_on_one_login_keep_both_streams() {
        let g = quiet();
        let phone = Player::Away("phone".into());
        let laptop = Player::Away("laptop".into());
        let one = g.stream(Some("a"), "movie|1", phone.clone(), 2, false).unwrap();
        let two = g.stream(Some("a"), "movie|2", laptop.clone(), 2, false).unwrap();
        assert!(!one.stop.stopped() && !two.stop.stopped(), "capacity for two keeps both away streams");
        let again = g.stream(Some("a"), "movie|1", phone.clone(), 2, false).unwrap();
        assert!(one.stop.stopped() && !two.stop.stopped() && !again.stop.stopped(), "only that away device's own is replaced");
        let g = playing();
        g.play("a", "movie|1", phone, 2, false);
        g.play("a", "movie|2", laptop, 2, false);
        assert_eq!(g.held().len(), 2, "two away devices are two players");
    }

    /// A play on one login leaves streams on other logins alone, even from the same address behind a proxy or NAT.
    #[test]
    fn a_play_on_one_login_leaves_the_same_players_stream_on_another() {
        let g = quiet();
        let first = g.stream(Some("a"), "movie|1", HERE, 1, false).unwrap();
        let second = g.stream(Some("b"), "movie|2", HERE, 1, false).unwrap();
        assert!(!first.stop.stopped() && !second.stop.stopped(), "another login is another account");
        let again = g.stream(Some("a"), "movie|1", HERE, 1, false).unwrap();
        assert!(first.stop.stopped() && !second.stop.stopped() && !again.stop.stopped(), "only that login's own is replaced");
    }

    /// Panes of one player keep their own streams beside each other; a seek replaces only its pane.
    #[test]
    fn two_panes_on_one_player_keep_their_streams_beside() {
        let g = quiet();
        let one = g.stream(Some("a"), "movie|1", HERE, 2, true).unwrap();
        let two = g.stream(Some("a"), "movie|2", HERE, 2, true).unwrap();
        assert!(!one.stop.stopped() && !two.stop.stopped(), "a second pane beside keeps the first");
        let again = g.stream(Some("a"), "movie|2", HERE, 2, true).unwrap();
        assert!(!one.stop.stopped() && two.stop.stopped() && !again.stop.stopped(), "a seek replaces only its own pane");
        let third = g.stream(Some("a"), "movie|3", HERE, 2, false).unwrap();
        assert!(one.stop.stopped() && again.stop.stopped() && !third.stop.stopped(), "without beside the player's panes go");
    }

    #[test]
    fn a_busy_login_refuses_a_stream_unless_the_old_viewer_has_gone() {
        let g = playing();
        assert!(g.play("a", "movie|1", HERE, 1, false));
        assert!(g.stream(Some("a"), "movie|2", THERE, 1, false).is_none(), "a direct player holds the one stream");
        g.heard("a", "movie|1", true);
        let second = g.stream(Some("a"), "movie|1", THERE, 1, false).expect("the old player closed");
        assert!(second.look);
        drop(second);
        let g = playing();
        g.away("a", "tv");
        assert!(g.stream(Some("a"), "movie|1", HERE, 1, false).is_none(), "a remote viewer is counted too");
        g.took_over("a", "tv", "movie|1");
        assert!(g.stream(Some("a"), "movie|1", HERE, 1, false).is_some(), "an explicit takeover frees the login");
        let g = playing();
        assert!(g.play("a", "movie|1", HERE, 2, false));
        g.away("a", "tv");
        assert!(g.stream(Some("a"), "movie|2", THERE, 2, false).is_none(), "a direct player, a remote viewer and a new stream are three");
        let g = quiet();
        assert!(g.play("a", "movie|1", HERE, 2, false));
        assert!(g.stream(Some("a"), "movie|2", THERE, 2, false).is_some(), "two of two allowed: a player and ffmpeg");
    }
    #[test]
    fn a_busy_login_refuses_a_direct_player_and_never_ends_the_other_stream() {
        let g = playing();
        let stream = g.stream(Some("a"), "movie|1", HERE, 1, false).unwrap();
        stream.stop.spawn(&mut sleeper()).unwrap();
        assert!(g.play_checked("a", "movie|2", THERE, 1, false).is_none(), "another device's stream refuses the play");
        assert!(!stream.stop.stopped(), "the other viewer's ffmpeg is not cut off");
        assert!(g.held().iter().all(|h| h.key.as_deref() != Some("movie|2")), "and no row is left for the refused play");
        g.took_over_owned("a", "tv", "movie|1", |by| by == &HERE);
        assert!(stream.stop.stopped() && stream.stop.child.lock().unwrap().is_none(), "the takeover stopped the gate stream");
        assert!(g.play_checked("a", "movie|2", THERE, 1, false).is_some(), "and then admits the new play");
    }

    #[test]
    fn another_players_fresh_direct_row_holds_the_login_until_it_goes_quiet() {
        let g = quiet();
        assert!(g.play("a", "movie|1", HERE, 1, false));
        assert!(!g.play("a", "movie|2", THERE, 1, false), "a fresh direct row holds the one stream even with nothing played lately");
        g.age_play("a", "movie|1", HEARD);
        assert!(g.play("a", "movie|2", THERE, 1, false), "once it went quiet the login is free");
    }

    #[test]
    fn a_stream_and_a_direct_play_are_counted_before_playback_is_wanted() {
        let g = quiet();
        let stream = g.stream(Some("a"), "movie|1", HERE, 1, false).unwrap();
        stream.stop.spawn(&mut sleeper()).unwrap();
        assert!(g.play_checked("a", "movie|2", THERE, 1, false).is_none(), "the running stream holds the login without wanted");
        assert!(!stream.stop.stopped(), "and is not cut off by a refused play");
        assert!(g.stream(Some("a"), "movie|2", Player::Near(None), 1, false).is_none(), "nor does a second stream get it");
        assert!(!stream.stop.stopped());
        drop(stream);
        let g = quiet();
        assert!(g.play_checked("a", "movie|1", HERE, 1, false).is_some());
        assert!(g.play_checked("a", "movie|2", THERE, 1, false).is_none(), "the first direct play holds the login before wanted");
        assert!(g.stream(Some("a"), "movie|2", Player::Near(None), 1, false).is_none(), "a stream is refused too");
    }

    #[test]
    fn each_away_device_occupies_its_own_slot() {
        let g = quiet();
        g.away("a", "tv");
        g.away("a", "phone");
        assert!(g.play_checked("a", "movie|1", HERE, 2, false).is_none(), "two remote viewers fill a two-stream login");
        g.took_over("a", "tv", "movie|1");
        assert!(g.play_checked("a", "movie|1", HERE, 2, false).is_some(), "stopping one leaves one slot free");
        assert!(g.play_checked("a", "movie|2", THERE, 2, false).is_none(), "the remaining away device still holds the other slot");
    }

    #[test]
    fn a_takeover_removes_only_the_named_players_same_key_rows() {
        let g = playing();
        let phone = Player::Away("phone".into());
        let tv = Player::Away("tv".into());
        let key = "movie|1";
        assert_eq!(g.play_checked("a", key, phone.clone(), 2, false), Some(true), "the phone is admitted to look up its address");
        assert_eq!(g.play_checked("a", key, tv.clone(), 2, false), Some(false), "the TV is admitted but another player already streams the key");
        assert_eq!(g.held().iter().filter(|h| h.key.as_deref() == Some(key)).count(), 2, "two players on one key are two rows");
        g.took_over("a", "phone", key);
        let held = g.held();
        assert!(held.iter().any(|h| h.key.as_deref() == Some(key) && h.by == tv), "the other player's same-key row stays");
        assert!(!held.iter().any(|h| h.key.as_deref() == Some(key) && h.by == phone), "the named player's row goes");
    }

    #[test]
    fn a_takeover_stops_only_the_named_players_stream_of_a_key() {
        let g = quiet();
        let phone = Player::Away("phone".into());
        let tv = Player::Away("tv".into());
        let key = "movie|1";
        let one = g.stream(Some("a"), key, phone, 2, false).unwrap();
        let two = g.stream(Some("a"), key, tv, 2, false).unwrap();
        g.took_over("a", "phone", key);
        assert!(one.stop.stopped() && !two.stop.stopped(), "the other player's stream of the same key stays");
    }

    #[test]
    fn a_replaced_local_row_cannot_be_handed_to_the_tv() {
        let g = playing();
        assert!(g.play("a", "film", HERE, 1, false));
        let old = g.local_for_tv("a", "film", 1).unwrap();
        g.play_checked("a", "film", HERE, 1, false).unwrap();
        assert!(g.tv("a", "film", 1, Some(old)).is_none());
        assert!(g.playing_at("a", &HERE));
    }
}
