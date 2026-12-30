//! What jaskTV has to watch before anything is added: broadcasters' own live streams, and films, each with its owner's
//! permission written beside it in free/channels.json and free/films.json. Nothing goes in without those words.
//!
//! The channels are a playlist of core's own ([`UID`]) and the films an add-on of core's own ([`ADDON`]), so everything
//! that is done with a playlist's channels and an add-on's films is done with these. Neither is ever written to an account.
//!
//! When they are shown: always, until someone turns them off ([`SETTING`]). With nothing else to watch from they are all of
//! Discovery (discovery.rs) and the only channels; beside a source of one's own they are one row of films on Home, and the
//! channels are in Live TV only if they were asked for ([`CHANNELS`]).
//!
//!  - GET  /api/free: `{on, chosen, channelsOn, full, films: [card], channels: [{key, name, about, what, logo, country, language}],
//!    discovery: {featured, shelves}}`. `full`: nothing else is here, and `discovery` is there only then. Asks nobody.
//!  - GET  /api/free/now: `{now: {channel's key: what is on}, event: card or null}`, for the channels with a guide. May wait
//!    for the channel's owner.
//!  - POST /api/free {"on", "channels"}: either or both.
use crate::link::Synced;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// The playlist's id, and its made-up address.
pub const UID: &str = "free";
const ADDRESS: &str = "free:channels";
/// The add-on's id. A real one's is ten hexadecimal digits.
pub const ADDON: &str = "free";
pub const SETTING: &str = "freeToWatch";
/// Whether the channels are in Live TV beside other playlists. Before there was this, [`SETTING`] turned on said so too.
pub const CHANNELS: &str = "freeChannels";
const NAME: &str = "Free channels";

#[derive(Deserialize, Debug)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub url: String,
    /// Two letters, "" for one that is for everywhere.
    #[serde(default)]
    pub country: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub logo: String,
    /// What it's filed under in the guide.
    pub group: String,
    pub about: String,
    /// The same in the few words that fit its card.
    pub what: String,
    pub owner: String,
    /// The owner's words that allow it, where they are and when they were read.
    pub words: String,
    pub evidence: String,
    pub checked: String,
}

#[derive(Deserialize, Debug)]
pub struct Film {
    pub id: String,
    pub title: String,
    pub year: i64,
    /// 0 in the file for one TMDB doesn't have: it's given a made-up number, the same each time.
    #[serde(default)]
    pub tmdb: i64,
    pub about: String,
    pub url: String,
    pub height: i32,
    pub seconds: i64,
    #[serde(default)]
    pub poster: String,
    #[serde(default)]
    pub backdrop: String,
    pub licence: String,
    pub words: String,
    pub evidence: String,
    pub checked: String,
}

pub fn channels() -> &'static [Channel] {
    static ALL: OnceLock<Vec<Channel>> = OnceLock::new();
    ALL.get_or_init(|| serde_json::from_str(include_str!("free/channels.json")).unwrap_or_default())
}

pub fn films() -> &'static [Film] {
    static ALL: OnceLock<Vec<Film>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all: Vec<Film> = serde_json::from_str(include_str!("free/films.json")).unwrap_or_default();
        for f in all.iter_mut().filter(|f| f.tmdb == 0) { f.tmdb = made_up(&f.id); }
        all
    })
}

fn made_up(id: &str) -> i64 {
    use sha2::{Digest, Sha256};
    let sum = Sha256::digest(format!("free|{id}").as_bytes());
    crate::api::MADE_UP + (u64::from_be_bytes(sum[..8].try_into().unwrap()) % (1 << 40)) as i64
}

pub fn film(tmdb: i64) -> Option<&'static Film> { films().iter().find(|f| f.tmdb == tmdb) }

fn chosen(s: &Synced, setting: &str) -> Option<bool> { s.settings.get(setting).and_then(Value::as_bool) }

/// Whether no playlist of the person's own is on.
fn alone(s: &Synced) -> bool { s.playlists.values().all(|p| p["enabled"] == false) }

/// Whether the films are shown: until they're turned off.
pub fn on(s: &Synced) -> bool { chosen(s, SETTING) != Some(false) }

/// Whether the channels were asked for beside other playlists.
fn channels_asked(s: &Synced) -> bool { chosen(s, CHANNELS).or(chosen(s, SETTING)) == Some(true) }

/// Whether the channels are in Live TV.
fn channels_on(s: &Synced) -> bool { on(s) && (alone(s) || channels_asked(s)) }

/// The settings to write for what was asked of POST /api/free.
pub fn changes(s: &Synced, asked: &Value) -> Vec<(&'static str, bool)> {
    let mut out = Vec::new();
    let channels = asked["channels"].as_bool();
    if let Some(on) = asked["on"].as_bool() {
        // Turned off and on again, the films mustn't bring channels that weren't there: what the one switch said of them
        // is written down before it is turned.
        if channels.is_none() && chosen(s, CHANNELS).is_none() { out.push((CHANNELS, channels_asked(s))); }
        out.push((SETTING, on));
    }
    out.extend(channels.map(|on| (CHANNELS, on)));
    out
}

fn playlist() -> Value { json!({ "uid": UID, "name": NAME, "kind": "M3U", "url": ADDRESS, "enabled": true }) }

impl Synced {
    /// The playlists there is something to watch from: the person's own, and the free channels while they're in Live TV.
    pub fn every_playlist(&self) -> BTreeMap<String, Value> {
        let mut all = self.playlists.clone();
        if !channels().is_empty() && channels_on(self) { all.insert(UID.into(), playlist()); }
        all
    }

    /// One of those.
    pub fn a_playlist(&self, uid: &str) -> Option<Value> {
        if uid == UID { return (!channels().is_empty() && channels_on(self)).then(playlist); }
        self.playlists.get(uid).cloned()
    }
}

/// Whether that is the free channels' address.
pub fn ours(url: &str) -> bool { url == ADDRESS }

/// The channels as a playlist's streams and categories (`Provider::fetch_m3u`).
pub fn lists() -> (Vec<Value>, Vec<Value>) {
    let streams = channels().iter().map(|c| json!({ "stream_id": c.id, "name": c.name, "category_id": c.group, "stream_icon": c.logo, "epg_channel_id": if c.url == NASA { c.id.as_str() } else { "" }, "url": c.url })).collect();
    let groups: std::collections::BTreeSet<&str> = channels().iter().map(|c| c.group.as_str()).collect();
    (streams, groups.into_iter().map(|g| json!({ "category_id": g, "category_name": g })).collect())
}

/// NASA has no channel that is always on: each event has its own address, in this list. It is the NASA channel's address
/// in free/channels.json, and [`playing`] turns it into the event's.
const NASA: &str = "https://plus.nasa.gov/wp-json/wp/v2/scheduled_video?per_page=20";

/// One of NASA's events, in seconds since 1970.
#[derive(Clone, Debug, PartialEq)]
struct Event { title: String, about: String, art: String, url: String, start: i64, end: i64 }

/// The events in NASA's answer, the first to start first. One without a time or an address isn't on yet.
fn events(answer: &Value) -> Vec<Event> {
    let time = |v: &Value| v.as_i64().or_else(|| v.as_str()?.trim().parse().ok()).filter(|t| *t > 0);
    let plain = |v: &Value| {
        let mut out = String::new();
        let mut tag = false;
        for c in v.as_str().unwrap_or("").chars() {
            match c { '<' => tag = true, '>' if tag => tag = false, _ if !tag => out.push(c), _ => {} }
        }
        let out = out.trim();
        quick_xml::escape::unescape(out).map(|t| t.into_owned()).unwrap_or_else(|_| out.to_string())
    };
    let mut all: Vec<Event> = answer.as_array().into_iter().flatten().filter_map(|e| {
        let (m, title) = (&e["meta"], plain(&e["title"]["rendered"]));
        let (start, end) = (time(&m["first_aired_date"])?, time(&m["end_aired_date"])?);
        let url = m["video-url"].as_str().filter(|u| u.starts_with("https://"))?.to_string();
        // As it is, the picture is 5 MB.
        let art = e["parsely"]["meta"]["image"]["url"].as_str().filter(|u| u.starts_with("https://") && !u.contains('?')).map(|u| format!("{u}?w=1280"));
        (end > start && !title.is_empty()).then(|| Event { title, about: plain(&e["content"]["rendered"]), art: art.unwrap_or_default(), url, start, end })
    }).collect();
    all.sort_by_key(|e| e.start);
    all
}

/// The event to show: the last to have started, on now or shown again until the next one.
fn showing(all: &[Event], now: i64) -> Option<&Event> { all.iter().rev().find(|e| e.start <= now) }

/// NASA's events, asked for at most every five minutes, and after a failure at most every half.
fn nasa() -> Result<Vec<Event>, String> {
    type Held = Option<(std::time::Instant, Result<Vec<Event>, String>)>;
    static HELD: std::sync::Mutex<Held> = std::sync::Mutex::new(None);
    let mut held = HELD.lock().unwrap();
    if let Some((at, said)) = held.as_ref() {
        if at.elapsed().as_secs() < if said.is_ok() { 300 } else { 30 } { return said.clone(); }
    }
    let agent = ureq::AgentBuilder::new().timeout_connect(std::time::Duration::from_secs(4)).timeout(std::time::Duration::from_secs(8)).user_agent("jaskTV").build();
    let said = agent.get(NASA).call().map_err(|_| "NASA's schedule can't be reached".to_string())
        .and_then(|r| r.into_json::<Value>().map_err(|_| "NASA's schedule can't be read".to_string()))
        .map(|v| events(&v));
    *held = Some((std::time::Instant::now(), said.clone()));
    said
}

/// Where a channel plays from now, given its address in the list. Without an answer from NASA it is left as it was,
/// which plays nothing.
pub fn playing(url: String) -> String {
    if url != NASA { return url; }
    let now = crate::link::now_ms() / 1000;
    nasa().ok().and_then(|all| showing(&all, now).map(|e| e.url.clone())).unwrap_or(url)
}

/// The free channels' guide, as XMLTV: NASA's events, and between them what is shown again.
pub fn guide() -> Result<String, String> {
    let id = channels().iter().find(|c| c.url == NASA).map(|c| c.id.as_str()).unwrap_or_default();
    Ok(guide_of(id, &nasa()?, crate::link::now_ms() / 1000))
}

/// What is on now, for the channels that say so, from the few events and not from a guide. Another channel that comes to
/// have a guide adds its line here.
pub fn now() -> Value {
    let id = channels().iter().find(|c| c.url == NASA).map(|c| c.id.as_str()).unwrap_or_default();
    now_of(&format!("live|{UID}|{id}"), &nasa().unwrap_or_default(), crate::link::now_ms() / 1000)
}

fn now_of(key: &str, all: &[Event], at: i64) -> Value {
    let Some(e) = showing(all, at) else { return json!({ "now": {}, "event": null }) };
    let live = at < e.end;
    let title = if live { e.title.clone() } else { format!("Replay: {}", e.title) };
    // As a title's card, for the featured banner: its key says that it's a channel's.
    let event = live.then(|| json!({ "key": key, "title": e.title, "overview": e.about, "backdrop": picture(&e.art, "w1280"), "status": "Live now" }));
    json!({ "now": { key: title }, "event": event })
}

fn guide_of(id: &str, all: &[Event], now: i64) -> String {
    use quick_xml::escape::escape;
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<tv>\n");
    let mut put = |from: i64, to: i64, title: &str, about: &str| if to > from {
        out += &format!("<programme start=\"{}\" stop=\"{}\" channel=\"{}\"><title>{}</title><desc>{}</desc></programme>\n",
            stamp(from), stamp(to), escape(id), escape(title), escape(about));
    };
    for (n, e) in all.iter().enumerate() {
        // The next one's start ends this one, as it does in `showing`.
        let next = all.get(n + 1).map_or(i64::MAX, |x| x.start);
        put(e.start, e.end.min(next), &e.title, &e.about);
        // Up to three days ahead: the guide is made again long before.
        if e.start <= now { put(e.end, next.min(now + 3 * 86_400), &format!("Replay: {}", e.title), &e.about); }
    }
    out + "</tv>\n"
}

/// XMLTV's way to write a time.
fn stamp(secs: i64) -> String {
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}{:02}{:02}{:02} +0000", rest / 3600, rest / 60 % 60, rest % 60)
}

fn picture(path: &str, size: &str) -> Value {
    if path.starts_with('/') { json!(format!("https://image.tmdb.org/t/p/{size}{path}")) } else if path.is_empty() { Value::Null } else { json!(path) }
}

/// A film's own poster: NASA's have none, only the still that is their wide picture.
fn poster(f: &Film, size: &str) -> Value { if f.poster == f.backdrop { Value::Null } else { picture(&f.poster, size) } }

/// How sharp the apps say a film is, as they count it: 300 for 1080 lines, 200 for 720, 100 under that. A film wider
/// than a screen has fewer lines at the same sharpness.
pub fn sharpness(height: i32) -> i32 {
    match height { h if h >= 1600 => 400, h if h >= 800 => 300, h if h >= 720 => 200, _ => 100 }
}

/// Who made it, in a word that fits a poster. In letters: NASA lets nobody use its emblem.
fn maker(f: &Film) -> &'static str { if f.evidence.contains("nasa.gov") { "NASA" } else if f.evidence.contains("blender.org") { "Blender" } else { "" } }

pub fn card(f: &Film) -> Value {
    json!({ "key": format!("movie:{}", f.tmdb), "title": f.title, "year": f.year, "tmdb": f.tmdb, "show": false, "overview": f.about,
        "poster": poster(f, "w342"), "backdrop": picture(&f.backdrop, "w1280"), "quality": Some(sharpness(f.height)).filter(|q| *q >= 200).unwrap_or(0), "genres": [], "originalLanguage": null, "nsfw": false, "owned": false, "maker": maker(f) })
}

/// What a title page has of a film when nobody else can be asked about it.
pub fn details(tmdb: i64) -> Option<Value> {
    let f = film(tmdb)?;
    Some(json!({ "tmdb": tmdb, "movie": true, "title": f.title, "year": f.year, "overview": f.about, "runtime": (f.seconds + 30) / 60,
        "poster": poster(f, "w500"), "backdrop": picture(&f.backdrop, "w1280"), "genres": [], "cast": [], "crew": [], "recommendations": [], "collection": [] }))
}

/// The films shown whose title has every word asked for.
pub fn found(s: &Synced, q: &str) -> Vec<Value> {
    let words: Vec<String> = q.to_lowercase().split_whitespace().map(String::from).collect();
    if words.is_empty() || !on(s) { return Vec::new(); }
    films().iter().filter(|f| { let t = f.title.to_lowercase(); words.iter().all(|w| t.contains(w)) }).map(card).collect()
}

/// `others`: there is something to watch from that isn't a playlist, or it isn't known yet whether there is.
pub fn answer(s: &Synced, others: bool) -> Value {
    let (shown, live) = (on(s), channels_on(s));
    let full = shown && alone(s) && !others;
    let channels: Vec<Value> = channels().iter().filter(|_| live).map(|c| json!({ "key": format!("live|{UID}|{}", c.id), "name": c.name, "about": c.about, "what": c.what,
        "logo": c.logo, "country": c.country, "language": c.language, "owner": c.owner })).collect();
    let films: Vec<Value> = films().iter().filter(|_| shown).map(card).collect();
    let discovery = if full { crate::discovery::free() } else { json!({}) };
    json!({ "on": shown, "chosen": chosen(s, SETTING).is_some(), "channelsOn": live, "full": full, "channels": channels, "films": films, "discovery": discovery })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Every one says who allows it, in whose words, where and when.
    #[test]
    fn nothing_is_there_without_its_owners_permission() {
        let said = |id: &str, words: &str, evidence: &str, checked: &str, url: &str| {
            assert!(words.trim().len() > 15 && evidence.starts_with("http") && checked.len() == 10 && url.starts_with("https://"), "{id}");
        };
        assert_eq!(serde_json::from_str::<Vec<Channel>>(include_str!("free/channels.json")).map(|c| c.len()).map_err(|e| e.to_string()), Ok(channels().len()));
        assert_eq!(serde_json::from_str::<Vec<Film>>(include_str!("free/films.json")).map(|c| c.len()).map_err(|e| e.to_string()), Ok(films().len()));
        for c in channels() { said(&c.id, &c.words, &c.evidence, &c.checked, &c.url); assert!(!c.owner.is_empty() && !c.id.contains('|') && !c.group.is_empty(), "{}", c.id);
            assert!(!c.what.is_empty() && c.what.chars().count() <= 28, "{}: too long for its card", c.id); }
        for f in films() { said(&f.id, &f.words, &f.evidence, &f.checked, &f.url); assert!(f.tmdb > 0 && f.seconds > 0 && !f.licence.is_empty() && !f.licence.contains("NC"), "{}", f.id); }
        assert_eq!(channels().iter().map(|c| &c.id).collect::<HashSet<_>>().len(), channels().len());
        assert_eq!(films().iter().map(|f| f.tmdb).collect::<HashSet<_>>().len(), films().len());
    }

    #[test]
    fn a_film_tmdb_does_not_have_gets_a_number_of_its_own() {
        for f in films().iter().filter(|f| f.id.starts_with("nasa-")) {
            assert!(f.tmdb >= crate::api::MADE_UP && f.tmdb < 1 << 53, "{}", f.id);
            assert_eq!(details(f.tmdb).unwrap()["title"], json!(f.title));
        }
    }

    /// The apps' own numbers, not the picture's lines: 720 read as one of theirs is "8K".
    #[test]
    fn a_film_says_no_more_than_it_is() {
        assert_eq!([360, 486, 608, 720, 804, 872, 1080, 1600, 2160].map(sharpness), [100, 100, 100, 200, 300, 300, 300, 400, 400]);
        for f in films() { assert!([0, 200, 300, 400].contains(&card(f)["quality"].as_i64().unwrap()), "{}", f.id); }
        let one = |id: &str| card(films().iter().find(|f| f.id == id).unwrap());
        assert_eq!((one("big-buck-bunny-2008")["quality"].as_i64(), one("glass-half-2015")["quality"].as_i64()), (Some(0), Some(300)));
        assert!(one("nasa-earth-in-4k")["poster"].is_null() && one("nasa-earth-in-4k")["backdrop"].is_string() && one("spring-2019")["poster"].is_string());
    }

    #[test]
    fn nasas_events_are_on_when_they_are_on_and_shown_again_after() {
        let one = |title: &str, start: Value, end: Value, url: &str| json!({ "title": { "rendered": title }, "content": { "rendered": "<p>Two walk &amp; work.</p>\n" },
            "meta": { "first_aired_date": start, "end_aired_date": end, "video-url": url }, "parsely": { "meta": { "image": { "url": "https://a/art.jpg" } } } });
        let all = events(&json!([
            one("Launch &#8217;27", json!("1798700000"), json!("1798703600"), "https://a/launch.m3u8"),
            one("Spacewalk", json!(1798542000), json!(1798570920), "https://a/walk.m3u8"),
            one("No address yet", json!("1798800000"), json!("1798803600"), ""),
        ]));
        assert_eq!(all.iter().map(|e| (e.title.as_str(), e.about.as_str())).collect::<Vec<_>>(), [("Spacewalk", "Two walk & work."), ("Launch \u{2019}27", "Two walk & work.")]);
        let at = |now| showing(&all, now).map(|e| e.url.as_str());
        assert_eq!([at(1798541999), at(1798542000), at(1798699999), at(1798700000)], [None, Some("https://a/walk.m3u8"), Some("https://a/walk.m3u8"), Some("https://a/launch.m3u8")]);

        assert_eq!(stamp(1798542000), "20261229110000 +0000");
        assert_eq!(crate::guides::xmltv_ms(&stamp(1798542000)), Some(1798542000 * 1000));
        let guide = guide_of("nasa", &all, 1798600000);
        assert_eq!(guide.matches("<programme ").count(), 3, "{guide}");
        assert!(guide.contains("start=\"20261229190200 +0000\" stop=\"20261231065320 +0000\" channel=\"nasa\"><title>Replay: Spacewalk</title>"), "{guide}");
        assert!(!guide.contains("Replay: Launch") && guide.contains("walk &amp; work"), "{guide}");
        assert_eq!(playing("https://a/other.m3u8".into()), "https://a/other.m3u8");

        // What is on now is the same event, a card for the banner only while it is live.
        let on = now_of("live|free|nasa", &all, 1798542000);
        assert_eq!((&on["now"]["live|free|nasa"], &on["event"]["title"], &on["event"]["key"]), (&json!("Spacewalk"), &json!("Spacewalk"), &json!("live|free|nasa")));
        assert_eq!((&on["event"]["backdrop"], &on["event"]["overview"]), (&json!("https://a/art.jpg?w=1280"), &json!("Two walk & work.")));
        let after = now_of("live|free|nasa", &all, 1798570920);
        assert_eq!((&after["now"]["live|free|nasa"], &after["event"]), (&json!("Replay: Spacewalk"), &Value::Null));
        assert_eq!(now_of("live|free|nasa", &[], 1798570920), json!({ "now": {}, "event": null }));
    }

    /// Nothing added: everything. A playlist: the films stay, the channels only if asked for. Turned off: nothing.
    #[test]
    fn beside_a_playlist_the_films_stay_and_the_channels_go() {
        let says = |s: &Synced| (on(s), channels_on(s), s.every_playlist().contains_key(UID), answer(s, false)["full"] == true);
        let mut s = Synced::default();
        assert_eq!(says(&s), (true, true, true, true));
        assert!(answer(&s, false)["discovery"]["featured"].as_array().is_some_and(|f| !f.is_empty()));
        assert_eq!((&answer(&s, true)["full"], &answer(&s, true)["discovery"]), (&json!(false), &json!({})), "an add-on is a source too");
        s.playlists.insert("p".into(), json!({ "enabled": false }));
        assert_eq!(says(&s), (true, true, true, true), "one that is off is none");
        s.playlists.insert("q".into(), json!({ "enabled": true }));
        assert_eq!(says(&s), (true, false, false, false));
        assert!(s.a_playlist("q").is_some() && s.a_playlist(UID).is_none() && !found(&s, "sintel").is_empty());
        s.settings.insert(SETTING.into(), json!(false));
        assert_eq!(says(&s), (false, false, false, false));
        assert!(answer(&s, false)["films"].as_array().unwrap().is_empty() && found(&s, "sintel").is_empty());
        s.playlists.clear();
        assert_eq!(says(&s), (false, false, false, false), "off is off with nothing added too");
    }

    /// Turned on before the channels had a switch of their own, it meant them as well, and still does.
    #[test]
    fn an_earlier_choice_keeps_its_meaning() {
        fn turn(s: &mut Synced, asked: Value) {
            for (k, on) in changes(s, &asked) { s.settings.insert(k.into(), json!(on)); }
        }
        let mut s = Synced::default();
        s.playlists.insert("q".into(), json!({ "enabled": true }));
        s.settings.insert(SETTING.into(), json!(true));
        assert!(on(&s) && channels_on(&s));
        turn(&mut s, json!({ "on": false }));
        assert!(!on(&s) && !channels_on(&s));
        turn(&mut s, json!({ "on": true }));
        assert!(on(&s) && channels_on(&s), "they were there before");

        s.settings.clear();
        turn(&mut s, json!({ "on": false }));
        turn(&mut s, json!({ "on": true }));
        assert!(on(&s) && !channels_on(&s), "off and on again brings no channels");
        turn(&mut s, json!({ "channels": true }));
        assert!(on(&s) && channels_on(&s));
        turn(&mut s, json!({ "channels": false }));
        assert!(on(&s) && !channels_on(&s));
        assert!(changes(&s, &json!({})).is_empty());
    }
}
