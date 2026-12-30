//! What Live TV's pages show, a small answer for each, so an app never holds every stream to draw a few rows:
//!
//!  - `GET /api/live/tv`: the viewer's channels (or their country's main ones), films, news and the like, with what is
//!    on each; pictures for those programmes; last night's to catch up on; the 24/7 channels;
//!  - `GET /api/live/now`: what the player offers to go to: games on now and the viewer's channels, only what a card
//!    of each needs;
//!  - `GET /api/live/channels?region=`: a country's channels, one row each, as its line-up orders them;
//!  - `GET /api/live/channel?key=` (or `?stream=`, one of its streams): one channel's streams, regional versions and
//!    sisters;
//!  - `GET /api/live/streams?k=a,b`: what is known of those streams, for a list to choose from;
//!  - `POST /api/live/seen`: what a stream turned out to be when it was played, or that it wouldn't open;
//!  - `GET /api/live/categories`: the provider's categories, for the parental controls;
//!  - `POST /api/live/mytv`: the viewer's own channels, in their order;
//!  - `past|playlist|stream|start ms|minutes`: where a past programme plays from.
//!
//! What's on for sport is [`super::whats_on`], the guide's grid [`super::live`].
use super::*;
use crate::messages;
use jasktv_engine::live::{
    channels::{sharpness, Channels, LiveChannel},
    classify::{region_label, Genre},
    events::{date, days, DAY, HOUR, MINUTE},
    find::Programme,
    names,
};
use jasktv_engine::matching::fold_superscripts;
use regex_lite::Regex;

macro_rules! rx {
    ($name:ident, $pattern:expr) => {
        fn $name() -> &'static Regex {
            static CELL: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
            CELL.get_or_init(|| Regex::new($pattern).expect("pattern"))
        }
    };
}

/// The TV page's last answer on disk.
const VIEW: &str = "live/tv";
/// How long the TV page's answer stands. What's on now is the app's to work out from the times in it.
const FRESH: Duration = Duration::from_secs(5 * 60);

/// The TV page's last answer, and what it was made from.
#[derive(Default)]
pub(super) struct Pages {
    tv: Mutex<Option<(TvFrom, Instant, Arc<Value>)>>,
    /// By stream. Read from its file the first time it's wanted.
    seen: Mutex<Option<HashMap<String, Seen>>>,
}

/// What a stream was the last time this device played it: a provider's names often promise more.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Seen {
    /// It opened, the last time.
    ok: bool,
    /// The picture as the player names it, "FHD HDR". Empty until it has once played.
    badge: String,
    /// Kilobits a second, 0 when not measured.
    kbps: u32,
    at: i64,
    /// Why there was nothing to see: "clip", "still", "black", "nothing", or empty.
    why: String,
    /// How often it had a picture and how often not, each worth less as it ages ([`HALF`]).
    good: f32,
    bad: f32,
    /// Minutes watched, and how often it stopped for more to arrive meanwhile. They fade the same way.
    mins: f32,
    stalls: f32,
    /// What it's made of, as a look read it (live_made.rs): "hevc eac3".
    made: String,
    /// When it last wouldn't play on this device, though nothing said it was empty, and whether that was the stream's
    /// kind: then only playing here clears it, not that it's sent or plays elsewhere. The other devices aren't told: they
    /// may well play it.
    failed: i64,
    cant: bool,
    /// What the provider called it then. An event stream is named anew for each game, and what it was for the last one
    /// says nothing of whether this one is on.
    name: String,
    /// It has another name now.
    #[serde(skip)]
    renamed: bool,
}

/// In this long what a stream did counts half: one that was dead last month gets another chance.
const HALF: f32 = (10 * 24 * HOUR) as f32;

impl Seen {
    fn faded(&self, now: i64) -> Seen {
        let f = 0.5f32.powf((now - self.at).max(0) as f32 / HALF);
        Seen { good: self.good * f, bad: self.bad * f, mins: self.mins * f, stalls: self.stalls * f, ..self.clone() }
    }
}

/// How well a stream, or a provider's group of them, has done.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
enum Record {
    Good,
    Unknown,
    Poor,
}

/// Twice is a record; once is chance.
fn record(good: f32, bad: f32) -> Record {
    let (all, score) = (good + bad, (good + 1.0) / (good + bad + 2.0));
    if all >= 2.4 && score >= 0.7 { Record::Good } else if all >= 1.5 && score <= 0.35 { Record::Poor } else { Record::Unknown }
}

impl Seen {
    /// When it was last looked at, or tried here.
    fn last(&self) -> i64 {
        self.at.max(self.failed)
    }

    /// Whether it had a picture the last time, and one this device can play.
    fn works(&self, now: i64) -> bool {
        self.ok && !self.foreign(now) && self.failed <= self.at
    }

    /// Whether it's of a kind this device can't play.
    fn foreign(&self, now: i64) -> bool {
        self.cant && self.failed > now - LEARNT
    }

    /// As it is for this device: one that is on and wouldn't play here only didn't open.
    fn here(&self, now: i64) -> Seen {
        let at = if self.why.is_empty() { self.last() } else { self.at };
        Seen { ok: self.works(now), at, ..self.clone() }
    }

    /// Whether both are of one game, as far as is known. A channel has no such name.
    fn same_game(&self, other: &Seen) -> bool {
        self.name == other.name || self.name.is_empty() || other.name.is_empty()
    }

    /// Whether it may be opened without a look: it had a picture today, or nearly always has. `slot`: what the provider
    /// calls it now, for an event stream. That one's past says nothing of the game it's for now.
    fn proven(&self, now: i64, slot: &str) -> bool {
        let today = self.at > now - DEAD;
        self.works(now) && if slot.is_empty() && self.name.is_empty() { today || self.record(now) == Record::Good } else { today && self.name == slot }
    }

    /// A stream that keeps stopping is a poor one, though it has a picture.
    fn stops(&self, now: i64) -> bool {
        let s = self.faded(now);
        s.mins >= 4.0 && s.stalls / s.mins > 0.3
    }

    fn record(&self, now: i64) -> Record {
        let s = self.faded(now);
        if self.stops(now) { Record::Poor } else { record(s.good, s.bad) }
    }

    /// How sharp it was, by what the player said of it, as [`names::Normalized::quality`] counts it.
    fn sharp(&self) -> Option<u32> {
        let first = self.badge.split(' ').next()?;
        [("8K", 500), ("4K", 400), ("FHD", 300), ("HD", 200), ("SD", 100)].into_iter().find(|b| b.0 == first).map(|b| b.1)
    }
}

/// How long one with nothing on it is taken to stay so: a game's length.
const DEAD: i64 = 3 * HOUR;
/// How long after a game's start a stream of it may still begin: found empty before that, it's looked at again soon.
const LATE: i64 = 30 * MINUTE;

/// How long a stream that wouldn't open is tried after the others. Providers mend them, so not for long.
const TROUBLE: i64 = 2 * HOUR;

/// How many streams are remembered; the ones played longest ago go first.
const SEEN: usize = 600;

#[cfg(test)]
thread_local! { static SHARPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// Test count of remembered stream sharpness reads since the last call.
#[cfg(test)]
fn take_sharp_calls() -> usize { SHARPS.with(|c| c.replace(0)) }

/// Adds what one play found. One that didn't open keeps what it was when it did.
fn note(all: &mut HashMap<String, Seen>, key: &str, new: Seen) {
    let old = all.remove(key).unwrap_or_default();
    let ago = new.at - old.at;
    let old = old.faded(new.at);
    // Looked at every few minutes, a stream with nothing on all evening is still only one that had nothing on once.
    let still = !old.ok && !new.ok && old.name == new.name && ago < DEAD;
    let game = old.same_game(&new);
    let kept = Seen {
        badge: if new.badge.is_empty() { old.badge } else { new.badge },
        // Halfway to the new one each time, so one bad evening isn't all that's known.
        kbps: if new.kbps == 0 { old.kbps } else if old.kbps == 0 { new.kbps } else { (old.kbps + new.kbps) / 2 },
        good: old.good + new.good,
        bad: if still { old.bad.max(new.bad) } else { old.bad + new.bad },
        // That it wouldn't open now doesn't undo why.
        why: if still && new.why.is_empty() && ago < super::live_look::LOOKED { old.why } else { new.why },
        mins: old.mins + new.mins,
        stalls: old.stalls + new.stalls,
        made: if game && new.made.is_empty() { old.made } else { new.made },
        failed: if game { old.failed.max(new.failed) } else { new.failed },
        cant: (game && old.cant) || new.cant,
        ..new
    };
    while all.len() >= SEEN {
        let Some(oldest) = all.iter().min_by_key(|(_, s)| s.last()).map(|(k, _)| k.clone()) else { break };
        all.remove(&oldest);
    }
    all.insert(key.to_string(), kept);
}

impl Pages {
    fn with_seen<T>(&self, core: &Core, f: impl FnOnce(&mut HashMap<String, Seen>) -> T) -> T {
        let mut held = self.seen.lock().unwrap();
        f(held.get_or_insert_with(|| {
            let saved = std::fs::read(seen_file(core)).ok();
            saved.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
        }))
    }
}

/// The streams that wouldn't open here a short while ago.
fn trouble(core: &Core) -> HashSet<String> {
    let now = now_ms();
    core.api.live_pages.with_seen(core, |all| all.iter().filter(|(_, s)| !s.works(now) && s.last() > now - TROUBLE).map(|(k, _)| k.clone()).collect())
}

/// How long what a stream turned out to be says something of the others in its group.
const LEARNT: i64 = 14 * 24 * HOUR;

/// What looking at them and playing them has taught of the provider's streams. It names a stream for a game whether or not
/// anything is on it: one group's ("NBA PASS") may be a clip of nothing night after night where another's has every game.
#[derive(Default)]
pub(super) struct Learnt {
    now: i64,
    trouble: HashSet<String>,
    seen: HashMap<String, Seen>,
    /// What a group's streams did, together.
    groups: HashMap<String, (f32, f32)>,
    /// The group of each event stream, when there's anything to say of one.
    of: HashMap<String, String>,
    /// What the names say of the copies of the channels anything is known of ([`names::Normalized::quality`]).
    named: HashMap<String, u32>,
}

/// What is known of single streams, for a channel's.
fn known(core: &Core) -> Learnt {
    let now = now_ms();
    let seen = core.api.live_pages.with_seen(core, |all| all.iter().filter(|(_, s)| s.last() > now - LEARNT).map(|(k, s)| (k.clone(), s.here(now))).collect());
    Learnt { now, trouble: trouble(core), seen, ..Default::default() }
}

pub(super) fn learnt(core: &Core) -> Learnt {
    let mut l = known(core);
    if l.seen.is_empty() {
        return l;
    }
    if let Some(all) = core.api.whats_on.channels() {
        l.learn(all.slots.iter().map(|s| (s.id.as_str(), &*s.category, s.name.as_str())));
        for c in all.channels.iter().filter(|c| c.copies.iter().any(|k| l.seen.contains_key(k))) {
            l.named.extend(c.copies.iter().cloned().zip(c.qualities.iter().copied()));
        }
    }
    l
}

impl Learnt {
    fn learn<'a>(&mut self, slots: impl Iterator<Item = (&'a str, &'a str, &'a str)>) {
        for (id, group, name) in slots {
            if let Some(seen) = self.seen.get_mut(id) {
                seen.renamed = !seen.name.is_empty() && seen.name != name;
                if seen.renamed {
                    self.trouble.remove(id);
                }
                let s = seen.faded(self.now);
                let n = self.groups.entry(group.to_string()).or_default();
                // However often one had nothing, it's one of them.
                *n = (n.0 + s.good, n.1 + s.bad.min(1.0));
            }
            self.of.insert(id.to_string(), group.to_string());
        }
        if self.groups.is_empty() {
            self.of.clear();
        }
    }

    /// What's known of how it is now. One with nothing on it stays so for the length of a game, unless it's seen again:
    /// once another of the game's is found to be on, it isn't looked at any more. `start`: the game's.
    fn fresh(&self, key: &str, start: i64) -> Option<&Seen> {
        let long = |s: &Seen| if s.ok || s.why.is_empty() || s.at < start + LATE { super::live_look::LOOKED } else { DEAD };
        self.seen.get(key).filter(|s| !s.renamed && s.at > self.now - long(s))
    }

    /// Where a stream comes among a way's: one that wouldn't open or had nothing on just now last, then a poor one or one
    /// without sound, then one that had nothing on the last time, whenever that was, or that this device can't play. How
    /// often it had nothing on before doesn't count against one that was found to be on just now, nor does what it was
    /// for another game.
    fn stream(&self, key: &str) -> u8 {
        if self.trouble.contains(key) {
            return 3;
        }
        let Some(s) = self.seen.get(key) else { return 0 };
        let record = s.record(self.now);
        let poor = if self.fresh(key, 0).is_some_and(|s| s.ok) { s.stops(self.now) } else { record == Record::Poor };
        let empty = !s.ok && !s.why.is_empty() && record != Record::Good;
        if poor || (!s.renamed && s.made.ends_with(" none")) {
            2
        } else if !s.renamed && (empty || s.foreign(self.now)) {
            1
        } else {
            0
        }
    }

    /// As sharp as it was when it played: its name often says more, or nothing.
    fn sharp(&self, key: &str, named: u32) -> u32 {
        #[cfg(test)]
        SHARPS.with(|c| c.set(c.get() + 1));
        self.seen.get(key).and_then(Seen::sharp).unwrap_or(named)
    }

    /// Where a channel's stream comes among its copies: by what it did, then how sharp it is, and of two alike the one
    /// that is known to play. `first`: the viewer's own choice, before all that do.
    fn place(&self, key: &str, named: u32, first: bool) -> (u8, bool, (bool, std::cmp::Reverse<u32>), bool) {
        let works = self.seen.get(key).is_some_and(|s| s.ok && !s.renamed);
        (self.stream(key), !first, sharpness(self.sharp(key, named)), !works)
    }

    /// 0 for a way that has something on or whose group keeps doing well, 2 for one whose group doesn't, 3 when none of
    /// its own streams has anything on.
    fn rank(&self, copies: &[&str], start: i64) -> u8 {
        if copies.is_empty() {
            return 1;
        }
        if copies.iter().any(|k| self.fresh(k, start).is_some_and(|s| s.ok)) {
            return 0;
        }
        if copies.iter().all(|k| self.trouble.contains(*k)) {
            return 3;
        }
        if copies.iter().all(|k| self.seen.get(*k).is_some_and(|s| !s.renamed && s.foreign(self.now))) {
            return 2;
        }
        let groups: HashSet<&String> = copies.iter().filter_map(|k| self.of.get(*k)).collect();
        let (good, bad) = if groups.is_empty() {
            copies.iter().filter_map(|k| self.seen.get(*k)).map(|s| s.faded(self.now)).fold((0.0, 0.0), |a, s| (a.0 + s.good, a.1 + s.bad))
        } else {
            groups.iter().filter_map(|g| self.groups.get(*g)).fold((0.0, 0.0), |a, n| (a.0 + n.0, a.1 + n.1))
        };
        match record(good, bad) { Record::Good => 0, Record::Unknown => 1, Record::Poor => 2 }
    }

    /// Puts a game's ways in the order to try them, and each way's streams: as they were, but for what's been learnt. A way
    /// says whether it was found to have something on (`checked`); one that only wouldn't open, as while the provider is
    /// busy, wasn't.
    pub(super) fn order(&self, listing: &mut Value) {
        let start = listing["start"].as_i64().unwrap_or(0);
        let Some(ways) = listing.get_mut("ways").and_then(Value::as_array_mut) else { return };
        if self.seen.is_empty() {
            return;
        }
        for way in ways.iter_mut() {
            let Some(copies) = way.get_mut("copies").and_then(Value::as_array_mut) else { continue };
            // A channel's as on its own page; a game's own streams as they were found, but for those with trouble.
            let named = |k: &Value| k.as_str().and_then(|k| self.named.get(k).copied());
            if copies.iter().all(|k| named(k).is_some()) {
                copies.sort_by_key(|k| self.place(k.as_str().unwrap_or(""), named(k).unwrap_or(0), false));
            } else {
                copies.sort_by_key(|k| k.as_str().map_or(0, |k| self.stream(k)));
            }
            let keys: Vec<&str> = copies.iter().filter_map(Value::as_str).collect();
            let on = keys.iter().any(|k| self.fresh(k, start).is_some_and(|s| s.ok));
            let off = !keys.is_empty() && keys.iter().all(|k| self.fresh(k, start).is_some_and(|s| !s.ok && !s.why.is_empty()));
            if on || off {
                way["checked"] = json!(on);
            }
        }
        ways.sort_by_key(|w| (w["when"] == "replay", self.rank(&copies(w), start)));
    }
}

fn copies(way: &Value) -> Vec<&str> {
    way["copies"].as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

/// The streams of the games on now, the best first, for [`super::live_look::tour`]: a few of each way.
pub(super) fn on_now(listings: &Value) -> Vec<Vec<String>> {
    let games = listings.as_array().into_iter().flatten().filter(|l| l["on"] == true && l["finished"] != true);
    games
        .map(|l| {
            let ways = l["ways"].as_array().into_iter().flatten().filter(|w| w["when"] == "now" && w["stations"].as_array().is_none_or(Vec::is_empty));
            ways.flat_map(|w| copies(w).into_iter().take(2)).take(8).map(str::to_string).collect()
        })
        .collect()
}

/// What a look at a stream, or a play of it, said a short while ago. That it wouldn't open says nothing.
pub(super) fn looked(core: &Core, key: &str) -> Option<bool> {
    let now = now_ms();
    let from = now - super::live_look::LOOKED;
    core.api.live_pages.with_seen(core, |all| all.get(key).filter(|s| s.at > from && (s.ok || !s.why.is_empty())).map(|s| s.works(now)))
}

/// Whether nothing says yet which of a game's streams has it on.
pub(super) fn unknown(core: &Core, game: &[String]) -> bool {
    let mut any = false;
    for key in game {
        match looked(core, key) {
            Some(true) => return false,
            Some(false) => {}
            None => any = true,
        }
    }
    any
}

/// Whether a stream may be opened without a look ([`Seen::proven`]).
pub(super) fn proven(core: &Core, key: &str) -> bool {
    let now = now_ms();
    let slot = slot_name(core, key);
    core.api.live_pages.with_seen(core, |all| all.get(key).is_some_and(|s| s.proven(now, &slot)))
}

/// Keeps what a look found, and what the stream is made of when it read that.
pub(super) fn found(core: &Core, key: &str, found: super::live_look::Found, made: &str) {
    let Some(why) = found.why() else { return };
    let kbps = if let super::live_look::Found::On(k) = found { k } else { 0 };
    keep(core, key, json!({ "key": key, "ok": why.is_empty(), "why": why, "kbps": kbps, "looked": true, "made": made }));
}

/// Keeps that a stream wouldn't open: it's tried after the others for a while.
pub(super) fn wouldnt_open(core: &Core, key: &str) {
    keep(core, key, json!({ "key": key, "ok": false }));
}

/// What the provider calls an event stream now. Empty: it isn't one.
fn slot_name(core: &Core, key: &str) -> String {
    core.api.whats_on.channels().and_then(|all| all.slots.iter().find(|s| s.id == key).map(|s| s.name.clone())).unwrap_or_default()
}

fn seen_file(core: &Core) -> PathBuf {
    core.api.dir.join("live").join("seen.json")
}

/// What the account's other devices found, once a minute while someone looks at Live TV, from the home server.
pub(super) fn follow(core: &Core) {
    static ASKED: Mutex<Option<Instant>> = Mutex::new(None);
    if !core.link.in_app() {
        return;
    }
    {
        let mut at = ASKED.lock().unwrap();
        if at.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
            return;
        }
        *at = Some(Instant::now());
    }
    let Some(core) = core.api.core() else { return };
    std::thread::spawn(move || {
        let Some(got) = crate::logins::fetch(&core, "/api/live/seen", Duration::from_secs(5)) else { return };
        let Ok(theirs) = serde_json::from_slice::<HashMap<String, Seen>>(&got.body) else { return };
        core.api.live_pages.with_seen(&core, |all| {
            for (key, new) in theirs {
                // It has counted what this device told it, so its record takes this one's place.
                if all.get(&key).is_none_or(|had| had.at < new.at) {
                    let had = all.remove(&key).unwrap_or_default();
                    note(all, &key, had.told(new));
                }
            }
        });
    });
}

impl Seen {
    /// The home server's record of it in place of this one, but for what only this device knows.
    fn told(self, new: Seen) -> Seen {
        let game = self.same_game(&new);
        Seen {
            badge: if new.badge.is_empty() { self.badge } else { new.badge },
            kbps: if new.kbps == 0 { self.kbps } else { new.kbps },
            made: if game && new.made.is_empty() { self.made } else { new.made },
            failed: if game { self.failed } else { 0 },
            cant: game && self.cant,
            ..new
        }
    }

    /// As the other devices are told it.
    fn shared(&self) -> Seen {
        Seen { failed: 0, cant: false, ..self.clone() }
    }
}

/// `{key, ok, badge, kbps}`, from the player. Without one it's asked what's known (`GET`): each stream's, by its key.
pub(super) fn saw(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
    if body.is_none_or(<[u8]>::is_empty) {
        let from = now_ms() - LEARNT;
        return (200, core.api.live_pages.with_seen(core, |all| all.iter().filter(|(_, s)| s.at > from).map(|(k, s)| (k.clone(), json!(s.shared()))).collect::<serde_json::Map<_, _>>().into()));
    }
    let mut asked = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).unwrap_or(Value::Null);
    let Some(key) = asked["key"].as_str().filter(|k| k.contains('|') && k.len() < 200) else {
        return (400, json!({ "error": "expected {key, ok, badge, kbps}" }));
    };
    let key = key.to_string();
    // The player got a 404: the provider's, or core's word that nothing is on (live_look::empty). Either may only be the
    // answer to a login that is still busy, so all it says is that it wouldn't open.
    if asked["why"] == "nothing" {
        asked["why"] = json!("");
    }
    keep(core, &key, asked);
    (200, json!({ "ok": true }))
}

/// `mins` and `stalls`: of a stream that goes on playing, since it was last said.
fn keep(core: &Core, key: &str, mut asked: Value) {
    let ok = asked["ok"] == true;
    let count = |k: &str| asked[k].as_f64().unwrap_or(0.0).clamp(0.0, 600.0) as f32;
    let why: String = asked["why"].as_str().unwrap_or("").chars().take(12).collect();
    // It wouldn't play, and nothing says that it's the stream: this device keeps that to itself.
    if !ok && matches!(why.as_str(), "" | "unplayable") {
        let name = slot_name(core, key);
        core.api.live_pages.with_seen(core, |all| {
            couldnt(all, key, name, !why.is_empty(), now_ms());
            save_seen(core, all);
        });
        return;
    }
    let here = asked["elsewhere"] != true;
    // Watched on for minutes says the most; that something is sent says less than a picture does.
    let looked = asked["looked"] == true;
    let good = if !ok { 0.0 } else if count("mins") >= 2.0 { 1.5 } else if count("mins") > 0.0 { 0.0 } else if looked { 0.4 } else { 1.0 };
    let bad = if ok { 0.0 } else { 1.0 };
    let new = Seen {
        ok,
        badge: asked["badge"].as_str().unwrap_or("").chars().take(16).collect(),
        kbps: asked["kbps"].as_u64().unwrap_or(0).min(1_000_000) as u32,
        at: now_ms(),
        why,
        good,
        bad,
        mins: count("mins"),
        stalls: count("stalls"),
        made: asked["made"].as_str().unwrap_or("").chars().take(16).collect(),
        failed: 0,
        cant: false,
        name: slot_name(core, key),
        renamed: false,
    };
    core.api.live_pages.with_seen(core, |all| {
        note(all, key, new);
        if let Some(s) = all.get_mut(key).filter(|_| ok && here && !looked) {
            (s.failed, s.cant) = (0, false);
        }
        save_seen(core, all);
    });
    // The home server tells the other devices.
    if let Some(core) = core.api.core().filter(|c| c.link.in_app()) {
        asked["elsewhere"] = json!(true);
        std::thread::spawn(move || crate::logins::tell_seen(&core, &asked));
    }
}

/// Notes that this device couldn't play a stream. `sure`: its player said the stream is of a kind it can't play, or it
/// was sent and never began; otherwise it may have been the connection. `name`: what the provider calls it now.
fn couldnt(all: &mut HashMap<String, Seen>, key: &str, name: String, sure: bool, now: i64) {
    let mut had = all.remove(key).unwrap_or_default();
    if !had.same_game(&Seen { name: name.clone(), ..Default::default() }) {
        // What was found of the game before isn't said of this one.
        (had.ok, had.cant) = (false, false);
        had.why.clear();
    }
    let name = if name.is_empty() { had.name.clone() } else { name };
    note(all, key, Seen { failed: now, cant: had.cant || sure, name, ..had });
}

fn save_seen(core: &Core, all: &HashMap<String, Seen>) {
    let path = seen_file(core);
    let _ = std::fs::create_dir_all(core.api.dir.join("live"));
    if let Ok(bytes) = serde_json::to_vec(all) {
        let _ = crate::cache::atomic_write(&path, &bytes);
    }
}

#[derive(PartialEq)]
struct TvFrom {
    made: u64,
    regions: Vec<String>,
    mine: Vec<String>,
    /// The catalogue its pictures are from.
    index: usize,
}

// ---- Channels as cards -------------------------------------------------------------------------------------------

/// The channels, their guides and the time: what a card is made from.
struct Shown<'a> {
    all: &'a Channels,
    stations: &'a [live::Stations],
    now: i64,
    /// What is known of the streams: which to try last, and how sharp they were.
    learnt: Learnt,
}

impl<'a> Shown<'a> {
    /// The line-up's name for the version it shows ("BBC One", not "BBC One London"), else the channel's own.
    fn name(&self, i: usize) -> &'a str {
        match self.all.lineup.place(i) {
            Some((_, e, true)) => e.name,
            _ => &self.all.channels[i].name,
        }
    }

    /// A regional version of a channel that is shown in its place.
    fn version(&self, i: usize) -> bool {
        self.all.lineup.place(i).is_some_and(|p| !p.2)
    }

    /// Its programmes from an hour ago.
    fn programmes(&self, i: usize) -> &'a [Programme] { self.programmes_since(i, HOUR) }

    /// From `back` ago, from the first guide with anything still to come. The version shown for the
    /// rest may have none where another does.
    fn programmes_since(&self, i: usize, back: i64) -> &'a [Programme] {
        let others = self.all.lineup.place(i).filter(|p| p.2 && !self.all.channels[i].key.contains(":call:"));
        let others = others.map_or(&[][..], |p| &p.1.channels[1..]);
        std::iter::once(&i)
            .chain(others.iter().take(8))
            .flat_map(|&c| &self.all.channels[c].guides)
            .filter_map(|g| self.stations.iter().find_map(|s| s.schedules.get(g)))
            .find(|l| l.last().is_some_and(|p| p.1 > self.now))
            .map_or(&[], |l| &l[l.partition_point(|p| p.1 <= self.now - back)..])
    }

    fn showing(&self, i: usize) -> Option<&'a Programme> {
        self.programmes(i).iter().find(|p| p.0 <= self.now && p.1 > self.now)
    }

    /// Its streams in the order to try them, the viewer's own choice first. The order key is computed once per copy,
    /// not on every comparison.
    fn ordered_streams(&self, i: usize, first: Option<&str>) -> Vec<(&'a str, u32)> {
        let c = &self.all.channels[i];
        let mut out: Vec<(&str, u32)> = c.copies.iter().map(String::as_str).zip(c.qualities.iter().copied()).collect();
        out.sort_by_cached_key(|(k, q)| self.learnt.place(k, *q, Some(*k) == first));
        out
    }

    /// Its streams in the order to try them, the viewer's own choice first, with how sharp each was.
    fn streams(&self, i: usize, first: Option<&str>) -> Vec<(&'a str, u32)> {
        self.ordered_streams(i, first).into_iter().map(|(k, q)| (k, self.learnt.sharp(k, q))).collect()
    }

    /// The first six stream keys to try: they need the order but not each stream's sharpness.
    fn keys(&self, i: usize, first: Option<&str>) -> Vec<&'a str> {
        self.ordered_streams(i, first).into_iter().take(6).map(|(k, _)| k).collect()
    }

    fn logo(&self, i: usize) -> Option<&'a str> {
        self.all.channels[i].logo.as_deref()
    }

    /// A channel with its programmes over the next hours, ready to draw and to play.
    fn card(&self, i: usize, first: Option<&str>) -> Value {
        let c = &self.all.channels[i];
        let on: Vec<_> = self.programmes(i).iter().take_while(|p| p.0 < self.now + 7 * HOUR).collect();
        let keys = self.keys(i, first);
        json!({
            "key": c.key, "name": self.name(i), "region": c.region, "logo": self.logo(i), "archive": c.archive,
            "keys": keys, "on": on,
        })
    }

    /// Where a channel comes among its country's: by line-up, then what there is most to show of.
    fn rank(&self, i: usize) -> (usize, bool, bool, String) {
        let place = self.all.lineup.place(i).map_or(usize::MAX, |p| p.0);
        (place, self.logo(i).is_none(), self.showing(i).is_none(), self.name(i).to_lowercase())
    }
}

/// The countries whose channels come first: those the viewer picked, else those most of the channels are from.
fn homes(core: &Core, all: &Channels) -> Vec<String> {
    let picked = whats_on::regions(core);
    if !picked.is_empty() {
        return picked;
    }
    let mut n: Vec<(&str, usize)> = all.regions().into_iter().filter(|(r, _)| r.len() == 2).collect();
    n.sort_by_key(|(r, k)| (std::cmp::Reverse(*k), *r));
    n.into_iter().take(3).map(|(r, _)| r.to_string()).collect()
}

/// The viewer's channels: My TV in its order, then those starred in the guide. With the stream each was saved by.
fn mine(core: &Core, all: &Channels) -> Vec<(usize, String)> {
    let mut asked: Vec<(i64, String)> =
        saved(core).into_iter().map(|s| (s.value["i"].as_i64().unwrap_or(i64::MAX - 1), s.stream)).collect();
    asked.extend(core.link.synced(|s| {
        let starred = s.shared.iter().filter(|((kind, _), v)| kind == "cm" && v["f"] == true);
        starred.map(|((_, key), _)| (i64::MAX, key.clone())).collect::<Vec<_>>()
    }));
    asked.sort();
    let wanted: HashSet<&str> = asked.iter().map(|a| a.1.as_str()).collect();
    let mut of: HashMap<&str, usize> = HashMap::new();
    if !wanted.is_empty() {
        for (i, c) in all.channels.iter().enumerate() {
            of.extend(c.copies.iter().filter(|k| wanted.contains(k.as_str())).map(|k| (k.as_str(), i)));
        }
    }
    let mut seen = HashSet::new();
    asked.iter().filter_map(|(_, k)| Some((*of.get(k.as_str())?, k.clone()))).filter(|(i, _)| seen.insert(*i)).collect()
}

// ---- The guide's rows --------------------------------------------------------------------------------------------

/// What each stream is, for the guide to group its rows by: a place in the list of (country, kind). Streams in none
/// are divider rows and what the viewer hid.
pub(super) fn groups(all: &Channels) -> (Vec<(String, &'static str)>, HashMap<&str, usize>) {
    let mut names: Vec<(String, &'static str)> = Vec::new();
    let mut at: HashMap<(&str, &'static str), usize> = HashMap::new();
    let mut of = HashMap::new();
    let mut place = |region, kind: &'static str| {
        *at.entry((region, kind)).or_insert_with(|| {
            names.push((String::from(region), kind));
            names.len() - 1
        })
    };
    for c in &all.channels {
        let n = place(&c.region, genre_word(c.genre));
        of.extend(c.copies.iter().map(|k| (k.as_str(), n)));
    }
    for s in &all.slots {
        of.insert(s.id.as_str(), place(&s.region, "sports"));
    }
    for (list, kind) in [(&all.loops, "loop"), (&all.radio, "music")] {
        for c in list {
            let n = place(&c.region, kind);
            of.extend(c.copies.iter().map(|k| (k.as_str(), n)));
        }
    }
    (names, of)
}

fn genre_word(g: Genre) -> &'static str {
    match g {
        Genre::News => "news",
        Genre::Sports => "sports",
        Genre::Entertainment => "entertainment",
        Genre::Movies => "movies",
        Genre::Kids => "kids",
        Genre::Documentary => "documentary",
        Genre::Music => "music",
        Genre::Lifestyle => "lifestyle",
        Genre::Local => "local",
        Genre::Religious => "religious",
        Genre::Other => "other",
    }
}

// ---- All channels ------------------------------------------------------------------------------------------------

/// One All channels card: its name, logo, genre, how many streams it has, what is on now and the first streams to try.
fn listed_card(shown: &Shown, i: usize) -> Value {
    let c = &shown.all.channels[i];
    let place = shown.all.lineup.place(i);
    let streams = match place {
        Some((_, e, _)) => e.channels.iter().map(|&v| shown.all.channels[v].copies.len()).sum(),
        None => c.copies.len(),
    };
    let keys = shown.keys(i, None);
    json!({
        "key": c.key, "name": shown.name(i), "logo": shown.logo(i), "genre": genre_word(c.genre),
        "main": place.is_some_and(|p| p.1.main), "streams": streams, "keys": keys, "now": shown.showing(i),
    })
}

/// One country's channels (the viewer's first, unless asked for another), what is on each now, and the countries
/// there are.
pub(super) fn channels(core: &Core, region: Option<&String>) -> Value {
    let (stations, guide_loading) = core.api.live.stations(core);
    let Some(all) = core.api.whats_on.channels() else { return json!({"loading": true}) };
    // Asked with channels here too: they are sorted again when a playlist is turned off.
    if core.api.whats_on.sorting(core) && all.channels.is_empty() { return json!({"loading": true}); }
    let shown = Shown { all: &all, stations: &stations, now: now_ms(), learnt: known(core) };
    let homes = homes(core, &all);
    // Channels of no country, as the free ones are, have the page to themselves when there are no others.
    let most = || all.regions().into_iter().max_by_key(|(r, n)| (*n, std::cmp::Reverse(*r))).map(|(r, _)| r.to_string());
    let region = region.cloned().or_else(|| homes.first().cloned()).or_else(most).unwrap_or_default();
    let mut list: Vec<_> = (0..all.channels.len())
        .filter(|&i| *all.channels[i].region == *region && !shown.version(i) && all.channels[i].side_feed.is_none())
        .map(|i| (shown.rank(i), i))
        .collect();
    list.sort();
    let cards: Vec<Value> = list.iter().map(|&(_, i)| listed_card(&shown, i)).collect();
    let mut countries: Vec<(&str, usize)> = all.regions().into_iter().filter(|(r, _)| !r.is_empty()).collect();
    countries.sort_by_key(|(r, n)| (homes.iter().position(|h| h == r).unwrap_or(homes.len()), std::cmp::Reverse(*n), *r));
    let mine: Vec<Value> = mine(core, &all)
        .into_iter()
        .map(|(i, _)| json!({"key": all.channels[i].key, "name": shown.name(i), "logo": shown.logo(i)}))
        .collect();
    json!({
        "region": region, "cards": cards, "mine": mine, "homes": homes.len(), "guide_loading": guide_loading,
        "countries": countries.iter().map(|(r, _)| json!({"code": r, "name": region_label(r)})).collect::<Vec<_>>(),
    })
}

/// How well the best channel's name fits, as [`find`] says it, without its guides: a look at the names alone.
pub(super) fn fit(core: &Core, q: &jasktv_engine::search::Query) -> i32 {
    let Some(all) = core.api.whats_on.channels() else { return 0 };
    best_name(&all, q)
}

fn best_name(all: &Channels, q: &jasktv_engine::search::Query) -> i32 {
    all.channels.iter().enumerate().filter(|(_, c)| c.side_feed.is_none()).filter_map(|(i, c)| {
        let shown = match all.lineup.place(i) { Some((_, _, false)) => return None, Some((_, e, true)) => e.name, None => &c.name };
        q.score(shown, None).max(if *shown == *c.name { None } else { q.score(&c.name, None) })
    }).max().unwrap_or(0)
}

/// Channels by name, and those with a programme of that name on now, the viewer's countries' first. And how well the best
/// name fits. None until the list is sorted, which this starts.
pub(super) fn find(core: &Core, q: &jasktv_engine::search::Query, guess: bool, most: usize) -> (Vec<Value>, i32) {
    let (stations, _) = core.api.live.stations(core);
    let Some(all) = core.api.whats_on.channels() else { return (Vec::new(), 0) };
    let shown = Shown { all: &all, stations: &stations, now: now_ms(), learnt: known(core) };
    find_in(&shown, &homes(core, &all), q, guess, most)
}

fn find_in(shown: &Shown, homes: &[String], q: &jasktv_engine::search::Query, guess: bool, most: usize) -> (Vec<Value>, i32) {
    let all = shown.all;
    let look = |close: bool| -> Vec<(i32, i32, usize)> {
        (0..all.channels.len()).filter(|&i| !shown.version(i) && all.channels[i].side_feed.is_none()).filter_map(|i| {
            let c = &all.channels[i];
            let fit = if close { q.close(shown.name(i), None) } else { q.score(shown.name(i), None).max(q.score(&c.name, None)) };
            // Named for what it is before what happens to be on it.
            let on = if close || fit.is_some() { None } else { shown.showing(i).and_then(|p| q.score(&p.2, None)).map(|n| n - 30) };
            let score = fit.or(on)?;
            let home = homes.iter().position(|h| **h == *c.region).map_or(0, |n| 24 - 4 * n.min(3) as i32);
            let main = all.lineup.place(i).map_or(0, |p| if p.1.main { 10 } else { 6 });
            Some((score + home + main + if shown.logo(i).is_some() { 3 } else { 0 }, fit.unwrap_or(0), i))
        }).collect()
    };
    let mut found = look(false);
    if found.is_empty() && guess { found = look(true); }
    found.sort_by_key(|(score, _, i)| (std::cmp::Reverse(*score), shown.name(*i).len(), *i));
    let fit = found.iter().map(|f| f.1).max().unwrap_or(0);
    // The same channel under one name in one country once.
    let mut told = HashSet::new();
    let cards = found.iter().filter(|(_, _, i)| told.insert((shown.name(*i).to_lowercase(), all.channels[*i].region.to_string()))).take(most).map(|(_, _, i)| {
        let mut card = shown.card(*i, None);
        card["on"] = json!(shown.showing(*i));
        card["country"] = json!(region_label(&all.channels[*i].region));
        card
    }).collect();
    (cards, fit)
}

/// Everything of one channel: its streams, its regional versions', the same channel's in other countries, and its
/// sisters ("CNN International" beside "CNN").
/// By its own key, or by one of its streams.
pub(super) fn channel(core: &Core, key: Option<&String>, stream: Option<&String>) -> Option<Value> {
    follow(core);
    let (stations, _) = core.api.live.stations(core);
    let all = core.api.whats_on.channels()?;
    let shown = Shown { all: &all, stations: &stations, now: now_ms(), learnt: known(core) };
    let at = all.channels.iter().position(|c| Some(&c.key) == key || stream.is_some_and(|s| c.copies.contains(s)))?;
    let name = shown.name(at);
    let homes = homes(core, &all);
    let versions = all.lineup.place(at).filter(|p| p.2).map_or(&[][..], |p| &p.1.channels[1..]);
    let mut abroad: Vec<usize> = (0..all.channels.len())
        .filter(|&i| i != at && all.channels[i].region != all.channels[at].region && !shown.version(i))
        .filter(|&i| shown.name(i).eq_ignore_ascii_case(name))
        .collect();
    abroad.sort_by_key(|&i| homes.iter().position(|r| **r == *all.channels[i].region).unwrap_or(homes.len()));
    let mut places: HashSet<&str> = abroad.iter().map(|&i| &*all.channels[i].region).collect();
    places.insert(&all.channels[at].region);
    let streams: Vec<Value> = std::iter::once(&at)
        .chain(versions)
        .chain(&abroad)
        .flat_map(|&i| shown.streams(i, None).into_iter().map(move |s| (i, s)))
        .take(200)
        .map(|(i, (stream, quality))| {
            let c = &all.channels[i];
            let version = versions.contains(&i).then_some(&c.name);
            json!({"key": stream, "quality": quality, "region": c.region, "service": c.service, "version": version})
        })
        .collect();
    let streams = with_seen(core, streams);
    let word = |n: &str| names::words(n).split_whitespace().next().unwrap_or("").to_string();
    let first = word(name);
    let mut told = HashSet::from([name.to_lowercase()]);
    let sisters: Vec<Value> = (0..all.channels.len())
        .filter(|&i| all.channels[i].region == all.channels[at].region && all.channels[i].genre == all.channels[at].genre)
        .filter(|&i| first.len() > 2 && !shown.version(i) && word(shown.name(i)) == first)
        .filter(|&i| told.insert(shown.name(i).to_lowercase()))
        .take(6)
        .map(|i| json!({"key": all.channels[i].key, "name": shown.name(i)}))
        .collect();
    let mut card = shown.card(at, None);
    // A recorded channel can be gone back in while it plays: what was on before.
    if all.channels[at].archive.is_some() {
        card["earlier"] = json!(shown.programmes_since(at, 5 * HOUR).iter().filter(|p| p.1 <= shown.now).collect::<Vec<_>>());
    }
    card["streams"] = json!(streams);
    card["countries"] = json!(places.len());
    card["sisters"] = json!(sisters);
    Some(card)
}

/// Each stream with what it was when it was last played here.
fn with_seen(core: &Core, mut streams: Vec<Value>) -> Vec<Value> {
    core.api.live_pages.with_seen(core, |all| {
        for x in &mut streams {
            let seen = x["key"].as_str().and_then(|k| all.get(k)).map(|s| (json!(s), s.works(now_ms())));
            if let Some((mut seen, works)) = seen {
                seen["ok"] = json!(works);
                x["seen"] = seen;
            }
        }
    });
    streams
}

/// What is known of some streams (`a,b`), in the order asked: a channel's, or an event's own, whose name says what is on
/// it. One that isn't in the playlist any more has only its key.
pub(super) fn streams(core: &Core, keys: Option<&String>) -> Value {
    let asked: Vec<&str> = keys.map_or("", String::as_str).split(',').filter(|k| !k.is_empty()).take(200).collect();
    let mut known: HashMap<&str, Value> = HashMap::new();
    if let Some(all) = core.api.whats_on.channels() {
        let wanted: HashSet<&str> = asked.iter().copied().collect();
        for c in &all.channels {
            for (key, quality) in c.copies.iter().zip(&c.qualities) {
                if let Some(&key) = wanted.get(key.as_str()) {
                    known.insert(key, json!({"key": key, "quality": quality, "region": c.region, "service": c.service}));
                }
            }
        }
        for s in &all.slots {
            if let Some(&key) = wanted.get(s.id.as_str()) {
                let name = fold_superscripts(&s.name);
                known.insert(key, json!({"key": key, "quality": s.quality, "region": s.region, "name": name.trim()}));
            }
        }
    }
    let list = asked.iter().map(|k| known.remove(k).unwrap_or_else(|| json!({ "key": k }))).collect();
    json!({ "streams": with_seen(core, list) })
}

// ---- The TV page: pictures, last night and the 24/7 channels -----------------------------------------------------
/// Hours from UTC in a country's evening, near enough to say what was on last night (summer time not counted).
fn region_hours(region: &str) -> f64 {
    match region {
        "GB" | "IE" | "PT" => 0.0,
        "US" | "CA" => -5.0,
        "BR" => -3.0,
        "AU" => 10.0,
        "NZ" => 12.0,
        "IN" => 5.5,
        "PK" => 5.0,
        "GR" | "RO" | "FI" | "ZA" => 2.0,
        "TR" => 3.0,
        _ => 1.0,
    }
}

rx!(title_year, r"\((19\d\d|20\d\d)\)");
rx!(title_lead, r"(?i)^\s*(film|movie|live|new)\s*:\s*");
rx!(title_tags, r"(?i)\s*(\((19|20)\d\d\)|\[[^\]]*\]|\(new\)|\bnew$)\s*");

/// A guide's title without what isn't the title: "Film: Heat (1995)" is "Heat", 1995.
fn bare_title(title: &str) -> (String, Option<i64>) {
    let plain = fold_superscripts(title);
    let year = title_year().captures(&plain).and_then(|m| m[1].parse().ok());
    let bare = title_lead().replace(&plain, "");
    (title_tags().replace_all(&bare, " ").trim().to_string(), year)
}

/// A programme's picture and rating, from the viewer's own catalogue.
type Art = (Option<Value>, Option<Value>);

/// What the catalogue knows of some titles, as films and as shows. A title two films share says nothing without its year.
fn look_up<'t>(index: Option<&Index>, titles: impl Iterator<Item = &'t str>) -> HashMap<&'t str, Art> {
    let Some(index) = index else { return HashMap::new() };
    let titles: HashSet<&str> = titles.collect();
    let find = |show: bool, words: &str, year: Option<i64>| {
        let mut all = index.named(show, words);
        let (i, have) = match year {
            Some(y) => all.into_iter().find(|(i, _)| i.year.is_some_and(|x| (x - y).abs() <= 1))?,
            None if all.len() == 1 => all.remove(0),
            None => return None,
        };
        Some(json!({
            "id": i.tmdb, "title": i.title, "year": i.year, "poster": i.poster, "backdrop": i.backdrop, "rating": i.rating,
            "have": have,
        }))
    };
    titles
        .into_iter()
        .filter_map(|t| {
            let (bare, year) = bare_title(t);
            let words = names::words(&bare);
            if words.len() <= 2 {
                return None;
            }
            let (film, show) = (find(false, &words, year), find(true, &words, year));
            (film.is_some() || show.is_some()).then_some((t, (film, show)))
        })
        .collect()
}

/// A programme this long may be a film; a shorter one isn't.
const FILM: i64 = 70 * MINUTE;
/// The most channels one of the TV page's lists has.
const LIST: usize = 40;
/// With fewer channels of their own than this, the viewer sees their country's main ones too.
const FEW: usize = 6;

pub(super) fn tv(core: &Core) -> Value {
    follow(core);
    let (stations, guide_loading) = core.api.live.stations(core);
    let Some(all) = core.api.whats_on.channels() else {
        // The channels are sorted a few seconds after a start: until then, the page as it last was.
        let mut last = core.api.views.get(VIEW).unwrap_or_else(|| json!({}));
        last["loading"] = json!(true);
        return last;
    };
    // Asked with channels here too: they are sorted again when a playlist is turned off.
    if core.api.whats_on.sorting(core) && all.channels.is_empty() { return json!({"loading": true}); }
    let index = core.api.index();
    let mine = mine(core, &all);
    let from = TvFrom {
        made: core.api.whats_on.made(),
        regions: homes(core, &all),
        mine: mine.iter().map(|m| m.1.clone()).collect(),
        index: index.as_ref().map_or(0, |i| Arc::as_ptr(i) as usize),
    };
    let mut held = core.api.live_pages.tv.lock().unwrap();
    if let Some((f, at, v)) = held.as_ref() {
        if *f == from && at.elapsed() < FRESH && !guide_loading {
            return (**v).clone();
        }
    }
    let shown = Shown { all: &all, stations: &stations, now: now_ms(), learnt: known(core) };
    let mut v = tv_page(&shown, &from.regions, &mine, index.as_deref());
    // After a start the guide takes longer to read than the channels: the last answer's programmes until it has.
    if guide_loading && stations.iter().all(|s| s.schedules.is_empty()) {
        if let Some(last) = core.api.views.get(VIEW).filter(|last| same_channels(last, &v)) {
            v = last;
        }
    }
    v["guide_loading"] = json!(guide_loading);
    if !guide_loading {
        core.api.views.put(VIEW, &v);
    }
    *held = Some((from, Instant::now(), Arc::new(v.clone())));
    v
}

/// Whether two answers are of the same countries and lead with the same channels: else the older one would undo a
/// change the viewer has just made.
fn same_channels(a: &Value, b: &Value) -> bool {
    let names = |v: &Value| -> Vec<Value> {
        let lists = [&v["lead"], &v["main"]].into_iter().filter_map(Value::as_array).flatten();
        lists.filter_map(Value::as_u64).map(|i| v["cards"][i as usize]["name"].clone()).collect()
    };
    a["regions"] == b["regions"] && a["mine"] == b["mine"] && names(a) == names(b)
}

fn tv_page(shown: &Shown, homes: &[String], mine: &[(usize, String)], index: Option<&Index>) -> Value {
    let (all, now) = (shown.all, shown.now);
    let home = |i: usize| homes.iter().position(|r| **r == *all.channels[i].region);
    // The viewer's channels, or the main ones of their first country.
    let main = || {
        let entries = all.lineup.entries.iter().filter(|e| e.main && homes.first().is_some_and(|h| h == e.region));
        entries.filter_map(|e| Some((*e.channels.first()?, None))).collect::<Vec<_>>()
    };
    let lead: Vec<(usize, Option<&str>)> =
        if mine.is_empty() { main() } else { mine.iter().map(|(i, k)| (*i, Some(k.as_str()))).collect() };
    // Beside a few channels of the viewer's own, the main ones too: one starred channel isn't an evening's TV.
    let mains: Vec<usize> = if mine.is_empty() || mine.len() >= FEW { Vec::new() } else { main().into_iter().map(|m| m.0).collect() };
    let mains: Vec<usize> = mains.into_iter().filter(|i| !lead.iter().any(|l| l.0 == *i)).collect();
    let here: Vec<usize> = (0..all.channels.len()).filter(|&i| home(i).is_some() && !shown.version(i)).collect();
    // The same channel from two countries is one here.
    let of_kind = |genre: Genre| -> Vec<usize> {
        let mut list: Vec<_> = here.iter().filter(|&&i| all.channels[i].genre == genre).map(|&i| (home(i), shown.rank(i), i)).collect();
        list.sort();
        let mut told = HashSet::new();
        list.into_iter().map(|x| x.2).filter(|&i| told.insert(shown.name(i).to_lowercase())).take(LIST).collect()
    };
    let lists = [Genre::News, Genre::Documentary, Genre::Kids].map(of_kind);

    // Everything whose picture is wanted, looked up together.
    let films: Vec<(usize, &Programme)> = here
        .iter()
        .filter(|i| !lead.iter().any(|l| l.0 == **i) && !mains.contains(i))
        .filter_map(|&i| Some((i, shown.showing(i)?)))
        .filter(|(_, p)| p.1 - p.0 >= FILM && p.1 - now > 20 * MINUTE)
        .collect();
    let nights: Vec<(&String, u32, Vec<Night>)> = homes.iter().filter_map(|r| last_night(shown, r, &lead)).collect();
    let loops: Vec<(String, &LiveChannel)> = all.loops.iter().map(|c| (loop_name(&c.name), c)).collect();
    let ahead = |i: usize| shown.programmes(i).iter().take_while(move |p| p.0 < now + 7 * HOUR);
    let titles = lead.iter().map(|l| l.0).chain(mains.iter().copied()).chain(lists.iter().flatten().copied()).flat_map(ahead).map(|p| &*p.2);
    let titles = titles
        .chain(films.iter().map(|f| &*f.1 .2))
        .chain(nights.iter().flat_map(|n| &n.2).map(|n| &*n.programme.2))
        .chain(loops.iter().map(|l| l.0.as_str()));
    let known = look_up(index, titles);

    // Good films elsewhere, the latest to start first.
    let rating = |p: &Programme| known.get(&*p.2).and_then(|a| a.0.as_ref()?["rating"].as_f64()).unwrap_or(0.0);
    let mut films: Vec<_> = films.into_iter().filter(|(_, p)| rating(p) >= 7.0).collect();
    films.sort_by_key(|(_, p)| std::cmp::Reverse(p.0));
    let mut told = HashSet::new();
    films.retain(|(_, p)| told.insert(&*p.2));
    films.truncate(LIST);

    // Each channel once, whichever lists it is in.
    let mut cards: Vec<Value> = Vec::new();
    let mut at: HashMap<usize, usize> = HashMap::new();
    let mut art = serde_json::Map::new();
    let mut place = |i: usize, first: Option<&str>| {
        *at.entry(i).or_insert_with(|| {
            for p in ahead(i) {
                if let Some(a) = known.get(&*p.2).filter(|_| !art.contains_key(&*p.2)) {
                    art.insert(p.2.to_string(), json!(a));
                }
            }
            cards.push(shown.card(i, first));
            cards.len() - 1
        })
    };
    let lead: Vec<usize> = lead.iter().map(|&(i, first)| place(i, first)).collect();
    let mains: Vec<usize> = mains.iter().map(|&i| place(i, None)).collect();
    let films: Vec<usize> = films.iter().map(|f| place(f.0, None)).collect();
    let [news, documentary, kids] = lists.map(|l| l.into_iter().map(|i| place(i, None)).collect::<Vec<_>>());

    // Last night: the evening of the first of the viewer's countries with anything to catch up on.
    let past = nights.first().map(|(region, days, night)| {
        let mut items: Vec<_> = night
            .iter()
            .map(|n| {
                let p = n.programme;
                let info = known.get(&*p.2).and_then(|(film, show)| film.as_ref().filter(|_| p.1 - p.0 >= FILM).or(show.as_ref()));
                let info = info.unwrap_or(&Value::Null);
                ((info["backdrop"].is_null(), n.rank, p.0), json!({
                    "title": bare_title(&p.2).0, "start": p.0, "end": p.1, "channel": shown.name(n.channel),
                    "logo": shown.logo(n.channel), "key": n.copy, "art": info["backdrop"], "poster": info["poster"],
                }))
            })
            .collect();
        items.sort_by_key(|i| i.0);
        let mut told = HashSet::new();
        items.retain(|i| told.insert(i.1["title"].as_str().unwrap_or("").to_string()));
        json!({"region": region, "days": days, "items": items.into_iter().take(16).map(|i| i.1).collect::<Vec<_>>()})
    });

    // The 24/7 channels, those the catalogue has a picture for first.
    let mut told = HashSet::new();
    let mut always: Vec<Value> = loops
        .iter()
        .filter(|(name, _)| told.insert(names::key(name)))
        .filter_map(|(name, c)| {
            let info = known.get(name.as_str()).and_then(|(film, show)| show.as_ref().or(film.as_ref())).unwrap_or(&Value::Null);
            Some(json!({"name": name, "key": c.copies.first()?, "logo": c.logo, "art": info["backdrop"], "poster": info["poster"]}))
        })
        .collect();
    always.sort_by_key(|l| l["art"].is_null());
    always.truncate(2 * LIST);

    json!({
        "regions": homes, "mine": !mine.is_empty(), "cards": cards, "lead": lead, "main": mains, "films": films, "news": news,
        "documentary": documentary, "kids": kids, "art": art, "past": past, "loops": always,
    })
}

/// A programme from last night that can still be played.
struct Night<'a> {
    channel: usize,
    copy: &'a str,
    rank: usize,
    programme: &'a Programme,
}

/// A country's last evening, on the viewer's channels and its main ones, and how many days back they keep.
fn last_night<'a>(shown: &Shown<'a>, region: &'a String, lead: &[(usize, Option<&str>)]) -> Option<(&'a String, u32, Vec<Night<'a>>)> {
    let offset = (region_hours(region) * HOUR as f64) as i64;
    let midnight = (shown.now + offset).div_euclid(DAY) * DAY - offset;
    let evening = midnight - 7 * HOUR..midnight + HOUR;
    let mut kept = 0;
    let mut out = Vec::new();
    for (i, c) in shown.all.channels.iter().enumerate().filter(|(_, c)| *c.region == **region) {
        let Some((copy, days)) = &c.archive else { continue };
        let main = || shown.all.lineup.place(i).filter(|p| p.1.main && p.2).map(|p| p.0 + 1);
        let Some(rank) = lead.iter().any(|l| l.0 == i).then_some(0).or_else(main) else { continue };
        kept = kept.max(*days);
        let guide = c.guides.iter().find_map(|g| shown.stations.iter().find_map(|s| s.schedules.get(g)));
        let list = guide.map_or(&[][..], Vec::as_slice);
        out.extend(
            list.iter()
                .filter(|p| evening.contains(&p.0) && p.1 <= shown.now && p.1 - p.0 >= 25 * MINUTE)
                .map(|programme| Night { channel: i, copy, rank, programme }),
        );
    }
    (!out.is_empty()).then_some((region, kept, out))
}

rx!(loop_tag, r"(?i)^24\s*[/ ]?\s*7\s*[:|-]?\s*");

/// "24/7 MALCOLM IN THE MIDDLE" → "Malcolm in the Middle".
fn loop_name(name: &str) -> String {
    const SMALL: &[&str] = &["In", "The", "Of", "And", "A", "To", "At", "On", "For"];
    let bare = loop_tag().replace(name, "").trim().to_string();
    let bare = if bare.is_empty() { name.to_string() } else { bare };
    let word = |(i, w): (usize, &str)| {
        let upper = w.len() > 1 && !w.chars().any(char::is_lowercase);
        let capital = w.chars().take(1).flat_map(char::to_uppercase).chain(w.chars().skip(1).flat_map(char::to_lowercase));
        let w = if upper { capital.collect() } else { w.to_string() };
        if i > 0 && SMALL.contains(&w.as_str()) { w.to_lowercase() } else { w }
    };
    bare.split(' ').enumerate().map(word).collect::<Vec<_>>().join(" ")
}

// ---- Catch-up ----------------------------------------------------------------------------------------------------

rx!(server_time, r"^(\d{4})-(\d\d)-(\d\d) (\d\d):(\d\d)");

/// Each playlist's server clock against UTC, in minutes: catch-up addresses use the server's own time.
/// Asked again after an hour: a home server runs through the day the clocks change.
static CLOCKS: Mutex<Option<HashMap<String, (i64, Instant)>>> = Mutex::new(None);

/// A past programme's address and the user agent to ask with, from "past|playlist|stream|start ms|minutes".
pub(super) fn past(core: &Core, key: &str) -> Option<(String, Option<String>)> {
    let mut parts = key.strip_prefix("past|")?.split('|');
    let (uid, id) = (parts.next()?, parts.next()?.parse::<u64>().ok()?);
    let (start, minutes) = (parts.next()?.parse::<i64>().ok()?, parts.next()?.parse::<i64>().ok()?);
    let (url, user, pass, agent) = core.link.synced(|s| {
        let p = s.playlists.get(uid)?;
        if p["enabled"] == false || p["kind"] != "XTREAM" {
            return None;
        }
        let enc = |k: &str| Some(crate::search::enc(p[k].as_str()?));
        let url = p["url"].as_str()?.trim_end_matches('/').to_string();
        Some((url, enc("username")?, enc("password")?, text(&p["userAgent"])))
    })?;
    let held = CLOCKS.lock().unwrap().as_ref().and_then(|c| c.get(uid).copied());
    let fresh = held.filter(|(_, at)| at.elapsed() < Duration::from_secs(3600)).map(|(o, _)| o);
    let offset = fresh.unwrap_or_else(|| {
        let ask = || -> Option<i64> {
            let http = ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(5))
                .timeout(Duration::from_secs(8))
                .user_agent(if agent.is_empty() { "jasktv-core" } else { &agent })
                .build();
            let address = format!("{url}/player_api.php?username={user}&password={pass}");
            let info = http.get(&address).call().ok()?.into_json::<Value>().ok()?["server_info"].take();
            let at = Some(num(&info["timestamp_now"])).filter(|t| *t > 0)?;
            let c = server_time().captures(info["time_now"].as_str()?)?;
            let n = |i: usize| c[i].parse::<i64>().unwrap_or(0);
            let there = days(n(1), n(2), n(3)) * 1440 + n(4) * 60 + n(5);
            // To the quarter hour: the server's clock may be a little off.
            Some(((there - at / 60) as f64 / 15.0).round() as i64 * 15).filter(|o| o.abs() <= 14 * 60)
        };
        let offset = ask();
        if let Some(o) = offset {
            CLOCKS.lock().unwrap().get_or_insert_with(HashMap::new).insert(uid.to_string(), (o, Instant::now()));
        }
        offset.or(held.map(|(o, _)| o)).unwrap_or(0)
    });
    let there = start / MINUTE + offset;
    let ((y, m, d), at) = (date(there.div_euclid(1440)), there.rem_euclid(1440));
    let when = format!("{y}-{m:02}-{d:02}:{:02}-{:02}", at / 60, at % 60);
    let address = format!("{url}/timeshift/{user}/{pass}/{}/{when}/{id}.ts", minutes.clamp(1, 24 * 60));
    Some((address, (!agent.is_empty()).then_some(agent)))
}

// ---- The viewer's own channels -----------------------------------------------------------------------------------

/// A channel the viewer keeps (the app's `tv` records, for the profile this device is on).
struct Saved {
    record: String,
    value: Value,
    /// `playlist|stream`.
    stream: String,
}

fn saved(core: &Core) -> Vec<Saved> {
    let profile = core.link.profile();
    core.link.synced(|s| {
        let mine = s.shared.iter().filter(|((kind, key), _)| kind == "tv" && key.strip_prefix(&profile).is_some_and(|r| r.starts_with('|')));
        mine.map(|((_, key), v)| Saved {
            record: key.clone(),
            value: v.clone(),
            stream: format!("{}|{}", v["s"].as_str().unwrap_or(""), v["id"].as_str().unwrap_or("")),
        })
        .collect()
    })
}

/// The provider's categories that have live channels, whether or not they are hidden.
pub(super) fn categories(core: &Core) -> Value {
    json!(core.api.live.categories(core))
}

/// The most channels the player offers to go to.
const NOW: usize = 16;

/// What the player offers to go to without leaving it. By what the viewer follows and watches: games of their sports,
/// their teams' first (`WhatsOn::playing`), and their channels in their order, then those they watched last. It's asked
/// for while something plays, so nothing is worked out for it that isn't already here.
pub(super) fn now_page(core: &Core) -> Value {
    let mut out = core.api.whats_on.playing(core);
    let (stations, _) = core.api.live.stations(core);
    let mut cards: Vec<Value> = Vec::new();
    let mut saved = false;
    if let Some(all) = core.api.whats_on.channels() {
        let shown = Shown { all: &all, stations: &stations, now: now_ms(), learnt: known(core) };
        let mut list: Vec<(usize, Option<String>)> = mine(core, &all).into_iter().map(|(i, k)| (i, Some(k))).collect();
        saved = !list.is_empty();
        for i in watched(core, &all) {
            if !list.iter().any(|x| x.0 == i) {
                list.push((i, None));
            }
        }
        cards = list.iter().take(NOW).map(|(i, first)| shown.card(*i, first.as_deref())).collect();
    }
    // Nothing saved or watched yet: the TV page's, when it has been made.
    if cards.is_empty() {
        if let Some((_, _, v)) = core.api.live_pages.tv.lock().unwrap().as_ref() {
            let places = v["lead"].as_array().into_iter().chain(v["main"].as_array()).flatten();
            cards = places.filter_map(|i| v["cards"].get(i.as_u64()? as usize)).take(NOW).cloned().collect();
        }
    }
    let now = now_ms();
    for card in &mut cards {
        if let Some(on) = card.get_mut("on").and_then(Value::as_array_mut) {
            on.retain(|p| p[1].as_i64().is_some_and(|end| end > now));
            on.truncate(2);
        }
    }
    out["cards"] = json!(cards);
    out["saved"] = json!(saved);
    out
}

/// The channels whose streams were watched, the latest first: not those a look found something on.
fn watched(core: &Core, all: &Channels) -> Vec<usize> {
    let mut keys: Vec<(i64, String)> =
        core.api.live_pages.with_seen(core, |seen| seen.iter().filter(|(_, s)| s.ok && !s.badge.is_empty()).map(|(k, s)| (s.at, k.clone())).collect());
    keys.sort_by(|a, b| b.cmp(a));
    keys.truncate(3 * NOW);
    let wanted: HashSet<&str> = keys.iter().map(|k| k.1.as_str()).collect();
    let mut of: HashMap<&str, usize> = HashMap::new();
    for (i, c) in all.channels.iter().enumerate().filter(|_| !wanted.is_empty()) {
        of.extend(c.copies.iter().filter(|k| wanted.contains(k.as_str())).map(|k| (k.as_str(), i)));
    }
    keys.iter().filter_map(|k| of.get(k.1.as_str()).copied()).collect()
}

/// `{cards: [channel keys, in order]}`: the viewer's channels as the picker left them. Only what changed is written.
pub(super) fn set_mytv(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
    let asked = body.and_then(|b| serde_json::from_slice::<Value>(b).ok());
    let Some(want) = asked.and_then(|v| serde_json::from_value::<Vec<String>>(v["cards"].clone()).ok()) else {
        return (400, json!({ "error": "expected {cards}" }));
    };
    let Some(all) = core.api.whats_on.channels() else {
        return (503, messages::value(messages::LIVE_CHANNELS_READING, "the channels are still being read"));
    };
    let of: HashMap<&str, &str> =
        all.channels.iter().flat_map(|c| c.copies.iter().map(|k| (k.as_str(), c.key.as_str()))).collect();
    let mut kept: HashSet<&str> = HashSet::new();
    let mut result = Ok(());
    for Saved { record, mut value, stream } in saved(core) {
        // A channel of a playlist that isn't here now is left alone.
        let Some(card) = of.get(stream.as_str()).copied() else { continue };
        let done = match want.iter().position(|w| w == card).filter(|_| kept.insert(card)) {
            Some(i) if value["i"].as_i64() == Some(i as i64) => Ok(()),
            Some(i) => {
                value["i"] = json!(i);
                core.link.put_record("tv", &record, value)
            }
            None => core.link.remove_and_share("tv", &record, |_| {}),
        };
        result = result.and(done);
    }
    for (i, card) in want.iter().enumerate().filter(|(_, c)| !kept.contains(c.as_str())) {
        let Some(c) = all.channels.iter().find(|c| c.key == *card) else { continue };
        // Full HD where there is one: a 4K copy is the least likely to play everywhere.
        let copy = c.copies.iter().zip(&c.qualities).find(|(_, q)| **q <= 300).map(|(k, _)| k).or(c.copies.first());
        let Some((uid, id)) = copy.and_then(|k| k.split_once('|')) else { continue };
        let record = json!({ "l": c.name, "s": uid, "id": id, "i": i });
        result = result.and(core.link.put_record("tv", &format!("{}|{card}", core.link.profile()), record));
    }
    match result {
        Ok(()) => (200, json!({ "ok": true })),
        Err(e) => (400, json!({ "error": e })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn went(good: f32, bad: f32) -> Seen {
        Seen { ok: good > 0.0, good, bad, at: 1000, ..Default::default() }
    }

    /// What decides whether channels go over the films and shows: the best name's fit, a version's by the name it's shown by.
    #[test]
    fn a_channels_name_is_weighed_without_its_guide() {
        use jasktv_engine::live::channels::{build, Row};
        let row = |name: &str, category: &str| Row { id: name.into(), name: name.into(), category: category.into(), ..Default::default() };
        let all = build(&[row("US: ESPN HD", "US| SPORTS"), row("US: ESPN 2 HD", "US| SPORTS"), row("UK: BBC ONE WALES", "UK| ENTERTAINMENT"), row("UK: BBC 1 HD", "UK| ENTERTAINMENT")], &Default::default());
        let fit = |typed: &str| best_name(&all, &jasktv_engine::search::Query::new(typed).unwrap());
        assert_eq!((fit("espn"), fit("bbc one"), fit("the bear")), (90, 90, 0));
        assert!(fit("esp") > 0 && fit("esp") < 75);
    }

    /// How long a search takes among real channels: JASKTV_LIVE as in live.rs's `whats_on_in_real_lists`, JASKTV_FIND the words.
    #[test]
    #[ignore = "needs a real provider's files"]
    fn finds_in_real_channels() {
        let given = std::env::var("JASKTV_LIVE").expect("JASKTV_LIVE");
        let (all, stations) = live::tests::real(&given);
        let shown = Shown { all: &all, stations: &stations, now: now_ms(), learnt: Learnt::default() };
        println!("{} channels, {} with a guide on now", all.channels.len(), (0..all.channels.len()).filter(|i| shown.showing(*i).is_some()).count());
        for typed in std::env::var("JASKTV_FIND").unwrap().split('|') {
            let q = jasktv_engine::search::Query::new(typed).unwrap();
            let middle = |f: &dyn Fn()| { let mut t: Vec<f64> = (0..9).map(|_| { let t = std::time::Instant::now(); f(); t.elapsed().as_secs_f64() * 1000.0 }).collect(); t.sort_by(f64::total_cmp); t[4] };
            let names = middle(&|| { std::hint::black_box(best_name(&all, &q)); });
            let whole = middle(&|| { std::hint::black_box(find_in(&shown, &["GB".into(), "AU".into()], &q, true, 24)); });
            let (found, fit) = find_in(&shown, &["GB".into(), "AU".into()], &q, true, 24);
            if fit > 44 { assert_eq!(fit, best_name(&all, &q), "{typed}"); }
            println!("{typed:20} names {names:6.1} ms, all of it {whole:6.1} ms, {} found, {fit}", found.len());
        }
    }

    /// An evening's NBA: PASS had a clip of nothing on two streams, and the other group the game.
    #[test]
    fn a_group_with_nothing_on_it_comes_after_one_that_plays() {
        let slots = [("p1", "PASS", ""), ("p2", "PASS", ""), ("p3", "PASS", ""), ("n1", "NBA", ""), ("n2", "NBA", ""), ("e1", "OTHER", "")];
        let way = |title: &str, when: &str, keys: &[&str]| json!({"title": title, "when": when, "copies": keys});
        // An hour on, so none of it is a look at this moment's streams.
        let order = |seen: &[(&str, Seen)], trouble: &[&str], now: i64, ways: Vec<Value>| {
            let mut l = Learnt { now, trouble: trouble.iter().map(|k| k.to_string()).collect(), seen: seen.iter().map(|(k, s)| (k.to_string(), s.clone())).collect(), ..Default::default() };
            l.learn(slots.into_iter());
            let mut game = json!({ "ways": ways });
            l.order(&mut game);
            game["ways"].as_array().unwrap().iter().map(|w| w["title"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        let next_game = || vec![way("Pass", "now", &["p3"]), way("NBA", "now", &["n2"]), way("Channel", "now", &["c1"]), way("Again", "replay", &["e1"])];
        assert_eq!(order(&[("p1", went(0.0, 1.0)), ("p2", went(0.0, 1.0)), ("n1", went(2.5, 0.0))], &["p1", "p2"], HOUR, next_game()), ["NBA", "Channel", "Pass", "Again"]);
        // Once is chance, and nothing seen changes nothing.
        assert_eq!(order(&[("p1", went(0.0, 1.0))], &["p1"], HOUR, next_game()), ["Pass", "NBA", "Channel", "Again"]);
        assert_eq!(order(&[], &[], HOUR, next_game()), ["Pass", "NBA", "Channel", "Again"]);
        // Two months on it gets another chance.
        assert_eq!(order(&[("p1", went(0.0, 1.0)), ("p2", went(0.0, 1.0))], &[], 60 * 24 * HOUR, next_game()), ["Pass", "NBA", "Channel", "Again"]);
        // This game's own, looked at just now: the one that has something on, whatever its group does.
        assert_eq!(order(&[("p3", went(0.4, 0.0)), ("p1", went(0.0, 1.0)), ("p2", went(0.0, 1.0))], &["p1", "p2"], 2000, next_game()), ["Pass", "NBA", "Channel", "Again"]);
        assert_eq!(order(&[("p3", went(0.0, 1.0))], &["p3"], 2000, next_game()), ["NBA", "Channel", "Pass", "Again"]);
        // One stream that had nothing on, however often it was looked at, doesn't speak for its group.
        assert_eq!(order(&[("p1", went(0.0, 12.0))], &[], HOUR, next_game()), ["Pass", "NBA", "Channel", "Again"]);
    }

    /// What a way says of itself hides it from a game's card: only what was found of this game, and not too early.
    #[test]
    fn only_a_look_at_this_game_says_a_way_is_empty() {
        let now = 100 * HOUR;
        let checked = |seen: Seen, start: i64, name: &str| {
            let mut l = Learnt { now, seen: HashMap::from([("s".to_string(), seen)]), ..Default::default() };
            l.learn([("s", "G", name)].into_iter());
            let mut game = json!({ "start": start, "ways": [{ "when": "now", "copies": ["s"] }] });
            l.order(&mut game);
            game["ways"][0]["checked"].clone()
        };
        let dead = |ago: i64, why: &str| Seen { at: now - ago, why: why.into(), bad: 1.0, name: "A v B".into(), ..Default::default() };
        let began = now - 5 * HOUR;
        assert_eq!(checked(dead(2 * HOUR, "clip"), began, "A v B"), json!(false));
        assert_eq!(checked(dead(MINUTE, ""), began, "A v B"), Value::Null, "it only wouldn't open");
        assert_eq!(checked(dead(MINUTE, "clip"), began, "C v D"), Value::Null, "that was the game before");
        assert_eq!(checked(dead(HOUR, "clip"), now - HOUR, "A v B"), Value::Null, "it may have begun since");
        assert_eq!(checked(dead(MINUTE, "clip"), now - HOUR, "A v B"), json!(false));
    }

    #[test]
    fn one_evening_with_nothing_on_counts_once() {
        let mut all = HashMap::new();
        let clip = |at: i64| Seen { why: "clip".into(), bad: 1.0, at, ..Default::default() };
        for n in 0..10 {
            note(&mut all, "p|1", clip(HOUR * 100 + n * 12 * MINUTE));
        }
        assert!(all["p|1"].bad < 1.1);
        note(&mut all, "p|1", Seen { bad: 0.4, at: HOUR * 100 + 115 * MINUTE, ..Default::default() });
        assert_eq!(all["p|1"].why, "clip", "that it wouldn't open doesn't undo it");
        note(&mut all, "p|1", clip(HOUR * 130));
        assert!(all["p|1"].bad > 1.8, "the next day is another time");
        // Dead for days, and on now: before one nobody has looked at.
        let l = Learnt { now: 2000, seen: HashMap::from([("on".to_string(), went(0.4, 12.0))]), ..Default::default() };
        assert_eq!((l.stream("on"), l.stream("new")), (0, 0));
    }

    #[test]
    fn a_ways_streams_go_by_what_they_did() {
        let mut stops = went(3.0, 0.0);
        (stops.mins, stops.stalls) = (10.0, 6.0);
        let seen = HashMap::from([("stops".to_string(), stops), ("good".to_string(), went(3.0, 0.0)), ("dead".to_string(), Seen { why: "clip".into(), ..went(0.0, 1.0) })]);
        let l = Learnt { now: 2000, trouble: HashSet::from(["dead".to_string()]), seen, ..Default::default() };
        let mut game = json!({ "ways": [{"when": "now", "copies": ["dead", "stops", "new", "good"]}, {"when": "now", "copies": ["dead"]}, {"when": "now", "title": "None"}] });
        l.order(&mut game);
        assert_eq!(game["ways"][0]["copies"], json!(["new", "good", "stops", "dead"]));
        assert_eq!((&game["ways"][0]["checked"], &game["ways"][2]["checked"]), (&json!(true), &json!(false)));
        assert_eq!(on_now(&json!([{ "on": true, "ways": game["ways"] }, { "on": false, "ways": game["ways"] }])), [["new", "good", "dead"]]);
    }

    #[test]
    fn a_stream_that_wont_open_keeps_what_it_was() {
        let mut all = HashMap::new();
        note(&mut all, "p|1", Seen { ok: true, badge: "FHD".into(), kbps: 8000, at: 1, ..Default::default() });
        note(&mut all, "p|1", Seen { ok: false, bad: 1.0, at: 2, ..Default::default() });
        assert_eq!(all["p|1"], Seen { ok: false, badge: "FHD".into(), kbps: 8000, at: 2, bad: 1.0, ..Default::default() });
        note(&mut all, "p|1", Seen { ok: true, good: 1.0, kbps: 4000, at: 3, ..Default::default() });
        assert_eq!((all["p|1"].kbps, all["p|1"].good, all["p|1"].bad.round()), (6000, 1.0, 1.0));
        // Full, the one played longest ago makes room.
        for n in 0..SEEN {
            note(&mut all, &format!("q|{n}"), Seen { ok: true, at: 10 + n as i64, ..Default::default() });
        }
        assert_eq!(all.len(), SEEN);
        assert!(!all.contains_key("p|1") && all.contains_key("q|0"));
    }

    /// A stream another device plays and this one can't is after the others here, and only here.
    #[test]
    fn what_a_device_cant_play_counts_against_it_there_only() {
        let now = 10 * HOUR;
        let on = |at: i64| Seen { ok: true, badge: "4K".into(), good: 3.0, at, ..Default::default() };
        let mut all = HashMap::from([("p|1".to_string(), on(now - 5000)), ("p|2".to_string(), Seen { badge: "FHD".into(), ..on(now - 5000) })]);
        couldnt(&mut all, "p|1", String::new(), true, now - 4000);
        assert!(!all["p|1"].works(now) && all["p|1"].at == now - 5000);
        assert!(all["p|1"].shared().works(now), "the others aren't told");
        // Seen to be sent since, and played elsewhere: this device still can't.
        note(&mut all, "p|1", on(now - 3000));
        let had = all.remove("p|1").unwrap();
        note(&mut all, "p|1", had.told(on(now - 2000)));
        assert!(!all["p|1"].works(now) && all["p|1"].at == now - 2000);
        // One that only failed to open is given another chance once it's seen to be sent.
        couldnt(&mut all, "p|3", String::new(), false, now - 3000);
        assert!(!all["p|3"].works(now));
        note(&mut all, "p|3", Seen { badge: String::new(), ..on(now - 2000) });
        assert!(all["p|3"].works(now));

        let named = HashMap::from([("p|1".to_string(), 400), ("p|2".to_string(), 200)]);
        let order = |now: i64, trouble: &[&str]| {
            let l = Learnt { now, trouble: trouble.iter().map(|k| k.to_string()).collect(), seen: all.iter().map(|(k, s)| (k.clone(), s.here(now))).collect(), named: named.clone(), ..Default::default() };
            let mut game = json!({ "ways": [{"when": "now", "title": "A", "copies": ["p|1"]}, {"when": "now", "title": "B", "copies": ["p|1", "p|2"]}] });
            l.order(&mut game);
            (game["ways"][0]["title"].clone(), game["ways"][0]["copies"].clone())
        };
        assert_eq!(order(now, &["p|1"]), (json!("B"), json!(["p|2", "p|1"])));
        assert_eq!(order(now + DAY, &[]), (json!("B"), json!(["p|2", "p|1"])), "not only for two hours");
    }

    /// An event stream that wouldn't open is after the others, and its way isn't said to be empty. With another game's name
    /// it starts afresh, whatever it did or this device couldn't.
    #[test]
    fn what_wouldnt_open_is_of_this_game_too() {
        let now = 100 * HOUR;
        let mut all = HashMap::from([("s".to_string(), Seen { ok: true, good: 9.0, at: now - 2000, name: "A v B".into(), ..Default::default() })]);
        assert!(all["s"].proven(now, "A v B") && !all["s"].proven(now, "C v D") && !all["s"].proven(now + 4 * HOUR, "A v B"));
        assert!(Seen { name: String::new(), ..all["s"].clone() }.proven(now + 4 * HOUR, ""), "a channel that nearly always plays");
        couldnt(&mut all, "s", "A v B".into(), true, now - 1000);
        assert!(!all["s"].proven(now, "A v B"));
        let l = |name: &str| {
            let seen: HashMap<_, _> = all.iter().map(|(k, s)| (k.clone(), s.here(now))).collect();
            let mut l = Learnt { now, trouble: HashSet::from(["s".to_string()]), seen, ..Default::default() };
            l.learn([("s", "G", name), ("n", "G", "")].into_iter());
            let mut game = json!({ "start": now - HOUR, "ways": [{ "when": "now", "copies": ["s", "n"] }, { "when": "now", "copies": ["s"] }] });
            l.order(&mut game);
            game["ways"].clone()
        };
        let same = l("A v B");
        assert_eq!((&same[0]["copies"], &same[1]["checked"]), (&json!(["n", "s"]), &Value::Null));
        assert_eq!(l("C v D")[0]["copies"], json!(["s", "n"]));
        // It fails as the next game too: the picture it had was the last one's.
        couldnt(&mut all, "s", "C v D".into(), false, now);
        assert!(!all["s"].ok && !all["s"].cant && all["s"].name == "C v D");
        // Seen to be sent since.
        note(&mut all, "s", Seen { ok: true, at: now + 1, name: "C v D".into(), ..Default::default() });
        assert!(all["s"].works(now + 2));
    }

    /// The one that played stays first: what the player calls FHD is what a name calls FHD.
    #[test]
    fn a_copy_that_played_isnt_put_behind_those_that_never_did() {
        let played = |badge: &str| Seen { badge: badge.into(), ..went(1.0, 0.0) };
        let place = |badge: &str| Learnt { now: 2000, seen: HashMap::from([("k".to_string(), played(badge))]), ..Default::default() }.place("k", 200, false);
        let never = |named: u32| Learnt { now: 2000, ..Default::default() }.place("n", named, false);
        assert!(place("FHD") < never(300) && place("FHD") < never(200) && place("HD HDR") < never(200));
        assert!(place("FHD") > never(400), "a sharper one is still tried first");
        assert!(place("SD") > never(200), "named HD, and it wasn't");
        // Without sound, whatever its name.
        let silent = Seen { made: "h264 none".into(), ..went(0.4, 0.0) };
        let l = Learnt { now: 2000, seen: HashMap::from([("s".to_string(), silent)]), ..Default::default() };
        assert!(l.place("s", 400, false) > l.place("n", 100, false));
    }

    /// An All channels card carries its first streams' keys, capped at six, so a client can offer a channel it has
    /// not opened the page of without asking core for its streams first.
    #[test]
    fn an_all_channels_card_lists_the_first_six_stream_keys() {
        use jasktv_engine::live::channels::{build, Row};
        let rows: Vec<Row> = (0..7)
            .map(|i| Row { id: format!("s{i}"), name: "UK: EXAMPLE HD".into(), category: "UK| GENERAL".into(), ..Default::default() })
            .collect();
        let all = build(&rows, &Default::default());
        assert_eq!(all.channels.len(), 1);
        assert_eq!(all.channels[0].copies.len(), 7, "seven copies of one channel");
        let shown = Shown { all: &all, stations: &[], now: 1_000, learnt: Learnt::default() };
        let _ = take_sharp_calls();
        let card = listed_card(&shown, 0);
        let keys: Vec<&str> = card["keys"].as_array().expect("keys").iter().map(|k| k.as_str().unwrap()).collect();
        let want: Vec<&str> = all.channels[0].copies.iter().take(6).map(String::as_str).collect();
        assert_eq!(keys, want, "the first six stream keys, in the order they are tried");
        assert_eq!(card["streams"], json!(7), "the count still says all seven");
        assert_eq!(take_sharp_calls(), 7, "seven copies read their sharpness once each, not again per comparison or for the key list");
    }

    #[test]
    fn a_saved_page_stands_in_only_for_the_same_channels() {
        let page = |region: &str, lead: &str, programmes: usize| {
            json!({"regions": [region], "mine": true, "lead": [1], "main": [0], "cards": [{"name": "SBS"}, {"name": lead, "on": vec![0; programmes]}]})
        };
        assert!(same_channels(&page("AU", "Fox Cricket", 4), &page("AU", "Fox Cricket", 0)));
        assert!(!same_channels(&page("AU", "Fox Cricket", 4), &page("AU", "ABC TV", 0)));
        assert!(!same_channels(&page("GB", "Fox Cricket", 4), &page("AU", "Fox Cricket", 0)));
    }
}
