//! Who is using each playlist login, over every device of the account. The home server keeps the one table; the core
//! inside each app tells it what that app has open, and any device can ask ([`view`], GET /api/logins).
//!
//!  - A linked app's presence (lanpeer.rs) already says what it plays, older apps' too.
//!  - An app's own core says the rest ([`tell`]): background reads, previews, and all of it from away from home. It
//!    sends everything it has open each time, so what is missing has ended and a lost message mends itself.
//!
//! Nothing here holds up a play: the app's core tells from a thread of its own, and with no server to tell, each core
//! goes by what it knows itself (api/gate.rs). Rows name devices, titles and playlists, never a login or an address.

use crate::api::gate::{Kind, GATE};
use crate::{handoff::CastItem, Core};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// A device not heard from for this long has nothing open.
const SILENT: Duration = Duration::from_secs(45);
/// How often an app's core repeats what it has open.
const TELL: Duration = Duration::from_secs(15);
/// How long a paused player keeps others from playing without being asked.
const PAUSED: Duration = Duration::from_secs(15 * 60);
/// The provider is asked for its count at most this often.
const ASK: Duration = Duration::from_secs(10);
/// How long the provider goes on counting a stream that ended, until that has been measured here. On 2026-12-26 a
/// live channel was counted for about 70 s; a background read of a film that ended at 18:58:13 still was at 19:02:09.
const LINGER: Duration = Duration::from_secs(330);
/// A closed stream still counted after this long isn't what is being counted.
const GIVE_UP: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Use {
    Play,
    Preview,
    /// Reading a file's details for a page someone looks at.
    Details,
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
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub detail: String,
    /// Seconds a player has been paused for.
    #[serde(default)]
    pub paused: Option<u64>,
}

#[derive(Clone)]
struct Row {
    device: String,
    name: String,
    open: Open,
    since: Instant,
    heard: Instant,
    paused: Option<Instant>,
}

impl Row {
    fn blocks(&self, now: Instant) -> bool {
        self.open.kind.watched() && self.paused.is_none_or(|at| now.saturating_duration_since(at) < PAUSED)
    }
}

/// A stream of ours that ended, for as long as the provider may still count it.
struct Ended {
    name: String,
    at: Instant,
    held: Duration,
    /// Whether its end was told, not only guessed from silence: then how long it is still counted can be measured.
    told: bool,
}

#[derive(Default)]
struct State {
    /// By login (`provider::source_key`).
    rows: HashMap<String, Vec<Row>>,
    ended: HashMap<String, Ended>,
    /// How long the provider went on counting the last streams that ended here.
    lags: Vec<Duration>,
}

/// The id a row from a device's presence has: its core tells of the same player under the same id.
const PLAYER: &str = "player";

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
            for r in gone {
                self.ended.insert(login.clone(), Ended { name: r.name, at: now, held: now.saturating_duration_since(r.since), told: true });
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
                    r.paused = paused.map(|at| r.paused.map_or(at, |was| was.min(at)));
                    (r.open, r.heard, r.name) = (o, now, name.to_string());
                }
                None => rows.push(Row { device: device.into(), name: name.into(), open: o, since: now, heard: now, paused }),
            }
        }
        self.sweep(now);
    }

    fn sweep(&mut self, now: Instant) {
        for (login, rows) in self.rows.iter_mut() {
            let mut gone = Vec::new();
            rows.retain(|r| {
                let heard = now.saturating_duration_since(r.heard) < SILENT;
                if !heard {
                    gone.push(r.clone());
                }
                heard
            });
            for r in gone {
                self.ended.insert(login.clone(), Ended { name: r.name, at: r.heard, held: r.heard.saturating_duration_since(r.since), told: false });
            }
        }
        self.rows.retain(|_, rows| !rows.is_empty());
        self.ended.retain(|_, e| now.saturating_duration_since(e.at) < GIVE_UP);
    }

    /// Whether a device other than `but` uses `login` in a way background work must leave alone.
    fn used_by_others(&self, login: &str, but: &str, now: Instant) -> bool {
        self.rows.get(login).into_iter().flatten().any(|r| r.device != but && (!r.open.kind.watched() || r.blocks(now)))
    }

    /// Logins someone other than `but` is watching on.
    fn watched(&self, but: Option<&str>, now: Instant) -> Vec<String> {
        self.rows
            .iter()
            .filter(|(_, rows)| rows.iter().any(|r| Some(r.device.as_str()) != but && r.blocks(now)))
            .map(|(login, _)| login.clone())
            .collect()
    }

    fn linger(&self) -> Duration {
        self.lags.iter().max().map_or(LINGER, |d| (*d * 6 / 5).clamp(Duration::from_secs(30), GIVE_UP))
    }

    fn measured(&mut self, lag: Duration) {
        self.lags.push(lag);
        if self.lags.len() > 8 {
            self.lags.remove(0);
        }
    }
}

/// What the provider's count means. `ours`: how many of its streams may be ours now. `new`: this core has only just
/// started, and hasn't heard from every device yet.
fn verdict(ours: usize, just_ended: bool, counted: Option<usize>, new: bool) -> &'static str {
    match counted {
        None if ours > 0 => "ours",
        None => "unknown",
        Some(0) if ours == 0 => "free",
        Some(n) if n > ours + usize::from(just_ended) && new => if ours > 0 { "ours" } else { "unknown" },
        Some(n) if n > ours + usize::from(just_ended) => "others",
        Some(_) if ours > 0 => "ours",
        Some(_) => "ended",
    }
}

#[derive(Default)]
pub struct Logins {
    state: Mutex<State>,
    /// Goes up when something was opened or closed in this core, or its player moved on.
    news: Mutex<u64>,
    changed: Condvar,
}

/// When this core started, near enough.
static STARTED: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
static LOGINS: std::sync::LazyLock<Logins> = std::sync::LazyLock::new(Logins::default);

/// Something here was opened, closed, or paused: the server is told without waiting for the next turn. Never waits.
pub(crate) fn news() {
    *LOGINS.news.lock().unwrap() += 1;
    LOGINS.changed.notify_all();
}

/// Starts this core's part: an app's core tells the server, the server watches what it is told.
pub fn start(core: &Arc<Core>) {
    std::sync::LazyLock::force(&STARTED);
    if !core.link.in_app() {
        let weak = Arc::downgrade(core);
        core.lan.on_presence(move |device, p| {
            if let Some(core) = weak.upgrade() {
                heard(&core, device, p);
            }
        });
    }
    let core = core.clone();
    let _ = std::thread::Builder::new().name("core-logins".into()).spawn(move || {
        if core.link.in_app() {
            tell(&core)
        } else {
            watch(&core)
        }
    });
}

fn clip(s: &str, most: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(most).collect()
}

/// What a presence says is open: a player with one of the account's playlists' titles.
fn player(p: &Value) -> Option<Open> {
    let item: CastItem = serde_json::from_value(p["item"].clone()).ok()?;
    item.media_key()?;
    let text = |k: &str| p[k].as_str().unwrap_or("").to_string();
    Some(Open {
        id: PLAYER.into(),
        kind: Use::Play,
        title: if text("title").is_empty() { item.title } else { text("title") },
        playlist: item.playlist,
        detail: text("detail"),
        paused: (p["playing"] == false).then_some(0),
    })
}

/// What this app's player has open, as (playlist, media key).
fn playing_here() -> Option<(String, String)> {
    let item: CastItem = serde_json::from_value(crate::lanpeer::local_presence()["item"].clone()).ok()?;
    let key = item.media_key()?;
    Some((item.playlist, key))
}

/// A linked device's presence, on the server.
fn heard(core: &Core, device: &str, p: &Value) {
    let open = player(p).and_then(|o| Some((core.api.login_of_playlist(core, &o.playlist)?, tidy(o))));
    let name = clip(p["name"].as_str().unwrap_or("Device"), 60);
    LOGINS.state.lock().unwrap().set(device, &name, open.into_iter().collect(), |id| id == PLAYER, Instant::now());
    give_way();
}

fn tidy(o: Open) -> Open {
    Open { id: clip(&o.id, 40), title: clip(&o.title, 120), detail: clip(&o.detail, 120), ..o }
}

/// The server's own background work leaves the logins someone watches on.
fn give_way() {
    let watched = LOGINS.state.lock().unwrap().watched(None, Instant::now());
    for login in watched {
        GATE.away(&login);
    }
}

/// POST /api/logins/use on the server: {device, name, open: [..]}, everything that device has open. The answer says on
/// which playlists someone else is watching, so its background work leaves them.
pub fn used(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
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
    if core.link.in_app() {
        return (404, json!({ "error": "only a server keeps this" }));
    }
    let device = clip(&told.device, 80);
    let playlists: Vec<String> = told.open.iter().map(|o| o.playlist.clone()).collect();
    let watching = told.open.iter().any(|o| o.kind.watched());
    let open = told.open.into_iter().filter_map(|o| Some((core.api.login_of_playlist(core, &o.playlist)?, tidy(o)))).collect();
    let now = Instant::now();
    let watched = {
        let mut state = LOGINS.state.lock().unwrap();
        state.set(&device, &clip(&told.name, 60), open, |_| true, now);
        state.watched(Some(&device), now)
    };
    if watching {
        crate::skips::note_device();
    }
    give_way();
    let here = GATE.held().into_iter().filter(|h| h.kind.watched()).map(|h| h.login);
    let watched: Vec<String> = watched.into_iter().chain(here).collect();
    let leave: Vec<String> = playlists
        .into_iter()
        .filter(|uid| core.api.login_of_playlist(core, uid).is_some_and(|l| watched.contains(&l)))
        .collect();
    (200, json!({ "leave": leave }))
}

/// The server's own background work: whether no other device is on `login`.
pub fn free_of_others(login: &str) -> bool {
    let mut state = LOGINS.state.lock().unwrap();
    let now = Instant::now();
    state.sweep(now);
    !state.used_by_others(login, "", now)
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
    let Some(login) = core.api.login_of_playlist(core, &c.playlist).filter(|_| !core.link.in_app()) else {
        return (404, json!({ "error": "no such playlist here" }));
    };
    let device = clip(&c.device, 80);
    let kind = if c.kind == Use::Details { Kind::Look } else { Kind::Idle };
    let just_ended = {
        let mut state = LOGINS.state.lock().unwrap();
        let now = Instant::now();
        state.sweep(now);
        if state.used_by_others(&login, &device, now) {
            return (200, json!({ "leave": false }));
        }
        // Put down first, checked second: the server's own work looks here after taking its place in the gate.
        let open = Open { id: CLAIM.into(), kind: c.kind, playlist: c.playlist, title: String::new(), detail: String::new(), paused: None };
        let rows = state.rows.entry(login.clone()).or_default();
        // Its last file may have closed a moment ago, before it said so.
        let its_own = rows.iter().any(|r| r.device == device);
        rows.retain(|r| r.device != device || r.open.id != CLAIM);
        rows.push(Row { device: device.clone(), name: clip(&c.name, 60), open, since: now, heard: now, paused: None });
        its_own || state.ended.get(&login).is_some_and(|e| now.saturating_duration_since(e.at) < state.linger())
    };
    let free = || match core.provider.count(&login, ASK) {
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

/// An app's core, before background work on `login`: does the home server let it? None: there is none to ask.
pub(crate) fn claim(core: &Core, login: &str, kind: Kind) -> Option<bool> {
    let (device, _) = core.link.identity()?;
    let kind = if kind == Kind::Look { Use::Details } else { Use::Idle };
    let playlist = core.api.playlist_of_login(core, login)?;
    let v = post(core, "claim", &json!({ "device": device, "name": core.link.name(), "playlist": playlist, "kind": kind }), Duration::from_secs(4))?;
    v["leave"].as_bool()
}

/// What a file is, from the home server, which reads it once for every device. None: it doesn't know, or not soon.
pub fn details(core: &Core, key: &str) -> Option<Value> {
    let v = ask(core, |base| AGENT.get(&format!("{base}/api/probe?k={}", crate::search::enc(key))), None, Duration::from_secs(8))?;
    v["duration"].is_number().then_some(v)
}

/// Everything this core has open, as (login, what). In an app its player's own word comes first: the gate only knows
/// that a player was sent somewhere, not that it closed.
fn here(core: &Core) -> Vec<(String, Open)> {
    let playing = core.link.in_app().then(|| player(&crate::lanpeer::local_presence())).flatten();
    let mut out: Vec<(String, Open)> = Vec::new();
    if let Some(o) = playing {
        if let Some(login) = core.api.login_of_playlist(core, &o.playlist) {
            out.push((login, tidy(o)));
        }
    }
    for h in GATE.held() {
        let shown = |(l, o): &(String, Open)| *l == h.login && o.id == PLAYER;
        if h.kind.watched() && (out.iter().any(shown) || (core.link.in_app() && h.since.elapsed() > SILENT)) {
            continue;
        }
        let Some(playlist) = core.api.playlist_of_login(core, &h.login) else { continue };
        // A live channel the player doesn't own up to is a preview.
        let kind = if core.link.in_app() && h.live && h.kind == Use::Play { Use::Preview } else { h.kind };
        out.push((h.login, Open { id: format!("core-{}", h.id), kind, playlist, title: String::new(), detail: String::new(), paused: None }));
    }
    out
}

/// The account's home server: its addresses, with its secret. Never a helper, and the same one from every device.
fn server(core: &Core) -> Option<(String, Vec<String>)> {
    let mut all: Vec<_> = core.link.server_records().into_iter().filter(|r| !r.helper && !r.secret.is_empty()).collect();
    all.sort_by(|a, b| (&a.name, &a.secret).cmp(&(&b.name, &b.secret)));
    let r = all.into_iter().next()?;
    Some((r.secret, r.near.into_iter().chain(r.far).collect()))
}

/// Whether the account's home server answers, as of a minute ago at most. It then does the background reading for every
/// device, and shares what it finds.
pub fn served(core: &Core) -> bool {
    static SEEN: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap();
    if let Some((at, up)) = *seen {
        if at.elapsed() < Duration::from_secs(60) {
            return up;
        }
    }
    let agent = ureq::AgentBuilder::new().redirects(0).timeout_connect(Duration::from_millis(1500)).timeout(Duration::from_secs(4)).build();
    let up = server(core).is_some_and(|(_, bases)| {
        bases.iter().any(|b| {
            let health = agent.get(&format!("{b}/health")).call().ok().and_then(|r| r.into_json::<Value>().ok());
            health.is_some_and(|h| h["core"] == true)
        })
    });
    *seen = Some((Instant::now(), up));
    up
}

static AGENT: std::sync::LazyLock<ureq::Agent> =
    std::sync::LazyLock::new(|| ureq::AgentBuilder::new().redirects(0).timeout_connect(Duration::from_millis(1500)).build());

/// One request to the server, at the first of its addresses that answers; that one is asked first the next time. When
/// none does, nobody waits for it again for half a minute.
fn ask(core: &Core, request: impl Fn(&str) -> ureq::Request, body: Option<&Value>, within: Duration) -> Option<Value> {
    static LAST: Mutex<String> = Mutex::new(String::new());
    static AWAY: Mutex<Option<Instant>> = Mutex::new(None);
    if AWAY.lock().unwrap().is_some_and(|at| at.elapsed() < Duration::from_secs(30)) {
        return None;
    }
    let (secret, mut bases) = server(core)?;
    let last = LAST.lock().unwrap().clone();
    bases.sort_by_key(|b| *b != last);
    for base in bases {
        let r = request(&base).timeout(within).set("Authorization", &format!("Bearer {secret}"));
        let r = match body {
            Some(v) => r.send_string(&v.to_string()),
            None => r.call(),
        };
        match r {
            Ok(r) => {
                *LAST.lock().unwrap() = base;
                return r.into_json().ok();
            }
            // It answered, but not with that (an older server, or it can't say): its other addresses won't either.
            Err(ureq::Error::Status(..)) => return None,
            Err(ureq::Error::Transport(t)) if !matches!(t.kind(), ureq::ErrorKind::ConnectionFailed | ureq::ErrorKind::Dns) => return None,
            Err(_) => {}
        }
    }
    *AWAY.lock().unwrap() = Some(Instant::now());
    None
}

fn post(core: &Core, what: &str, body: &Value, within: Duration) -> Option<Value> {
    ask(core, |base| AGENT.post(&format!("{base}/api/logins/{what}")), Some(body), within)
}

fn get(core: &Core, within: Duration) -> Option<Value> {
    ask(core, |base| AGENT.get(&format!("{base}/api/logins")), None, within)
}

/// An app's core: tells the server what is open here when that changes, and again while anything is.
fn tell(core: &Core) {
    let (mut seen, mut told, mut at, mut paused) = (0, Vec::<Open>::new(), Instant::now(), None::<Instant>);
    let mut rest = Duration::ZERO;
    let mut player = None::<(String, String)>;
    loop {
        {
            let n = LOGINS.news.lock().unwrap();
            let wait = if rest.is_zero() { TELL } else { rest };
            // With nobody to tell, news doesn't shorten the rest.
            let quiet = |n: &mut u64| !rest.is_zero() || *n == seen;
            seen = *LOGINS.changed.wait_timeout_while(n, wait, quiet).unwrap().0;
        }
        rest = Duration::ZERO;
        // The player closed what it had: the gate only knew that it was sent there.
        let now = playing_here();
        if let Some((playlist, key)) = player.filter(|was| Some(was) != now.as_ref()) {
            if let Some(login) = core.api.login_of_playlist(core, &playlist) {
                GATE.heard(&login, &key, true);
            }
        }
        player = now;
        let mut open: Vec<Open> = here(core).into_iter().map(|(_, o)| o).collect();
        match open.iter_mut().find(|o| o.id == PLAYER) {
            Some(o) if o.paused.is_some() => o.paused = Some(paused.get_or_insert_with(Instant::now).elapsed().as_secs()),
            _ => paused = None,
        }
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
            rest = Duration::from_secs(30);
            told.clear();
            continue;
        };
        for uid in answer["leave"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if let Some(login) = core.api.login_of_playlist(core, uid) {
                GATE.away(&login);
            }
        }
        told = open;
    }
}

/// The server: how long does the provider go on counting a stream of ours after it ended? Written to the log, and used
/// to tell "just ended" from "someone else".
fn watch(core: &Core) {
    loop {
        std::thread::sleep(ASK);
        for (login, at, held) in GATE.closed_since() {
            LOGINS.state.lock().unwrap().ended.insert(login, Ended { name: core.link.name(), at, held, told: true });
        }
        let now = Instant::now();
        let ended: Vec<_> = {
            let mut state = LOGINS.state.lock().unwrap();
            state.sweep(now);
            state.ended.iter().filter(|(_, e)| e.told).map(|(l, e)| (l.clone(), e.at, e.held, e.name.clone())).collect()
        };
        give_way();
        for (login, at, held, name) in ended {
            let opened = GATE.held().iter().any(|h| h.login == login) || LOGINS.state.lock().unwrap().rows.contains_key(&login);
            let playlist = core.provider.name_of(&login);
            let forget = || {
                let mut state = LOGINS.state.lock().unwrap();
                if state.ended.get(&login).is_some_and(|e| e.at == at) {
                    state.ended.remove(&login);
                }
            };
            if opened {
                // Another stream of ours: the count says nothing about this one any more.
                LOGINS.state.lock().unwrap().ended.entry(login).and_modify(|e| e.told = false);
                continue;
            }
            if core.provider.count(&login, Duration::ZERO) == Some(0) {
                let lag = at.elapsed();
                eprintln!("logins ({playlist}): a stream on {name}, open {} s, was counted for {} s after it closed", held.as_secs(), lag.as_secs());
                LOGINS.state.lock().unwrap().measured(lag);
                forget();
            } else if at.elapsed() > GIVE_UP - ASK * 2 {
                eprintln!("logins ({playlist}): still counted {} s after {name} closed its stream; not ours", at.elapsed().as_secs());
                forget();
            }
        }
    }
}

/// GET /api/logins: who is on each of the account's playlists. An app's core passes on the server's answer; with none,
/// it says what it knows itself (`"server": false`).
pub fn view(core: &Core) -> Value {
    if core.link.in_app() {
        if let Some(v) = get(core, Duration::from_secs(4)).filter(|v| v["logins"].is_array()) {
            return v;
        }
    }
    let now = Instant::now();
    let own = here(core);
    let me = core.link.identity().map(|(id, _)| id).unwrap_or_default();
    let near = core.lan.linked();
    let mut state = LOGINS.state.lock().unwrap();
    state.sweep(now);
    let linger = state.linger();
    let new = STARTED.elapsed() < SILENT;
    let logins: Vec<Value> = core
        .provider
        .logins()
        .into_iter()
        .map(|(login, name, playlists)| {
            let mut ours: Vec<Value> = Vec::new();
            for r in state.rows.get(&login).into_iter().flatten() {
                ours.push(json!({ "device": r.device, "name": r.name, "kind": r.open.kind, "title": r.open.title, "detail": r.open.detail,
                    "seconds": now.saturating_duration_since(r.since).as_secs(), "paused": r.paused.is_some(), "blocks": r.blocks(now),
                    "near": near.contains(&r.device) }));
            }
            for (_, o) in own.iter().filter(|(l, _)| *l == login) {
                // A browser playing through this server isn't a device of the account.
                let name = if o.kind.watched() && !core.link.in_app() { "A web player".into() } else { core.link.name() };
                ours.push(json!({ "device": me, "name": name, "kind": o.kind, "title": o.title, "detail": o.detail, "seconds": 0,
                    "paused": o.paused.is_some(), "blocks": o.kind.watched(), "near": true }));
            }
            let (streams, allowed, age) = core.provider.last_count(&login);
            let just_ended = state.ended.get(&login).filter(|e| now.saturating_duration_since(e.at) < linger);
            json!({
                "playlists": playlists, "name": name, "ours": ours, "allowed": allowed, "streams": streams, "asked": age,
                "ended": just_ended.map(|e| json!({ "name": e.name, "seconds": now.saturating_duration_since(e.at).as_secs() })),
                "verdict": verdict(ours.len(), just_ended.is_some(), streams, new),
            })
        })
        .collect();
    drop(state);
    core.provider.count_soon(ASK);
    json!({ "server": !core.link.in_app(), "logins": logins })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(id: &str, kind: Use, title: &str) -> (String, Open) {
        ("a".into(), Open { id: id.into(), kind, playlist: "p".into(), title: title.into(), detail: String::new(), paused: None })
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
        assert!(s.ended["a"].told);
        s.sweep(t + SILENT);
        assert_eq!(names(&s), ["tv Play X"], "the phone went quiet");
        assert!(!s.ended["a"].told && s.ended["a"].at == t, "its end is only a guess");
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
    fn background_work_is_in_nobodys_way() {
        let (mut s, t) = (State::default(), Instant::now());
        s.set("tv", "TV", vec![open("core-1", Use::Idle, ""), open("core-2", Use::Details, "")], |_| true, t);
        assert!(s.watched(None, t).is_empty());
    }

    #[test]
    fn what_the_providers_count_means() {
        assert_eq!(verdict(0, false, Some(0), false), "free");
        assert_eq!(verdict(0, true, Some(0), false), "free", "already counted out");
        assert_eq!(verdict(1, false, Some(0), false), "ours", "paused, or not counted yet");
        assert_eq!(verdict(1, false, Some(1), false), "ours");
        assert_eq!(verdict(0, true, Some(1), false), "ended");
        assert_eq!(verdict(0, false, Some(1), false), "others");
        assert_eq!(verdict(1, false, Some(2), false), "others", "ours and one more");
        assert_eq!(verdict(1, true, Some(2), false), "ours");
        assert_eq!(verdict(0, false, None, false), "unknown");
        assert_eq!(verdict(1, false, None, false), "ours");
        assert_eq!(verdict(0, false, Some(1), true), "unknown", "just started: nobody has told it yet");
        assert_eq!(verdict(1, false, Some(2), true), "ours");
        assert_eq!(verdict(0, false, Some(0), true), "free");
    }

    #[test]
    fn how_long_an_ended_stream_counts_is_learnt() {
        let mut s = State::default();
        assert_eq!(s.linger(), LINGER);
        s.measured(Duration::from_secs(100));
        s.measured(Duration::from_secs(50));
        assert_eq!(s.linger(), Duration::from_secs(120));
        for _ in 0..8 {
            s.measured(Duration::from_secs(1));
        }
        assert_eq!(s.linger(), Duration::from_secs(30));
    }

    #[test]
    fn older_apps_presence_is_understood() {
        let p = json!({ "device": "tv", "name": "Living room TV", "title": "X", "detail": "S1 · E2", "kind": "episode", "playing": true,
            "item": { "kind": "episode", "playlist": "p1", "id": "7", "series": "3", "title": "X", "positionMs": 1, "durationMs": 2 } });
        let o = player(&p).unwrap();
        assert_eq!((o.playlist.as_str(), o.title.as_str(), o.detail.as_str(), o.paused), ("p1", "X", "S1 · E2", None));
        assert!(player(&json!({ "device": "tv", "remote": true })).is_none(), "nothing playing");
        assert!(player(&json!({ "title": "A recording", "kind": "recording" })).is_none(), "not from a playlist");
    }
}
