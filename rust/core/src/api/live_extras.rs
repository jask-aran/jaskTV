//! What Live TV's pages show beside what is on ([`super::whats_on`]) and the guide ([`super::live`]):
//!
//!  - the real channel each of the guide's rows is a copy of, for `GET /api/live`;
//!  - `GET /api/live/tv`: pictures for the guide's programmes, last night's to catch up on, and the 24/7 channels;
//!  - `past|playlist|stream|start ms|minutes`: where a past programme plays from;
//!  - `POST /api/live/mytv`: the viewer's own channels, in their order.
use super::*;
use jasktv_engine::live::{
    channels::{Channels, LiveChannel},
    events::{date, days, DAY, HOUR, MINUTE},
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

// ---- The guide's rows as channels --------------------------------------------------------------------------------

/// What one of the guide's rows is.
pub(super) enum Of<'a> {
    /// A copy of the card at this place, and its quality.
    Copy(usize, u32),
    Slot(&'a str, u32),
    Loop,
    Radio,
}

/// Every channel as a card, and which stream is what. Streams in neither are divider rows and what the viewer hid.
pub(super) fn cards(all: &Channels) -> (Vec<Value>, HashMap<&str, Of<'_>>) {
    let mut of = HashMap::new();
    for (i, c) in all.channels.iter().enumerate() {
        for (copy, quality) in c.copies.iter().zip(&c.qualities) {
            of.insert(copy.as_str(), Of::Copy(i, *quality));
        }
    }
    of.extend(all.slots.iter().map(|s| (s.id.as_str(), Of::Slot(&s.region, names::normalize(&s.name).quality))));
    of.extend(all.loops.iter().flat_map(|c| &c.copies).map(|k| (k.as_str(), Of::Loop)));
    of.extend(all.radio.iter().flat_map(|c| &c.copies).map(|k| (k.as_str(), Of::Radio)));
    let card = |c: &LiveChannel| {
        json!({
            "key": c.key, "name": c.name, "region": c.region, "genre": c.genre, "service": c.service, "logo": c.logo,
            "main": main_rank(c), "archive": c.archive,
        })
    };
    (all.channels.iter().map(card).collect(), of)
}

pub(super) fn mark(row: &mut Value, of: &Of) {
    match of {
        Of::Copy(card, quality) => {
            row["card"] = json!(card);
            row["quality"] = json!(quality);
        }
        Of::Slot(region, quality) => {
            row["kind"] = json!("slot");
            row["region"] = json!(region);
            row["quality"] = json!(quality);
        }
        Of::Loop => row["kind"] = json!("loop"),
        Of::Radio => row["kind"] = json!("radio"),
    }
}

/// A country's main channels, in the order people know them ([`names::key`]s).
fn main_rank(c: &LiveChannel) -> Option<usize> {
    const MAIN: &[(&str, &[&str])] = &[
        ("GB", &[
            "bbc1", "bbc2", "itv1", "channel4", "channel5", "bbc3", "bbc4", "itv2", "itv3", "itv4", "e4", "more4",
            "film4", "sky1", "skyatlantic",
        ]),
        ("AU", &[
            "abctv", "abc", "seven", "7", "channel7", "channel9", "9", "nine", "channel10", "10", "ten", "sbs",
            "sbsviceland", "7mate", "72", "9gem", "9go", "10bold", "10peach",
        ]),
        ("US", &[
            "abc", "cbs", "nbc", "fox", "cw", "pbs", "hbo", "amc", "fx", "tnt", "tbs", "usanetwork", "comedycentral",
            "discoverychannel",
        ]),
        ("NZ", &["tvnz1", "tvnz2", "three", "3", "bravo", "duke", "skysport1"]),
        ("CA", &["cbc", "ctv", "global", "citytv", "ctv2", "tsn1", "sportsnet"]),
    ];
    let main = MAIN.iter().find(|m| m.0 == c.region)?.1;
    // The catalogue's name ("BBC One London") or the provider's, which the key was made from.
    [names::key(&c.name), c.key.rsplit(':').next()?.to_string()].iter().find_map(|name| {
        let name = match name.as_str() {
            "itv" => "itv1",
            "ch4" | "c4" => "channel4",
            "ch5" | "5" | "c5" => "channel5",
            "ch7" => "channel7",
            "ch9" => "channel9",
            "ch10" => "channel10",
            n => n,
        };
        main.iter().position(|k| *k == name)
    })
}

// ---- Pictures, last night and the 24/7 channels ------------------------------------------------------------------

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

/// The viewer's own catalogue by title. A title two films share says nothing without its year.
struct Titles {
    index: Arc<Index>,
    films: HashMap<String, Vec<i64>>,
    shows: HashMap<String, Vec<i64>>,
}

impl Titles {
    fn new(index: Arc<Index>) -> Self {
        let by_title = |all: &HashMap<i64, Info>| {
            let mut out: HashMap<String, Vec<i64>> = HashMap::new();
            for (id, i) in all {
                out.entry(names::words(&i.title)).or_default().push(*id);
            }
            out
        };
        Titles { films: by_title(&index.movies), shows: by_title(&index.tv), index }
    }

    fn find(&self, title: &str, year: Option<i64>, film: bool) -> Option<Value> {
        let (all, by_title) =
            if film { (&self.index.movies, &self.films) } else { (&self.index.tv, &self.shows) };
        let ids = by_title.get(&names::words(title))?;
        let id = match year {
            Some(y) => ids.iter().find(|id| all[id].year.is_some_and(|x| (x - y).abs() <= 1))?,
            None if ids.len() == 1 => &ids[0],
            None => return None,
        };
        let i = &all[id];
        let have = if film { self.index.films.contains_key(id) } else { self.index.shows.contains_key(id) };
        Some(json!({
            "id": id, "title": i.title, "year": i.year, "poster": i.poster, "backdrop": i.backdrop, "rating": i.rating,
            "have": have,
        }))
    }
}

/// A programme this long may be a film; a shorter one isn't.
const FILM: i64 = 70 * MINUTE;

pub(super) fn tv(core: &Core) -> Value {
    let now = now_ms();
    let empty = || json!({"art": {}, "past": {"region": null, "days": 0, "items": []}, "loops": [], "loading": true});
    let (stations, _) = core.api.live.stations(core);
    let Some(all) = core.api.whats_on.channels() else { return empty() };
    let regions = whats_on::regions(core);
    let saved = saved(core);
    let mine = |c: &LiveChannel| c.copies.iter().any(|k| saved.iter().any(|s| s.stream == *k));
    let titles = core.api.index().map(Titles::new);
    // A title as a film and as a show, as far as the catalogue knows it.
    let look = |title: &str| -> (Option<Value>, Option<Value>) {
        let Some(t) = &titles else { return (None, None) };
        let (bare, year) = bare_title(title);
        (t.find(&bare, year, true), t.find(&bare, year, false))
    };
    let guide = |c: &LiveChannel| {
        c.guides.iter().find_map(|g| stations.iter().find_map(|s| s.schedules.get(g))).map(Vec::as_slice).unwrap_or(&[])
    };

    let mut art = serde_json::Map::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for c in all.channels.iter().filter(|c| regions.is_empty() || regions.contains(&c.region) || mine(c)) {
        for (start, end, title) in guide(c).iter().filter(|p| p.1 > now - HOUR && p.0 < now + 9 * HOUR) {
            if !seen.insert(title) {
                continue;
            }
            let (film, show) = look(title);
            let film = film.filter(|_| end - start >= FILM);
            if film.is_some() || show.is_some() {
                art.insert(title.clone(), json!([film, show]));
            }
        }
    }

    // Last night: the evening of the first of the viewer's countries with anything to catch up on.
    let countries = if regions.is_empty() { ["GB", "US", "AU"].map(String::from).to_vec() } else { regions };
    let past = countries.iter().find_map(|region| {
        let offset = (region_hours(region) * HOUR as f64) as i64;
        let midnight = (now + offset).div_euclid(DAY) * DAY - offset;
        let (from, to) = (midnight - 7 * HOUR, midnight + HOUR);
        let kept = all.channels.iter().filter(|c| c.region == *region);
        let kept: Vec<_> = kept.filter_map(|c| Some((c, c.archive.as_ref()?))).collect();
        let mut found: Vec<((bool, usize, i64), Value)> = Vec::new();
        for (c, (copy, _)) in &kept {
            let rank = if mine(c) { Some(0) } else { main_rank(c).map(|r| r + 1) };
            let Some(rank) = rank else { continue };
            for (start, end, title) in guide(c) {
                if *start < from || *start >= to || *end > now || end - start < 25 * MINUTE {
                    continue;
                }
                let (film, show) = look(title);
                let info = film.filter(|_| end - start >= FILM).or(show).unwrap_or(Value::Null);
                found.push(((info["backdrop"].is_null(), rank, *start), json!({
                    "title": bare_title(title).0, "start": start, "end": end, "channel": c.name, "key": copy,
                    "art": info["backdrop"], "poster": info["poster"],
                })));
            }
        }
        found.sort_by_key(|f| f.0);
        let mut told = HashSet::new();
        found.retain(|f| told.insert(f.1["title"].as_str().unwrap_or("").to_string()));
        let back = kept.iter().map(|k| k.1 .1).max().unwrap_or(0);
        let items: Vec<Value> = found.into_iter().take(16).map(|f| f.1).collect();
        (!items.is_empty()).then(|| json!({"region": region, "days": back, "items": items}))
    });

    // The 24/7 channels, those the catalogue has a picture for first.
    let mut loops: Vec<Value> = all
        .loops
        .iter()
        .filter_map(|c| {
            let name = loop_name(&c.name);
            let (film, show) = look(&name);
            let info = show.or(film).unwrap_or(Value::Null);
            Some(json!({"name": name, "key": c.copies.first()?, "art": info["backdrop"], "poster": info["poster"]}))
        })
        .collect();
    loops.sort_by_key(|l| l["art"].is_null());
    let mut told = HashSet::new();
    loops.retain(|l| told.insert(names::key(l["name"].as_str().unwrap_or(""))));
    loops.truncate(200);

    json!({"art": art, "past": past.unwrap_or_else(|| empty()["past"].clone()), "loops": loops})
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
static CLOCKS: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);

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
    let offset = held.unwrap_or_else(|| {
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
            CLOCKS.lock().unwrap().get_or_insert_with(HashMap::new).insert(uid.to_string(), o);
        }
        offset.unwrap_or(0)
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
