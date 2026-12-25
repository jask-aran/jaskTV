//! Live TV's sport: what's on for the sports the account follows, the scores, and which of its own streams and channels
//! show each game. Ported from the Compose app (SportsSchedule, EventMatcher, SportsFinder), with the same sources:
//! ESPN's public site API (undocumented: it can change without notice) for leagues, cricket and scores, Jolpica for
//! Formula 1 and MotoGP's own schedule. Requests carry nothing about the user or the provider.
//!
//!  - GET  /api/live/sports: {sports, followed, teams, regions, loading, events, later, extras}. Answers from what is
//!    held and refreshes what is due on a thread of its own, so a client asks again while `loading` is true.
//!  - GET  /api/live/teams?sport=nba: a league's teams, for picking favourites.
//!  - GET  /api/live/table?sport=nba: its standings.
//!  - POST /api/live/prefs {sports?, teams?, regions?}: the account's choices ("followedSports" and "liveRegions" are the
//!    Compose app's settings; "followedTeams" is new and other clients ignore it).
use super::channels::{self, re, Kind};
use super::live::{Airing, Station};
use std::io::Read;
use super::*;

const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;
/// Without an end time or a live flag, an event is over this long after it starts.
const PLAY_WINDOW: i64 = 5 * HOUR;
const MAX_BYTES: u64 = 8 << 20;

#[derive(Clone, Copy, PartialEq)]
enum Shape { League, Meeting, Series }

struct Sport { key: &'static str, label: &'static str, path: Option<&'static str>, shape: Shape, logo: Option<&'static str>, colour: &'static str,
    /// Words that name the sport in a guide title or an event slot.
    words: &'static [&'static str],
    /// Written "Away at Home", as US leagues are; elsewhere it's "Home v Away".
    at: bool }

macro_rules! sport {
    ($key:expr, $label:expr, $path:expr, $shape:ident, $logo:expr, $colour:expr, $at:expr, $words:expr) => {
        Sport { key: $key, label: $label, path: $path, shape: Shape::$shape, logo: $logo, colour: $colour, words: &$words, at: $at }
    };
}

static SPORTS: [Sport; 17] = [
    sport!("nba", "NBA", Some("basketball/nba"), League, Some("nba"), "1d428a", true, ["nba"]),
    sport!("cricket", "Cricket", None, Series, None, "1e6b3a", false, ["cricket", "bbl", "wbbl", "big bash", "ipl", "t20", "t10", "odi", "blackcaps", "sheffield shield", "ranji trophy", "the ashes"]),
    sport!("f1", "Formula 1", None, Meeting, Some("f1"), "b0120a", false, ["formula 1", "formula one", "f1"]),
    sport!("motogp", "MotoGP", None, Meeting, None, "8e1218", false, ["motogp", "moto gp"]),
    sport!("indycar", "IndyCar", Some("racing/irl"), Meeting, None, "1b3f8b", false, ["indycar", "indy car", "indy 500"]),
    sport!("ufc", "UFC", Some("mma/ufc"), League, Some("ufc"), "7a0a0a", false, ["ufc"]),
    sport!("nfl", "NFL", Some("football/nfl"), League, Some("nfl"), "013369", true, ["nfl"]),
    sport!("epl", "Premier League", Some("soccer/eng.1"), League, Some("leaguelogos/soccer/500-dark/23"), "3d195b", false, ["premier league"]),
    sport!("ucl", "Champions League", Some("soccer/uefa.champions"), League, Some("leaguelogos/soccer/500-dark/2"), "0a1a5c", false, ["champions league"]),
    sport!("aleague", "A-League Men", Some("soccer/aus.1"), League, Some("leaguelogos/soccer/500-dark/1308"), "2e3a46", false, ["a league"]),
    sport!("afl", "AFL", Some("australian-football/afl"), League, Some("teamlogos/leagues/500-dark/afl"), "0b2a4a", false, ["afl"]),
    sport!("nrl", "NRL", Some("rugby-league/3"), League, Some("teamlogos/leagues/500-dark/nrl"), "0b5e2b", false, ["nrl"]),
    sport!("nhl", "NHL", Some("hockey/nhl"), League, Some("nhl"), "2b2b2b", true, ["nhl"]),
    sport!("mlb", "MLB", Some("baseball/mlb"), League, Some("mlb"), "041e42", true, ["mlb"]),
    sport!("nascar", "NASCAR", Some("racing/nascar-premier"), Meeting, None, "13306b", false, ["nascar"]),
    sport!("ncaab", "College basketball", Some("basketball/mens-college-basketball"), League, None, "2e3a46", true, ["ncaa basketball", "college basketball"]),
    sport!("ncaaf", "College football", Some("football/college-football"), League, None, "2e3a46", true, ["ncaa football", "college football"]),
];

fn sport(key: &str) -> Option<&'static Sport> { SPORTS.iter().find(|s| s.key == key) }
fn league_logo(name: &str) -> String { format!("/img/i/{}.png", if name.contains('/') { name.to_string() } else { format!("teamlogos/leagues/500-dark/{name}") }) }

/// One side of a fixture. `names`: everything a provider might write for it, most specific first.
#[derive(Clone, Default, Debug)]
struct Side { id: String, name: String, short: String, names: Vec<String>, logo: Option<String>, colour: Option<String>, score: Option<String>, lines: Vec<String> }

#[derive(Clone, Default, Debug)]
struct Event {
    id: String, sport: &'static str, league: String, title: String, sides: Vec<Side>, start: i64, end: Option<i64>, live: bool, done: bool,
    /// "4th, 2:41", and the same for a big headline ("4th quarter, 2:41").
    detail: Option<String>, detail_long: Option<String>, close: bool,
    broadcasters: Vec<String>,
    /// For events without two sides: every group must be named, by any of its words.
    words: Vec<Vec<String>>,
    /// Sessions of one race weekend, or days of one match, share this.
    meeting: Option<String>, session: Option<String>,
    first_day: Option<i64>, days: i64,
    /// Top performers: (what, first side, second side).
    leaders: Vec<[String; 3]>,
}

#[derive(Clone, Default)]
struct Feed { events: Vec<Event>, /// The first thing after the week, where the source lists one.
    next: Option<(String, i64)>, /// The source answered (or there's a copy of its last answer).
    loaded: bool }

#[derive(Default)]
pub(super) struct Sports {
    feeds: Mutex<HashMap<&'static str, Feed>>,
    /// When each source was last asked, and whether that worked.
    asked: Mutex<HashMap<String, (i64, bool)>>,
    running: Arc<AtomicBool>,
}

// ---- reading the sources ---------------------------------------------------------------------------------------------

pub(super) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// (year, month, day) of a UTC day number.
pub(super) fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, doy - (153 * mp + 2) / 5 + 1)
}

/// "2026-12-25T06:30Z", with or without seconds, or with an offset ("+0000", "+01:00"), in ms.
fn iso_ms(text: &str) -> Option<i64> {
    let m = re!(r"^(\d{4})-(\d\d)-(\d\d)T(\d\d):(\d\d)(?::(\d\d))?(?:\.\d+)?(Z|[+-]\d\d:?\d\d)$").captures(text.trim())?;
    let n = |i: usize| m.get(i).and_then(|x| x.as_str().parse::<i64>().ok()).unwrap_or(0);
    let zone = m.get(7)?.as_str();
    let offset = if zone == "Z" { 0 } else {
        let digits: String = zone[1..].chars().filter(char::is_ascii_digit).collect();
        let minutes = digits[..2].parse::<i64>().ok()? * 60 + digits[2..].parse::<i64>().ok()?;
        if zone.starts_with('-') { -minutes } else { minutes }
    };
    Some((days_from_civil(n(1), n(2), n(3)) * 1440 + n(4) * 60 + n(5) - offset) * MIN + n(6) * 1000)
}

fn some(v: &Value) -> Option<String> { v.as_str().map(str::trim).filter(|s| !s.is_empty() && *s != "null").map(str::to_string) }
fn list(v: &Value) -> &[Value] { v.as_array().map(Vec::as_slice).unwrap_or(&[]) }

/// A logo through core's image cache, so a browser client needs nothing from another site; drawn for a dark page
/// where there is one (images.rs falls back to the plain one).
fn logo(v: &Value) -> Option<String> {
    let url = some(v)?;
    Some(url.strip_prefix("https://a.espncdn.com/").filter(|p| p.starts_with("i/")).map(|p| format!("/img/{}", p.replace("/500/", "/500-dark/"))).unwrap_or(url))
}

fn colour(v: &Value) -> Option<String> { some(v).map(|c| c.trim_start_matches('#').to_lowercase()).filter(|c| c.len() == 6 && c.bytes().all(|b| b.is_ascii_hexdigit()) && c != "000000") }

/// Names a side might go by: "Adelaide Strikers Women" is also written "Adelaide Strikers".
fn variants(names: &[Option<String>]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names.iter().flatten() {
        for n in [name.as_str(), name.trim_end_matches(" Women").trim_end_matches(" Men").trim_end_matches(" W")] {
            if n.len() >= 3 && !(n.contains('-') && n.len() <= 5) && !out.iter().any(|o| o == n) { out.push(n.to_string()); }
        }
    }
    out
}

fn side(v: &Value) -> Side {
    let team = if v["team"].is_object() { &v["team"] } else if v["athlete"].is_object() { &v["athlete"] } else { v };
    let (full, short) = (some(&team["displayName"]), some(&team["shortDisplayName"]));
    let names = variants(&[full.clone(), short.clone(), some(&team["name"])]);
    let name = full.or_else(|| names.first().cloned()).unwrap_or_default();
    Side {
        id: some(&team["id"]).or_else(|| some(&v["id"])).unwrap_or_default(), short: short.unwrap_or_else(|| name.clone()), name, names,
        logo: logo(&team["logo"]).or_else(|| logo(&team["logos"][0]["href"])), colour: colour(&team["color"]),
        score: some(&v["score"]).or_else(|| v["score"]["displayValue"].as_str().map(str::to_string)),
        lines: list(&v["linescores"]).iter().map(|l| some(&l["displayValue"]).unwrap_or_else(|| l["value"].as_f64().map(|n| format!("{n:.0}")).unwrap_or_default())).collect(),
    }
}

fn ordinal(n: i64) -> String { format!("{n}{}", match n { 1 => "st", 2 => "nd", 3 => "rd", _ => "th" }) }

/// A tight finish, by each sport's own measure.
fn close_game(sport: &str, status: &Value, sides: &[Side]) -> bool {
    let score = |i: usize| sides.get(i).and_then(|s| s.score.as_ref()).and_then(|s| s.parse::<i64>().ok());
    let (Some(a), Some(b)) = (score(0), score(1)) else { return false };
    let (gap, period, clock) = ((a - b).abs(), status["period"].as_i64().unwrap_or(0), status["clock"].as_f64().unwrap_or(0.0));
    match sport {
        "nba" => period >= 4 && gap <= 5 && clock <= 300.0,
        "ncaab" => period >= 2 && gap <= 5 && clock <= 300.0,
        "nfl" | "ncaaf" => period >= 4 && gap <= 8 && clock <= 600.0,
        "nhl" => period >= 3 && gap <= 1 && clock <= 600.0,
        "mlb" => period >= 8 && gap <= 1,
        "afl" => period >= 4 && gap <= 9,
        "epl" | "ucl" | "aleague" => clock >= 75.0 * 60.0 && gap <= 1,
        "nrl" => period >= 2 && clock >= 60.0 * 60.0 && gap <= 6,
        _ => false,
    }
}

fn broadcasters(c: &Value) -> Vec<String> {
    let mut names: Vec<String> = list(&c["geoBroadcasts"]).iter().filter(|b| b["type"]["shortName"] != "Radio").filter_map(|b| some(&b["media"]["shortName"])).collect();
    names.extend(list(&c["broadcasts"]).iter().flat_map(|b| list(&b["names"])).filter_map(some));
    let mut seen = HashSet::new();
    names.retain(|n| seen.insert(n.clone()));
    names
}

/// ESPN's scoreboard for a league, one day (or, for UFC, the next card).
fn parse_scoreboard(sp: &'static Sport, root: &Value) -> Vec<Event> {
    let league = some(&root["leagues"][0]["name"]).unwrap_or_else(|| sp.label.into());
    list(&root["events"]).iter().filter_map(|e| {
        let bouts = list(&e["competitions"]);
        // A fight card's last bout is its main event.
        let c = if sp.key == "ufc" { bouts.last()? } else { bouts.first()? };
        let start = iso_ms(e["date"].as_str()?)?;
        let status = if c["status"].is_object() { &c["status"] } else { &e["status"] };
        let state = if sp.key == "ufc" && bouts.iter().any(|b| b["status"]["type"]["state"] == "in") { "in" } else { status["type"]["state"].as_str().unwrap_or("pre") };
        let mut raw: Vec<&Value> = list(&c["competitors"]).iter().collect();
        if sp.at { raw.sort_by_key(|v| v["homeAway"] == "home"); } else { raw.sort_by_key(|v| v["homeAway"] == "away"); }
        let mut sides: Vec<Side> = raw.iter().map(|v| side(v)).collect();
        if sp.key == "ufc" {
            for s in &mut sides {
                let last = s.name.split(' ').next_back().unwrap_or("").to_string();
                s.short = last.clone();
                if last.len() >= 4 && !s.names.contains(&last) { s.names.push(last); }
                s.score = None;
            }
        }
        if state == "pre" { for s in &mut sides { s.score = None; s.lines.clear(); } }
        let period = status["period"].as_i64().unwrap_or(0);
        let clock = status["displayClock"].as_str().unwrap_or("");
        let short = some(&status["type"]["shortDetail"]);
        // "2:41 - 4th" reads "4th, 2:41".
        let detail = (state != "pre").then(|| short.map(|d| d.split_once(" - ").map(|(clock, period)| format!("{period}, {clock}")).unwrap_or(d))).flatten();
        let quarters = matches!(sp.key, "nba" | "nfl" | "ncaaf" | "afl") && (1..=4).contains(&period);
        let detail_long = if state == "in" && quarters && clock.contains(':') { Some(format!("{} quarter, {clock}", ordinal(period))) } else { detail.clone() };
        // Performers of the game itself; before it starts ESPN lists season averages there.
        let leaders = if state == "pre" { vec![] } else {
            let of = |v: &&Value, name: &Value| list(&v["leaders"]).iter().find(|l| &l["name"] == name)
                .and_then(|l| Some(format!("{}, {}", some(&l["leaders"][0]["athlete"]["shortName"]).or_else(|| some(&l["leaders"][0]["athlete"]["displayName"]))?, some(&l["leaders"][0]["displayValue"])?)));
            raw.first().zip(raw.get(1)).map(|(a, b)| list(&a["leaders"]).iter().filter(|l| l["name"] != "rating").filter_map(|l| {
                Some([some(&l["displayName"])?, of(a, &l["name"])?, of(b, &l["name"])?])
            }).take(4).collect()).unwrap_or_default()
        };
        let mut name = some(&e["name"]).unwrap_or_default();
        if sides.len() == 2 { name = format!("{} {} {}", sides[0].short, if sp.at { "at" } else { "v" }, sides[1].short); }
        // "UFC 336: Van vs. Kape": a numbered card is also named by its number.
        let words = if sp.key == "ufc" { some(&e["name"]).and_then(|n| n.split(':').next().map(str::to_string)).filter(|n| n.bytes().any(|b| b.is_ascii_digit())).map(|n| vec![vec![n]]).unwrap_or_default() } else { vec![] };
        let note = list(&c["notes"]).iter().find_map(|n| some(&n["headline"]));
        Some(Event {
            id: format!("espn:{}:{}", sp.key, e["id"].as_str().unwrap_or("")), sport: sp.key, league: league.clone(), title: name, start, end: None,
            live: state == "in", done: state == "post", close: state == "in" && close_game(sp.key, status, &sides), sides, detail, detail_long,
            broadcasters: broadcasters(c), words, session: if sp.key == "ufc" { some(&e["name"]).and_then(|n| n.split(':').next().map(str::to_string)) } else { note }, leaders, days: 1, ..Default::default()
        })
    }).collect()
}

/// Words a provider uses for a racing session, any of which names it.
fn session_words(name: &str) -> Vec<String> {
    let n = name.to_lowercase();
    let words: &[&str] = if n.starts_with("fp") || n.contains("practice") { return vec!["practice".into(), n.replace(' ', "")] }
        else if n.contains("sprint q") || n.contains("shootout") { &["sprint qualifying", "sprint shootout", "sprint quali"] }
        else if n.contains("sprint") || n == "spr" { &["sprint"] }
        else if n.contains("qual") || n.starts_with('q') { &["qualifying", "quali"] }
        else { &["race", "grand prix", "gp"] };
    words.iter().map(|w| w.to_string()).collect()
}

/// ESPN's racing scoreboard: each competition of the meeting is a session.
fn parse_racing(sp: &'static Sport, root: &Value) -> Vec<Event> {
    let league = some(&root["leagues"][0]["name"]).unwrap_or_else(|| sp.label.into());
    list(&root["events"]).iter().flat_map(|e| {
        let name = some(&e["name"]).unwrap_or_default();
        let place = name.rsplit_once(" at ").or_else(|| name.rsplit_once(" of ")).map(|(_, p)| p.trim().to_string()).unwrap_or_else(|| name.clone());
        let sessions = list(&e["competitions"]);
        sessions.iter().filter_map(|c| {
            let start = iso_ms(c["date"].as_str()?)?;
            let session = some(&c["type"]["abbreviation"]).unwrap_or_else(|| "Race".into());
            let mut words = vec![sp.words.iter().map(|w| w.to_string()).chain([league.clone()]).collect::<Vec<_>>(), vec![place.clone(), name.clone()]];
            if sessions.len() > 1 { words.push(session_words(&session)); }
            Some(Event {
                id: format!("espn:{}:{}:{}", sp.key, e["id"].as_str().unwrap_or(""), c["id"].as_str().unwrap_or("")), sport: sp.key, league: league.clone(),
                title: name.clone(), start, live: c["status"]["type"]["state"] == "in", done: c["status"]["type"]["state"] == "post", broadcasters: broadcasters(c), words,
                meeting: Some(format!("{}:{}", sp.key, e["id"].as_str().unwrap_or(""))), session: Some(session), days: 1, ..Default::default()
            })
        }).collect::<Vec<_>>()
    }).collect()
}

/// Formula 1 from Jolpica. The schedule gives no end: a session's usual length plus a little for delays.
fn parse_f1(root: &Value) -> Vec<Event> {
    const FIELDS: [(&str, &str, i64); 8] = [("FirstPractice", "Practice 1", 70), ("SecondPractice", "Practice 2", 70), ("ThirdPractice", "Practice 3", 70), ("SprintQualifying", "Sprint qualifying", 60),
        ("SprintShootout", "Sprint qualifying", 60), ("Sprint", "Sprint", 60), ("Qualifying", "Qualifying", 80), ("Race", "Race", 150)];
    list(&root["MRData"]["RaceTable"]["Races"]).iter().flat_map(|race| {
        let name = some(&race["raceName"]).unwrap_or_default();
        let place = name.replace("Grand Prix", "").trim().to_string();
        let id = format!("f1:{}:{}", race["season"].as_str().unwrap_or(""), race["round"].as_str().unwrap_or(""));
        FIELDS.iter().filter_map(|(field, session, minutes)| {
            let item = if *field == "Race" { race } else { &race[*field] };
            // A date with no time must never read as midnight.
            let start = iso_ms(&format!("{}T{}", item["date"].as_str()?, item["time"].as_str()?))?;
            Some(Event {
                id: format!("{id}:{session}"), sport: "f1", league: "Formula 1".into(), title: name.clone(), start, end: Some(start + minutes * MIN),
                words: vec![vec![place.clone(), name.clone()], session_words(session)], meeting: Some(id.clone()), session: Some(session.to_string()), days: 1, ..Default::default()
            })
        }).collect::<Vec<_>>()
    }).collect()
}

/// MotoGP's own schedule: every premier-class session of each Grand Prix.
fn parse_motogp(root: &Value) -> Vec<Event> {
    list(root).iter().filter(|gp| gp["kind"] == "GP").flat_map(|gp| {
        let place = some(&gp["additional_name"]).map(|p| p.split(' ').map(|w| { let mut c = w.chars(); c.next().map(|f| f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase()).unwrap_or_default() }).collect::<Vec<_>>().join(" "));
        let title = place.as_ref().map(|p| format!("{p} Grand Prix")).unwrap_or_else(|| some(&gp["name"]).unwrap_or_default());
        let places: Vec<String> = [place, some(&gp["circuit"]["country"])].into_iter().flatten().collect();
        let id = format!("motogp:{}", gp["id"].as_str().unwrap_or(""));
        list(&gp["broadcasts"]).iter().filter(|b| b["type"] == "SESSION" && b["category"]["acronym"] == "MGP" && b["shortname"] != "WUP").filter_map(|b| {
            let short = b["shortname"].as_str().unwrap_or("");
            let session = match short { "FP1" => "Practice 1", "FP2" => "Practice 2", "PR" => "Practice", "Q1" => "Qualifying 1", "Q2" => "Qualifying 2", "SPR" => "Sprint", "RAC" => "Race", _ => b["name"].as_str().unwrap_or("Session").trim() };
            Some(Event {
                id: format!("motogp:{}", b["id"].as_str().unwrap_or("")), sport: "motogp", league: "MotoGP".into(), title: title.clone(), start: iso_ms(b["date_start"].as_str()?)?,
                end: b["date_end"].as_str().and_then(iso_ms), live: b["live"] == true || b["status"] == "STARTED", done: b["status"] == "FINISHED",
                words: vec![vec!["MotoGP".into(), "Moto GP".into()], places.clone(), session_words(short)], meeting: Some(id.clone()), session: Some(session.to_string()), days: 1, ..Default::default()
            })
        }).collect::<Vec<_>>()
    }).collect()
}

/// ESPN's all-cricket feed. A match over several days stays "in" between days with the summary "Stumps": then it isn't
/// on, and its next day's play is what's coming.
fn parse_cricket(root: &Value, now: i64) -> Vec<Event> {
    list(&root["sports"][0]["leagues"]).iter().flat_map(|l| {
        let league = some(&l["name"]).unwrap_or_default();
        list(&l["events"]).iter().filter_map(|e| {
            let start = iso_ms(e["date"].as_str()?)?;
            let end = e["endDate"].as_str().and_then(iso_ms);
            let status = e["status"].as_str().unwrap_or("pre");
            // The feed's end is the last day plus one, at 23:59: a Test runs three days or more.
            let days = end.filter(|end| end - start > 3 * DAY).map_or(1, |end| (end - start) / DAY);
            let stumps = status == "in" && some(&e["summary"]).is_some_and(|s| s.to_lowercase().starts_with("stumps"));
            let today = (now - start).max(0) / DAY;
            let over = stumps && today + 1 >= days;
            let day = if days > 1 && status != "pre" { (today + i64::from(stumps && !over)).min(days - 1) } else { 0 };
            let mut overs = None;
            let sides: Vec<Side> = list(&e["competitors"]).iter().map(|v| {
                let mut s = side(v);
                // "14/0 (4.2/90 ov)": the score, and how far through they are.
                if let Some(text) = s.score.take() {
                    let (runs, rest) = text.split_once(" (").map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or((text, String::new()));
                    if let Some(o) = re!(r"^([\d.]+)(/\d+)? ov").captures(&rest) { overs = Some(format!("{} overs", &o[1])); }
                    s.score = Some(runs).filter(|r| !r.is_empty());
                }
                s
            }).collect();
            let what = some(&e["title"]).or_else(|| some(&e["description"]).and_then(|d| d.split(',').next().map(str::to_string))).map(|w| w.split(" (").next().unwrap_or("").to_string());
            let playing = status == "in" && !stumps;
            let part = (days > 1 && status != "pre").then(|| format!("Day {}", day + 1));
            let detail = if playing { [part.clone(), overs].into_iter().flatten().reduce(|a, b| format!("{a}, {b}")) } else if stumps { part.clone().map(|p| format!("{p}, stumps")) }
                else if status == "post" { some(&e["fullStatus"]["summary"]) } else { None };
            let title = if sides.len() == 2 { format!("{} v {}", sides[0].short, sides[1].short) } else { some(&e["name"]).unwrap_or_default() };
            let series = re!(r"\s+\d{4}(/\d{2,4})?$").replace(&league, "").trim().to_string();
            Some(Event {
                id: format!("espn:cricket:{}", e["id"].as_str().unwrap_or("")), sport: "cricket", league: series, title, sides, start: start + day * DAY, end: if days > 1 { None } else { end },
                live: playing, done: status == "post" || over, detail_long: detail.clone(), detail, meeting: (days > 1).then(|| format!("cricket:{}", e["id"].as_str().unwrap_or(""))),
                session: what, first_day: (days > 1).then_some(start), days, ..Default::default()
            })
        }).collect::<Vec<_>>()
    }).collect()
}

/// A match worth showing without a stream: between Test nations, or in one of the big leagues.
fn big_cricket(e: &Event) -> bool {
    const NATIONS: [&str; 12] = ["afghanistan", "australia", "bangladesh", "england", "india", "ireland", "new zealand", "pakistan", "south africa", "sri lanka", "west indies", "zimbabwe"];
    let nation = |s: &Side| { let name = s.name.to_lowercase(); NATIONS.contains(&name.trim_end_matches(" women")) };
    let league = e.league.to_lowercase();
    e.sides.len() == 2 && e.sides.iter().all(nation) || ["big bash", "indian premier league", "women's premier league", "the hundred", "sa20", "sheffield shield", "world cup", "champions trophy"].iter().any(|l| league.contains(l))
}

/// The first dated thing a source lists after `from`: ESPN's season calendar.
fn calendar_next(root: &Value, from: i64) -> Option<(String, i64)> {
    list(&root["leagues"][0]["calendar"]).iter().filter_map(|c| match c.as_str() {
        Some(day) => Some((String::new(), iso_ms(day)?)),
        None => Some((some(&c["label"])?, iso_ms(c["startDate"].as_str()?)?)),
    }).filter(|(_, at)| *at > from).min_by_key(|(_, at)| *at)
}

// ---- keeping them fresh ----------------------------------------------------------------------------------------------

impl Sports {
    /// The body at `url`, from the copy on disk while it's fresh; else fetched, falling back to that copy.
    fn fetch(&self, dir: &std::path::Path, agent: &ureq::Agent, name: &str, url: &str, now: i64, fresh: i64) -> Option<Value> {
        let file = dir.join(format!("{name}.json"));
        let age = file.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(i64::MAX, |d| now - d.as_millis() as i64);
        let read = || std::fs::read(&file).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        if age < fresh { if let Some(v) = read() { return Some(v); } }
        // A source that just failed is left alone for a minute.
        if self.asked.lock().unwrap().get(name).is_some_and(|(at, ok)| !ok && now - at < MIN) { return read(); }
        let mut body = Vec::new();
        let answer = agent.get(url).call().ok().and_then(|r| r.into_reader().take(MAX_BYTES).read_to_end(&mut body).ok())
            .and_then(|_| serde_json::from_slice::<Value>(&body).ok());
        self.asked.lock().unwrap().insert(name.to_string(), (now, answer.is_some()));
        match answer {
            Some(v) => { let _ = std::fs::write(&file, &body); Some(v) }
            None => read(),
        }
    }

    fn load(&self, dir: &std::path::Path, agent: &ureq::Agent, sp: &'static Sport, now: i64, live: bool) -> Option<Feed> {
        let soon = if live { 45_000 } else { 10 * MIN };
        let site = |path: &str| format!("https://site.api.espn.com/apis/site/v2/sports/{path}/scoreboard");
        let week = now + 7 * DAY;
        let year = civil(now / DAY).0;
        let first_after = |events: &[Event]| events.iter().filter(|e| e.start > week).min_by_key(|e| e.start).map(|e| (e.title.clone(), e.start));
        match (sp.key, sp.shape, sp.path) {
            ("f1", ..) | ("motogp", ..) => {
                let mut events = Vec::new();
                let mut loaded = false;
                for y in [year, year + 1] {
                    let url = if sp.key == "f1" { format!("https://api.jolpi.ca/ergast/f1/{y}/races/?limit=100") } else { format!("https://api.pulselive.motogp.com/motogp/v1/events?seasonYear={y}") };
                    if let Some(v) = self.fetch(dir, agent, &format!("{}-{y}", sp.key), &url, now, 6 * HOUR) { loaded = true; events.extend(if sp.key == "f1" { parse_f1(&v) } else { parse_motogp(&v) }); }
                }
                loaded.then(|| Feed { next: first_after(&events), events, loaded })
            }
            ("cricket", ..) => {
                // The feed alone has what's on; asked by day, it has the week. A Test is in each of its days'.
                const URL: &str = "https://site.web.api.espn.com/apis/v2/scoreboard/header?sport=cricket";
                let mut events = parse_cricket(&self.fetch(dir, agent, "cricket", URL, now, soon)?, now);
                let mut seen: HashSet<String> = events.iter().map(|e| e.id.clone()).collect();
                for offset in 0..=7 {
                    let (y, m, d) = civil(now / DAY + offset);
                    let day = format!("{y}{m:02}{d:02}");
                    let fresh = if offset == 0 { 10 * MIN } else { 6 * HOUR };
                    let Some(v) = self.fetch(dir, agent, &format!("cricket-{day}"), &format!("{URL}&dates={day}"), now, fresh) else { continue };
                    events.extend(parse_cricket(&v, now).into_iter().filter(|e| seen.insert(e.id.clone())));
                }
                Some(Feed { events, next: None, loaded: true })
            }
            (key, Shape::Meeting, Some(path)) => self.fetch(dir, agent, key, &site(path), now, soon).map(|v| Feed { events: parse_racing(sp, &v), next: calendar_next(&v, week), loaded: true }),
            ("ufc", _, Some(path)) => self.fetch(dir, agent, "ufc", &site(path), now, soon).map(|v| {
                let events = parse_scoreboard(sp, &v);
                Feed { next: calendar_next(&v, week).or_else(|| first_after(&events)), events, loaded: true }
            }),
            (key, _, Some(path)) => {
                // ESPN refuses date ranges, so one request a day: yesterday (its days are US ones) to a week on.
                let (mut events, mut next, mut loaded) = (Vec::new(), None, false);
                for offset in -1..=7 {
                    let (y, m, d) = civil(now / DAY + offset);
                    let day = format!("{y}{m:02}{d:02}");
                    let fresh = if offset <= 0 { soon } else { 6 * HOUR };
                    let Some(v) = self.fetch(dir, agent, &format!("{key}-{day}"), &format!("{}?dates={day}&limit=200", site(path)), now, fresh) else { continue };
                    loaded = true;
                    events.extend(parse_scoreboard(sp, &v));
                    if next.is_none() { next = calendar_next(&v, week); }
                }
                loaded.then_some(Feed { events, next, loaded })
            }
            _ => None,
        }
    }

    /// Starts a refresh of what's due for `keys` unless one is running. Whether anything is still to come.
    fn refresh(core: &Core, keys: Vec<&'static str>) -> bool {
        let me = &core.api.sports;
        let now = now_ms();
        let due: Vec<(&'static Sport, bool)> = keys.iter().filter_map(|k| sport(k)).filter_map(|sp| {
            let live = me.feeds.lock().unwrap().get(sp.key).is_some_and(|f| f.events.iter().any(|e| is_live(e, now)));
            let last = me.asked.lock().unwrap().get(&format!("feed:{}", sp.key)).map_or(0, |a| a.0);
            (now - last >= if live { 45_000 } else { 5 * MIN }).then_some((sp, live))
        }).collect();
        let waiting = || { let feeds = me.feeds.lock().unwrap(); keys.iter().any(|k| !feeds.get(k).is_some_and(|f| f.loaded)) };
        if due.is_empty() { return waiting() && me.running.load(Ordering::SeqCst); }
        if me.running.swap(true, Ordering::SeqCst) { return waiting(); }
        let running = me.running.clone();
        let (held, dir) = (me.clone(), core.api.dir.join("sports"));
        let worker = std::thread::Builder::new().name("jasktv-sports".into()).spawn(move || {
            let _ = std::fs::create_dir_all(&dir);
            let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(8)).timeout(Duration::from_secs(15)).user_agent("Mozilla/5.0").build();
            let next = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|scope| for _ in 0..4.min(due.len()) {
                scope.spawn(|| while let Some((sp, live)) = due.get(next.fetch_add(1, Ordering::SeqCst)) {
                    let me = &held;
                    let feed = me.load(&dir, &agent, sp, now, *live);
                    me.asked.lock().unwrap().insert(format!("feed:{}", sp.key), (now, feed.is_some()));
                    let mut feeds = me.feeds.lock().unwrap();
                    match feed { Some(f) => { feeds.insert(sp.key, f); } None => { feeds.entry(sp.key).or_default().loaded = true; } }
                });
            });
            // Days gone by aren't asked for again.
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                if e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(10 * 86_400)) { let _ = std::fs::remove_file(e.path()); }
            }
            running.store(false, Ordering::SeqCst);
        });
        if worker.is_err() { me.running.store(false, Ordering::SeqCst); }
        waiting()
    }
}

/// On air by the schedule: from ten minutes before the start to the end (or a sport-length guess), unless it's over.
fn is_live(e: &Event, now: i64) -> bool {
    !is_done(e, now) && (e.live || (now >= e.start - 10 * MIN && now < e.end.unwrap_or(e.start + PLAY_WINDOW).min(e.start + PLAY_WINDOW) && sport(e.sport).is_some_and(|s| s.shape == Shape::Meeting)))
}
fn is_done(e: &Event, now: i64) -> bool { e.done || (!e.live && (e.end.is_some_and(|end| now >= end) || e.start + PLAY_WINDOW < now)) }

// ---- which of the account's streams show it ----------------------------------------------------------------------------

/// Lowercase words with single spaces and one at each end, so a name is found whole.
pub(super) fn fold(text: &str) -> String {
    let mut out = String::from(" ");
    for c in channels::plain(text).to_lowercase().chars() {
        if c == '\'' || c == '`' || c == '’' { continue; }
        if c.is_ascii_alphanumeric() { out.push(c); } else if !out.ends_with(' ') { out.push(' '); }
    }
    if !out.ends_with(' ') { out.push(' '); }
    out
}

fn mentions(folded: &str, name: &str) -> bool { let n = fold(name); n.len() >= 4 && folded.contains(&n) }

/// The names of an event, folded once for testing against thousands of slots.
struct Needles { sides: Vec<Vec<String>>, words: Vec<Vec<String>>, session: Option<&'static str>, day: i64 }

impl Needles {
    fn new(e: &Event) -> Self {
        let f = |names: &[String]| names.iter().map(|n| fold(n)).filter(|n| n.len() >= 5).collect::<Vec<_>>();
        Needles { sides: if e.sides.len() >= 2 { e.sides.iter().map(|s| f(&s.names)).collect() } else { vec![] },
            words: e.words.iter().map(|w| w.iter().map(|x| fold(x)).filter(|x| x.len() >= 4).collect()).collect(),
            session: e.session.as_deref().filter(|_| sport(e.sport).is_some_and(|s| s.shape == Shape::Meeting)).and_then(session_of), day: e.start.div_euclid(DAY) }
    }
    fn named(&self, folded: &str) -> bool {
        let all = |groups: &[Vec<String>]| !groups.is_empty() && groups.iter().all(|g| g.iter().any(|n| folded.contains(n.as_str())));
        all(&self.sides) || all(&self.words)
    }
}

/// The UTC day a slot's name carries, if any ("2026-12-25", "25-12-2026", "Dec 25", "25 Dec").
fn slot_day(name: &str, year: i64) -> Option<i64> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let n = |t: &str| t.parse::<i64>().ok();
    let month = |t: &str| MONTHS.iter().position(|m| t.to_lowercase().starts_with(m)).map(|i| i as i64 + 1);
    let real = |y: i64, m: i64, d: i64| ((1..=12).contains(&m) && (1..=31).contains(&d)).then(|| days_from_civil(y, m, d));
    if let Some(m) = re!(r"\b(20\d\d)-(\d\d)-(\d\d)\b").captures(name) { return real(n(&m[1])?, n(&m[2])?, n(&m[3])?); }
    if let Some(m) = re!(r"\b(\d\d)-(\d\d)-(20\d\d)\b").captures(name) { return real(n(&m[3])?, n(&m[2])?, n(&m[1])?); }
    if let Some(m) = re!(r"(?i)\b(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]*\.? (\d{1,2})\b").captures(name) { return real(year, month(&m[1])?, n(&m[2])?); }
    if let Some(m) = re!(r"(?i)\b(\d{1,2}) (Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]*\b").captures(name) { return real(year, month(&m[2])?, n(&m[1])?); }
    None
}

#[derive(Clone, Copy, PartialEq)]
enum SlotState { Idle, Ended, Replay, Next, Named }

/// What a slot's own name says about it. Only a hint: times come from the schedule.
fn slot_state(name: &str, category: &str) -> SlotState {
    if re!(r"(?i)^\s*(ENDED|END)\b").is_match(name) { return SlotState::Ended; }
    let bare = re!(r"(?i)NO EVENT|\b209\d-\d\d-\d\d").is_match(name) || re!(r"^[\s:(]*[A-Za-z0-9+&.'():| ]{0,34}?\s*\d{1,4}\s*(\([A-Z]\))?\s*:?\s*$").is_match(name.trim());
    if bare && !channels::matchup(name) { return SlotState::Idle; }
    if replay(name) || category.to_uppercase().contains("REPLAY") { return SlotState::Replay; }
    if re!(r"(?i)^\s*(NEXT|UPCOMING|SOON)\b").is_match(name) { return SlotState::Next; }
    SlotState::Named
}

/// A repeat, by its name.
pub(super) fn replay(name: &str) -> bool {
    re!(r"(?i)\b(replay|replays|rebroadcast|highlights|rewind|condensed|re-air|encore|best of|in 30|full match|recap|review)\b|\(R\)").is_match(name)
}

/// Whether a programme's (folded) title could be a game or a race at all.
pub(super) fn maybe_sport(folded: &str) -> bool {
    [" v ", " vs ", " at "].iter().any(|w| folded.contains(w)) || SPORTS.iter().flat_map(|s| s.words).any(|w| folded.contains(w))
}

/// The race-weekend session named in a text: "P3", "SQ", "SPRINT", "QUALI", "RACE".
fn session_of(text: &str) -> Option<&'static str> {
    let m = re!(r"(?i)\b(?:PRACTICE|FP)\s*(\d)|\b(SPRINT\s+(?:QUALI|SHOOT)\w*|SPRINT|QUALI\w*|RACE)\b").captures(text)?;
    if let Some(n) = m.get(1) { return Some(match n.as_str() { "1" => "P1", "2" => "P2", _ => "P3" }); }
    let word = m.get(2)?.as_str().to_uppercase();
    Some(if word.starts_with("SPRINT ") { "SQ" } else if word == "SPRINT" { "SPRINT" } else if word.starts_with("QUALI") { "QUALI" } else { "RACE" })
}

/// "F1: OLIVER BEARMAN | HAAS F1 TEAM | BEA": a driver's own camera, by name.
fn driver_feed(name: &str) -> Option<String> {
    let m = re!(r"(?i)^(?:[^:|]*:)?\s*([^|:]+?)\s*\|[^|]*\b(?:TEAM|RACING|SCUDERIA|MOTORSPORTS?|F1)\b[^|]*\|\s*[A-Z]{3}\s*$").captures(name.trim())?;
    let full = channels::display(&m[1].to_uppercase());
    Some(full.split(' ').next_back().unwrap_or(&full).to_string())
}

/// A side feed of a series: a camera, the pit lane, timing. Not where to watch the sport.
fn side_feed(name: &str) -> bool {
    re!(r"(?i)ON[ -]?B+OARD|\bBONUS\b|PIT ?LANE|DRIVER (TRACKER|CAM)|\bTRACKER\b|\bTRACKING\b|\bTIMING\b|DATA CHANNEL|-DATA\b|\bF1 CAR\b|\bCAR CAM|\bON ?CAM\b|HELICOPTER|\bAMBIENT\b|360 ?CAM").is_match(name) || driver_feed(name).is_some()
}

/// "F1 Pit Lane Channel" → "Pit lane".
fn feed_name(name: &str) -> String {
    let name = re!(r"^[^:|]*[:|]\s*").replace(name, "");
    let name = re!(r"(?i)^\s*(F1|MOTOGP|INDYCAR|NASCAR)\s+|\s+(CHANNEL|FEED|CAM)\s*$").replace_all(&name, "").trim().to_lowercase();
    let mut c = name.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// The slot family's own name ("US| ESPN+ PPV" → "ESPN+"), or "Event stream" when it's filed under another sport.
fn slot_family(category: &str, sport: &str) -> String {
    const FAMILIES: [(&str, &[&str]); 11] = [("SOCCER", &["epl", "ucl", "aleague"]), ("FOOTBALL", &["epl", "ucl", "aleague", "nfl", "ncaaf"]), ("CRICKET", &["cricket"]), ("NBA", &["nba", "ncaab"]),
        ("NFL", &["nfl"]), ("NHL", &["nhl"]), ("MLB", &["mlb"]), ("UFC", &["ufc"]), ("F1", &["f1"]), ("NASCAR", &["nascar"]), ("NRL", &["nrl"])];
    let plain = channels::plain(category);
    let raw = plain.split_once('|').map_or(plain.as_str(), |(_, t)| t);
    let raw = re!(r"(?i)\s+(PPV|VIP|RAW|HD|UHD|4K|8K|60FPS|EVENTS?)\b.*$").replace(&format!(" {}", raw.trim()), "").trim().to_string();
    let words: Vec<String> = raw.to_uppercase().split(|c: char| !c.is_ascii_alphanumeric()).map(str::to_string).collect();
    if raw.is_empty() || FAMILIES.iter().any(|(w, sports)| !sports.contains(&sport) && words.iter().any(|x| x == w)) { return "Event stream".into(); }
    channels::display(&raw)
}

/// Channel keys a schedule's broadcaster may be carried as. A streaming service ("ESPN+") never names a channel.
fn broadcaster_keys(name: &str) -> Vec<String> {
    if name.contains('+') || name.to_lowercase().contains("streaming") { return vec![]; }
    let key = channels::key(name);
    if key.len() < 2 { vec![] } else { vec![format!("US:{key}"), format!("US:{key}usa"), format!("US:{key}us"), format!("US:{key}hd")] }
}

/// One way to watch, or several streams of one. `kind`: "stream" (an event slot that names the game), "guide" (the
/// guide lists it on this channel), "channel" (the schedule's broadcaster, or the sport's own channel).
struct Way<'a> { title: String, kind: &'static str, regions: Vec<String>, stations: Vec<&'a Station>, replay: bool }

impl Way<'_> {
    fn json(&self, preferred: &[String]) -> Value {
        let mut stations = self.stations.clone();
        stations.sort_by_key(|s| (!preferred.contains(&s.class().region), std::cmp::Reverse(s.class().quality)));
        let network = self.kind != "stream" && stations.iter().filter(|s| s.class().key.contains(":call:")).count() > 3;
        json!({ "title": self.title, "kind": self.kind, "regions": self.regions, "replay": self.replay,
            "quality": stations.iter().map(|s| s.class().quality).max().unwrap_or(0), "count": stations.len(),
            "keys": stations.iter().take(24).map(|s| &s.key).collect::<Vec<_>>(),
            // A US network's local stations: the client asks which city.
            "stations": if network { stations.iter().take(400).map(|s| json!([s.class().name, s.key])).collect::<Vec<_>>() } else { vec![] } })
    }
}

const NETWORKS: [&str; 5] = ["ABC", "NBC", "CBS", "FOX", "CW"];

fn ways<'a>(e: &Event, now: i64, slots: &[(&'a Station, String)], stations: &'a [Station], by_key: &HashMap<&str, Vec<&'a Station>>, airings: &[Airing], preferred: &[String]) -> Vec<Way<'a>> {
    let needles = Needles::new(e);
    let (live, done) = (is_live(e, now), is_done(e, now));
    let year = civil(needles.day).0;
    let mut out: Vec<Way<'a>> = Vec::new();
    let mut add = |title: String, kind: &'static str, station: &'a Station, replay: bool| {
        let region = station.class().region.clone();
        match out.iter_mut().find(|w| w.title == title && w.replay == replay) {
            Some(w) => {
                if w.stations.iter().any(|s| s.key == station.key) { return; }
                if !region.is_empty() && !w.regions.contains(&region) { w.regions.push(region); }
                w.stations.push(station);
            }
            None => out.push(Way { title, kind, regions: Some(region).filter(|r| !r.is_empty()).into_iter().collect(), stations: vec![station], replay }),
        }
    };
    // Event slots that name it. A slot listed for several days belongs to the nearest.
    let named: Vec<(&'a Station, i64)> = slots.iter().filter(|(_, folded)| needles.named(folded)).filter_map(|(s, _)| {
        if side_feed(&s.name) || needles.session.is_some_and(|want| session_of(&s.name).is_some_and(|got| got != want)) { return None; }
        let away = match slot_day(&s.name, year) { Some(day) => (day - needles.day).abs(), None if e.start >= now - 6 * HOUR && e.start <= now + 30 * HOUR => 0, None => return None };
        (away <= 1).then_some((*s, away))
    }).collect();
    let nearest = named.iter().map(|n| n.1).min().unwrap_or(0);
    for (s, _) in named.into_iter().filter(|n| n.1 == nearest) {
        let replay = match slot_state(&s.name, &s.category) { SlotState::Idle | SlotState::Ended => continue, SlotState::Replay => true, SlotState::Next if live => continue, _ if done => continue, _ => false };
        add(slot_family(&s.category, e.sport), "stream", s, replay);
    }
    if !done {
        // The guide: a programme naming both sides during the game; for a race weekend, the sport during the session.
        let meeting = sport(e.sport).filter(|s| s.shape == Shape::Meeting);
        let (from, to) = (e.start - 30 * MIN, e.end.unwrap_or(e.start + 4 * HOUR));
        for a in airings.iter().filter(|a| a.start < to && a.end > from && !a.replay) {
            let hit = if needles.sides.len() >= 2 { needles.sides.iter().all(|g| g.iter().any(|n| a.folded.contains(n.as_str()))) }
                else { meeting.is_some_and(|s| s.words.iter().any(|w| mentions(&a.folded, w))) };
            if hit { for &i in a.stations.iter() { let s = &stations[i]; add(network_of(s).unwrap_or_else(|| s.class().name.clone()), "guide", s, false); } }
        }
        for name in &e.broadcasters {
            for key in broadcaster_keys(name) { for s in by_key.get(key.as_str()).into_iter().flatten() { add(s.class().name.clone(), "channel", s, false); } }
            if let Some(n) = NETWORKS.iter().find(|n| name.eq_ignore_ascii_case(n)) {
                for s in stations.iter().filter(|s| network_of(s).as_deref() == Some(n)) { add(n.to_string(), "channel", s, false); }
            }
        }
        // A series' own channel carries every session of a race weekend, whatever the region.
        if let Some(sp) = meeting {
            for s in stations.iter().filter(|s| s.class().kind == Kind::Channel && !side_feed(&s.name) && !replay(&s.name) && sp.words.iter().any(|w| mentions(s.folded(), w))) {
                let country = if s.class().region.is_empty() { String::new() } else { format!("\u{1f}{}", s.class().region) };
                add(format!("{}{country}", s.class().name), "own", s, false);
            }
        }
    }
    for w in &mut out { if let Some((name, _)) = w.title.split_once('\u{1f}') { w.title = name.to_string(); } }
    let rank = |k: &str| match k { "own" => 0, "stream" => 1, "guide" => 2, _ => 3 };
    out.sort_by_key(|w| (w.replay, !w.regions.iter().any(|r| preferred.contains(r)), rank(w.kind), w.title == "Event stream", std::cmp::Reverse(w.stations.iter().map(|s| s.class().quality).max())));
    out
}

/// The US network a local station belongs to.
fn network_of(s: &Station) -> Option<String> {
    if !s.class().key.contains(":call:") || s.class().region != "US" { return None; }
    let upper = s.name.to_uppercase();
    NETWORKS.iter().find(|n| upper.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == **n)).map(|n| n.to_string())
}

// ---- the answers -----------------------------------------------------------------------------------------------------

fn strings(core: &Core, key: &str) -> Vec<String> {
    core.link.synced(|s| s.settings.get(key).cloned()).and_then(|v| match v {
        Value::String(t) => serde_json::from_str(&t).ok(), v => serde_json::from_value(v).ok(),
    }).unwrap_or_default()
}

fn event_json(e: &Event, now: i64, ways: &[Way], preferred: &[String]) -> Value {
    json!({ "id": e.id, "sport": e.sport, "league": e.league, "title": e.title, "start": e.start, "end": e.end, "live": is_live(e, now), "done": is_done(e, now),
        "detail": e.detail, "detail_long": e.detail_long, "close": e.close && is_live(e, now), "meeting": e.meeting, "session": e.session, "first_day": e.first_day, "days": e.days.max(1), "leaders": e.leaders,
        "sides": e.sides.iter().map(|s| json!({ "id": format!("{}:{}", e.sport, s.id), "name": s.name, "short": s.short, "logo": s.logo, "colour": s.colour, "score": s.score, "lines": s.lines })).collect::<Vec<_>>(),
        "ways": ways.iter().map(|w| w.json(preferred)).collect::<Vec<_>>() })
}

/// GET /api/live/sports.
pub(super) fn sports(core: &Core) -> Value {
    let now = now_ms();
    let followed: Vec<&'static str> = { let set = strings(core, "followedSports"); SPORTS.iter().filter(|s| set.iter().any(|k| k == s.key)).map(|s| s.key).collect() };
    let preferred = strings(core, "liveRegions");
    let loading = Sports::refresh(core, followed.clone());
    let survey = core.api.live.survey(core);
    let (stations, airings) = (&survey.stations, &survey.airings);
    let slots: Vec<(&Station, String)> = stations.iter().filter(|s| s.class().kind == Kind::Slot).map(|s| (s, s.folded().to_string())).collect();
    let mut by_key: HashMap<&str, Vec<&Station>> = HashMap::new();
    for s in stations.iter().filter(|s| s.class().kind == Kind::Channel) { by_key.entry(s.class().key.as_str()).or_default().push(s); }
    let feeds: Vec<(&'static str, Feed)> = { let held = core.api.sports.feeds.lock().unwrap(); followed.iter().filter_map(|k| held.get(k).map(|f| (*k, f.clone()))).collect() };
    let (mut events, mut later, mut extras) = (Vec::new(), Vec::new(), serde_json::Map::new());
    for (key, feed) in &feeds {
        let sp = sport(key).expect("a followed sport");
        // A race weekend stays whole: sessions already run are still listed.
        let mut seen = HashSet::new();
        let current: HashSet<&String> = feed.events.iter().filter(|e| !is_done(e, now) && e.start <= now + 8 * DAY).filter_map(|e| e.meeting.as_ref()).collect();
        let mut shown = 0;
        for e in &feed.events {
            let near = (is_live(e, now) || e.start >= now - DAY) && e.start <= now + 8 * DAY;
            if !(near || e.meeting.as_ref().is_some_and(|m| current.contains(m))) || !seen.insert(&e.id) { continue; }
            let found = ways(e, now, &slots, stations, &by_key, airings, &preferred);
            // Cricket's feed lists every match anywhere: a small one shows only if there's a stream of it.
            if sp.shape == Shape::Series && found.is_empty() && !big_cricket(e) { continue; }
            if !is_done(e, now) { shown += 1; }
            events.push((e.start, event_json(e, now, &found, &preferred)));
        }
        if shown == 0 && feed.loaded {
            later.push(json!({ "sport": key, "title": feed.next.as_ref().map(|n| n.0.trim_start_matches("UFC Fight Night: ").replace(" vs. ", " v ")).filter(|t| !t.is_empty()), "start": feed.next.as_ref().map(|n| n.1) }));
        }
        if sp.shape == Shape::Meeting {
            let (mut drivers, mut feeds) = (std::collections::BTreeMap::new(), Vec::new());
            for s in stations.iter().filter(|s| s.class().kind != Kind::Loop && side_feed(&s.name) && sp.words.iter().any(|w| mentions(s.folded(), w))) {
                match driver_feed(&s.name) {
                    Some(d) => { drivers.entry(d).or_insert(&s.key); }
                    None => { let name = feed_name(&s.class().name); if !feeds.iter().any(|(n, _)| n == &name) { feeds.push((name, &s.key)); } }
                }
            }
            if !drivers.is_empty() || !feeds.is_empty() { extras.insert(key.to_string(), json!({ "drivers": drivers.into_iter().collect::<Vec<_>>(), "feeds": feeds.into_iter().take(12).collect::<Vec<_>>() })); }
        }
    }
    events.sort_by_key(|e| e.0);
    json!({ "now": now, "loading": loading, "followed": followed, "teams": strings(core, "followedTeams"), "regions": preferred,
        "sports": SPORTS.iter().map(|s| json!({ "key": s.key, "label": s.label, "logo": s.logo.map(league_logo), "colour": s.colour, "teams": s.path.is_some() && s.shape == Shape::League && !matches!(s.key, "ufc" | "ncaab" | "ncaaf"), "meeting": s.shape == Shape::Meeting })).collect::<Vec<_>>(),
        "events": events.into_iter().map(|e| e.1).collect::<Vec<_>>(), "later": later, "extras": extras })
}

/// Teams and tables: fetched on the request (a few hundred KB, kept a day and ten minutes), so only when a page asks.
fn asked(core: &Core, query: &HashMap<String, String>, name: &str, url: impl Fn(&str) -> String, fresh: i64) -> Option<(&'static Sport, Value)> {
    let sp = sport(query.get("sport")?)?;
    let path = sp.path.filter(|_| sp.shape == Shape::League)?;
    let dir = core.api.dir.join("sports");
    let _ = std::fs::create_dir_all(&dir);
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(8)).timeout(Duration::from_secs(15)).user_agent("Mozilla/5.0").build();
    Some((sp, core.api.sports.fetch(&dir, &agent, &format!("{name}-{}", sp.key), &url(path), now_ms(), fresh)?))
}

pub(super) fn teams(core: &Core, query: &HashMap<String, String>) -> (u16, Value) {
    let Some((sp, v)) = asked(core, query, "teams", |p| format!("https://site.api.espn.com/apis/site/v2/sports/{p}/teams?limit=100"), 7 * DAY) else { return (404, json!({ "error": "no teams for that sport" })) };
    let mut teams: Vec<Side> = list(&v["sports"][0]["leagues"][0]["teams"]).iter().map(side).collect();
    teams.sort_by(|a, b| a.name.cmp(&b.name));
    (200, Value::Array(teams.iter().map(|t| json!({ "id": format!("{}:{}", sp.key, t.id), "name": t.name, "short": t.short, "logo": t.logo })).collect()))
}

pub(super) fn table(core: &Core, query: &HashMap<String, String>) -> (u16, Value) {
    let Some((sp, v)) = asked(core, query, "table", |p| format!("https://site.api.espn.com/apis/v2/sports/{p}/standings"), 10 * MIN) else { return (404, json!({ "error": "no table for that sport" })) };
    const COLUMNS: [(&str, &str); 9] = [("gamesPlayed", "P"), ("wins", "W"), ("ties", "D"), ("losses", "L"), ("otLosses", "OTL"), ("winPercent", "PCT"), ("gamesBehind", "GB"), ("pointDifferential", "+/-"), ("points", "PTS")];
    let wanted: &[&str] = match sp.key { "nba" | "mlb" => &["wins", "losses", "winPercent", "gamesBehind"], "nfl" => &["wins", "losses", "ties", "winPercent"], "nhl" => &["gamesPlayed", "wins", "losses", "otLosses", "points"],
        _ => &["gamesPlayed", "wins", "ties", "losses", "pointDifferential", "points"] };
    fn groups<'a>(v: &'a Value, name: String, out: &mut Vec<(String, &'a [Value])>) {
        let entries = list(&v["standings"]["entries"]);
        if !entries.is_empty() { out.push((name, entries)); }
        for c in list(&v["children"]) { groups(c, some(&c["name"]).unwrap_or_default(), out); }
    }
    let mut found = Vec::new();
    groups(&v, sp.label.to_string(), &mut found);
    let stat = |e: &Value, name: &str| list(&e["stats"]).iter().find(|s| s["name"] == name).and_then(|s| Some((some(&s["displayValue"])?, s["value"].as_f64().unwrap_or(0.0))));
    let out: Vec<Value> = found.into_iter().map(|(name, entries)| {
        let columns: Vec<&(&str, &str)> = COLUMNS.iter().filter(|c| wanted.contains(&c.0) && entries.iter().any(|e| stat(e, c.0).is_some())).collect();
        let mut rows: Vec<&Value> = entries.iter().collect();
        let order = |e: &Value| stat(e, "playoffSeed").or_else(|| stat(e, "rank")).map(|s| s.1).filter(|n| *n > 0.0);
        if rows.iter().all(|e| order(e).is_some()) { rows.sort_by(|a, b| order(a).unwrap_or(0.0).total_cmp(&order(b).unwrap_or(0.0))); }
        json!({ "name": name, "columns": columns.iter().map(|c| c.1).collect::<Vec<_>>(), "rows": rows.iter().map(|e| {
            let t = side(e);
            json!({ "id": format!("{}:{}", sp.key, t.id), "name": t.short, "logo": t.logo, "values": columns.iter().map(|c| stat(e, c.0).map(|s| s.0).unwrap_or_default()).collect::<Vec<_>>() })
        }).collect::<Vec<_>>() })
    }).collect();
    (200, Value::Array(out))
}

/// POST /api/live/prefs: what the account follows, as settings every client shares.
pub(super) fn set_prefs(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
    let Some(v) = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) else { return (400, json!({ "error": "expected {sports, teams, regions}" })) };
    for (field, key) in [("sports", "followedSports"), ("teams", "followedTeams"), ("regions", "liveRegions")] {
        let Some(chosen) = v[field].as_array() else { continue };
        let mut chosen: Vec<String> = chosen.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
        // Regions keep their order (the first is the main one); sets are written sorted, as the Compose app writes them.
        if field != "regions" { chosen.sort(); }
        if chosen == strings(core, key) { continue; }
        if let Err(e) = core.link.put_record("st", key, json!(chosen)) { return (400, json!({ "error": e })); }
    }
    (200, json!({ "ok": true }))
}
