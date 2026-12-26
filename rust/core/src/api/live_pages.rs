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
use jasktv_engine::live::{
    channels::{Channels, LiveChannel},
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
}

/// How long a stream that wouldn't open is tried after the others. Providers mend them, so not for long.
const TROUBLE: i64 = 2 * HOUR;

/// How many streams are remembered; the ones played longest ago go first.
const SEEN: usize = 600;

/// Adds what one play found. One that didn't open keeps what it was when it did.
fn note(all: &mut HashMap<String, Seen>, key: &str, new: Seen) {
    let old = all.remove(key).unwrap_or_default();
    let kept = Seen {
        badge: if new.badge.is_empty() { old.badge } else { new.badge },
        kbps: if new.kbps == 0 { old.kbps } else { new.kbps },
        ..new
    };
    while all.len() >= SEEN {
        let Some(oldest) = all.iter().min_by_key(|(_, s)| s.at).map(|(k, _)| k.clone()) else { break };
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
pub(super) fn trouble(core: &Core) -> HashSet<String> {
    let from = now_ms() - TROUBLE;
    core.api.live_pages.with_seen(core, |all| all.iter().filter(|(_, s)| !s.ok && s.at > from).map(|(k, _)| k.clone()).collect())
}

/// Puts the streams that wouldn't open after the rest of a way's, as they were otherwise.
pub(super) fn troubled_last(way: &mut Value, trouble: &HashSet<String>) {
    if let Some(copies) = way.get_mut("copies").and_then(Value::as_array_mut) {
        copies.sort_by_key(|k| k.as_str().is_some_and(|k| trouble.contains(k)));
    }
}

fn seen_file(core: &Core) -> PathBuf {
    core.api.dir.join("live").join("seen.json")
}

/// `{key, ok, badge, kbps}`, from the player.
pub(super) fn saw(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
    let asked = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).unwrap_or(Value::Null);
    let Some(key) = asked["key"].as_str().filter(|k| k.contains('|') && k.len() < 200) else {
        return (400, json!({ "error": "expected {key, ok, badge, kbps}" }));
    };
    let new = Seen {
        ok: asked["ok"] == true,
        badge: asked["badge"].as_str().unwrap_or("").chars().take(16).collect(),
        kbps: asked["kbps"].as_u64().unwrap_or(0).min(1_000_000) as u32,
        at: now_ms(),
    };
    core.api.live_pages.with_seen(core, |all| {
        note(all, key, new);
        let path = seen_file(core);
        let _ = std::fs::create_dir_all(core.api.dir.join("live"));
        if let Ok(bytes) = serde_json::to_vec(all) {
            let _ = crate::cache::atomic_write(&path, &bytes);
        }
    });
    (200, json!({ "ok": true }))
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
    /// Streams to try last ([`trouble`]).
    trouble: HashSet<String>,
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

    /// Its programmes from an hour ago, from the first guide with anything still to come. The version shown for the
    /// rest may have none where another does.
    fn programmes(&self, i: usize) -> &'a [Programme] {
        let others = self.all.lineup.place(i).filter(|p| p.2 && !self.all.channels[i].key.contains(":call:"));
        let others = others.map_or(&[][..], |p| &p.1.channels[1..]);
        std::iter::once(&i)
            .chain(others.iter().take(8))
            .flat_map(|&c| &self.all.channels[c].guides)
            .filter_map(|g| self.stations.iter().find_map(|s| s.schedules.get(g)))
            .find(|l| l.last().is_some_and(|p| p.1 > self.now))
            .map_or(&[], |l| &l[l.partition_point(|p| p.1 <= self.now - HOUR)..])
    }

    fn showing(&self, i: usize) -> Option<&'a Programme> {
        self.programmes(i).iter().find(|p| p.0 <= self.now && p.1 > self.now)
    }

    /// Its streams in the order to try them, the viewer's own choice first. 8K last: few screens show it.
    fn streams(&self, i: usize, first: Option<&str>) -> Vec<(&'a str, u32)> {
        let c = &self.all.channels[i];
        let mut out: Vec<(&str, u32)> = c.copies.iter().map(String::as_str).zip(c.qualities.iter().copied()).collect();
        out.sort_by_key(|(k, q)| (self.trouble.contains(*k), Some(*k) != first, *q > 400, std::cmp::Reverse(*q)));
        out
    }

    fn logo(&self, i: usize) -> Option<&'a str> {
        self.all.channels[i].logo.as_deref()
    }

    /// A channel with its programmes over the next hours, ready to draw and to play.
    fn card(&self, i: usize, first: Option<&str>) -> Value {
        let c = &self.all.channels[i];
        let on: Vec<_> = self.programmes(i).iter().take_while(|p| p.0 < self.now + 7 * HOUR).collect();
        let keys: Vec<_> = self.streams(i, first).into_iter().take(6).map(|s| s.0).collect();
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

/// One country's channels (the viewer's first, unless asked for another), what is on each now, and the countries
/// there are.
pub(super) fn channels(core: &Core, region: Option<&String>) -> Value {
    let (stations, guide_loading) = core.api.live.stations(core);
    let Some(all) = core.api.whats_on.channels() else { return json!({"loading": true}) };
    let shown = Shown { all: &all, stations: &stations, now: now_ms(), trouble: trouble(core) };
    let homes = homes(core, &all);
    let region = region.cloned().or_else(|| homes.first().cloned()).unwrap_or_default();
    let mut list: Vec<_> = (0..all.channels.len())
        .filter(|&i| all.channels[i].region == region && !shown.version(i) && all.channels[i].side_feed.is_none())
        .map(|i| (shown.rank(i), i))
        .collect();
    list.sort();
    let cards: Vec<Value> = list
        .iter()
        .map(|&(_, i)| {
            let c = &all.channels[i];
            let place = all.lineup.place(i);
            let streams = match place {
                Some((_, e, _)) => e.channels.iter().map(|&v| all.channels[v].copies.len()).sum(),
                None => c.copies.len(),
            };
            json!({
                "key": c.key, "name": shown.name(i), "logo": shown.logo(i), "genre": genre_word(c.genre),
                "main": place.is_some_and(|p| p.1.main), "streams": streams, "now": shown.showing(i),
            })
        })
        .collect();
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

/// Everything of one channel: its streams, its regional versions', the same channel's in other countries, and its
/// sisters ("CNN International" beside "CNN").
/// By its own key, or by one of its streams.
pub(super) fn channel(core: &Core, key: Option<&String>, stream: Option<&String>) -> Option<Value> {
    let (stations, _) = core.api.live.stations(core);
    let all = core.api.whats_on.channels()?;
    let shown = Shown { all: &all, stations: &stations, now: now_ms(), trouble: trouble(core) };
    let at = all.channels.iter().position(|c| Some(&c.key) == key || stream.is_some_and(|s| c.copies.contains(s)))?;
    let name = shown.name(at);
    let homes = homes(core, &all);
    let versions = all.lineup.place(at).filter(|p| p.2).map_or(&[][..], |p| &p.1.channels[1..]);
    let mut abroad: Vec<usize> = (0..all.channels.len())
        .filter(|&i| i != at && all.channels[i].region != all.channels[at].region && !shown.version(i))
        .filter(|&i| shown.name(i).eq_ignore_ascii_case(name))
        .collect();
    abroad.sort_by_key(|&i| homes.iter().position(|r| *r == all.channels[i].region).unwrap_or(homes.len()));
    let mut places: HashSet<&str> = abroad.iter().map(|&i| all.channels[i].region.as_str()).collect();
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
    card["streams"] = json!(streams);
    card["countries"] = json!(places.len());
    card["sisters"] = json!(sisters);
    Some(card)
}

/// Each stream with what it was when it was last played here.
fn with_seen(core: &Core, mut streams: Vec<Value>) -> Vec<Value> {
    core.api.live_pages.with_seen(core, |all| {
        for x in &mut streams {
            let seen = x["key"].as_str().and_then(|k| all.get(k)).map(|s| json!(s));
            if let Some(seen) = seen {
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

/// What the catalogue knows of some titles, as films and as shows. One pass over the catalogue finds them all, so no
/// second index of it is kept. A title two films share says nothing without its year.
fn look_up<'t>(index: Option<&Index>, titles: impl Iterator<Item = &'t str>) -> HashMap<&'t str, Art> {
    let Some(index) = index else { return HashMap::new() };
    let wanted: HashMap<&str, (String, Option<i64>)> = titles
        .map(|t| {
            let (bare, year) = bare_title(t);
            (t, (names::words(&bare), year))
        })
        .collect();
    let words: HashSet<&str> = wanted.values().map(|w| w.0.as_str()).filter(|w| w.len() > 2).collect();
    let by_title = |all: &HashMap<i64, Info>| {
        let mut out: HashMap<String, Vec<i64>> = HashMap::new();
        for (id, i) in all {
            let title = names::words(&i.title);
            if words.contains(title.as_str()) {
                out.entry(title).or_default().push(*id);
            }
        }
        out
    };
    let (films, shows) = (by_title(&index.movies), by_title(&index.tv));
    let find = |all: &HashMap<i64, Info>, ids: Option<&Vec<i64>>, year: Option<i64>, have: &dyn Fn(i64) -> bool| {
        let ids = ids?;
        let id = match year {
            Some(y) => *ids.iter().find(|id| all[id].year.is_some_and(|x| (x - y).abs() <= 1))?,
            None if ids.len() == 1 => ids[0],
            None => return None,
        };
        let i = &all[&id];
        Some(json!({
            "id": id, "title": i.title, "year": i.year, "poster": i.poster, "backdrop": i.backdrop, "rating": i.rating,
            "have": have(id),
        }))
    };
    wanted
        .into_iter()
        .map(|(t, (words, year))| {
            let film = find(&index.movies, films.get(&words), year, &|id| index.films.contains_key(&id));
            (t, (film, find(&index.tv, shows.get(&words), year, &|id| index.shows.contains_key(&id))))
        })
        .filter(|(_, (film, show))| film.is_some() || show.is_some())
        .collect()
}

/// A programme this long may be a film; a shorter one isn't.
const FILM: i64 = 70 * MINUTE;
/// The most channels one of the TV page's lists has.
const LIST: usize = 40;
/// With fewer channels of their own than this, the viewer sees their country's main ones too.
const FEW: usize = 6;

pub(super) fn tv(core: &Core) -> Value {
    let (stations, guide_loading) = core.api.live.stations(core);
    let Some(all) = core.api.whats_on.channels() else {
        // The channels are sorted a few seconds after a start: until then, the page as it last was.
        let mut last = core.api.views.get(VIEW).unwrap_or_else(|| json!({}));
        last["loading"] = json!(true);
        return last;
    };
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
    let shown = Shown { all: &all, stations: &stations, now: now_ms(), trouble: trouble(core) };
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
    let home = |i: usize| homes.iter().position(|r| *r == all.channels[i].region);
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
    let titles = lead.iter().map(|l| l.0).chain(mains.iter().copied()).chain(lists.iter().flatten().copied()).flat_map(ahead).map(|p| p.2.as_str());
    let titles = titles
        .chain(films.iter().map(|f| f.1 .2.as_str()))
        .chain(nights.iter().flat_map(|n| &n.2).map(|n| n.programme.2.as_str()))
        .chain(loops.iter().map(|l| l.0.as_str()));
    let known = look_up(index, titles);

    // Good films elsewhere, the latest to start first.
    let rating = |p: &Programme| known.get(p.2.as_str()).and_then(|a| a.0.as_ref()?["rating"].as_f64()).unwrap_or(0.0);
    let mut films: Vec<_> = films.into_iter().filter(|(_, p)| rating(p) >= 7.0).collect();
    films.sort_by_key(|(_, p)| std::cmp::Reverse(p.0));
    let mut told = HashSet::new();
    films.retain(|(_, p)| told.insert(p.2.as_str()));
    films.truncate(LIST);

    // Each channel once, whichever lists it is in.
    let mut cards: Vec<Value> = Vec::new();
    let mut at: HashMap<usize, usize> = HashMap::new();
    let mut art = serde_json::Map::new();
    let mut place = |i: usize, first: Option<&str>| {
        *at.entry(i).or_insert_with(|| {
            for p in ahead(i) {
                if let Some(a) = known.get(p.2.as_str()).filter(|_| !art.contains_key(&p.2)) {
                    art.insert(p.2.clone(), json!(a));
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
                let info = known.get(p.2.as_str()).and_then(|(film, show)| film.as_ref().filter(|_| p.1 - p.0 >= FILM).or(show.as_ref()));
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
    for (i, c) in shown.all.channels.iter().enumerate().filter(|(_, c)| c.region == *region) {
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

/// A channel the viewer keeps (the app's `tv` records, for its main profile).
struct Saved {
    record: String,
    value: Value,
    /// `playlist|stream`.
    stream: String,
}

fn saved(core: &Core) -> Vec<Saved> {
    core.link.synced(|s| {
        let mine = s.shared.iter().filter(|((kind, key), _)| kind == "tv" && key.starts_with("main|"));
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
        let shown = Shown { all: &all, stations: &stations, now: now_ms(), trouble: trouble(core) };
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

/// The channels whose streams played here, the latest first.
fn watched(core: &Core, all: &Channels) -> Vec<usize> {
    let mut keys: Vec<(i64, String)> =
        core.api.live_pages.with_seen(core, |seen| seen.iter().filter(|(_, s)| s.ok).map(|(k, s)| (s.at, k.clone())).collect());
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
        return (503, json!({ "error": "the channels are still being read" }));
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
        result = result.and(core.link.put_record("tv", &format!("main|{card}"), record));
    }
    match result {
        Ok(()) => (200, json!({ "ok": true })),
        Err(e) => (400, json!({ "error": e })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_that_wouldnt_open_is_tried_last() {
        let mut way = json!({"copies": ["a", "b", "c"]});
        troubled_last(&mut way, &HashSet::from(["a".to_string()]));
        assert_eq!(way["copies"], json!(["b", "c", "a"]));
        // One without copies is left alone.
        let mut none = json!({"title": "Replay"});
        troubled_last(&mut none, &HashSet::from(["a".to_string()]));
        assert_eq!(none["title"], "Replay");
    }

    #[test]
    fn a_stream_that_wont_open_keeps_what_it_was() {
        let mut all = HashMap::new();
        note(&mut all, "p|1", Seen { ok: true, badge: "FHD".into(), kbps: 8000, at: 1 });
        note(&mut all, "p|1", Seen { ok: false, at: 2, ..Default::default() });
        assert_eq!(all["p|1"], Seen { ok: false, badge: "FHD".into(), kbps: 8000, at: 2 });
        // Full, the one played longest ago makes room.
        for n in 0..SEEN {
            note(&mut all, &format!("q|{n}"), Seen { ok: true, at: 10 + n as i64, ..Default::default() });
        }
        assert_eq!(all.len(), SEEN);
        assert!(!all.contains_key("p|1") && all.contains_key("q|0"));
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
