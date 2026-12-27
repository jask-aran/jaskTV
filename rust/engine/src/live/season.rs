//! A sport's whole season, out of the same public schedules: its rounds and who won each, or a league's parts, tables and
//! playoffs, and the champions once it's over. Nothing here is one league's own way: every one ESPN has is read alike.

use super::circuits::{self, Circuits, Whereabouts};
use super::events::{date, days, utc, Shape, Side, Sport, DAY};
use super::names::title_word;
use super::schedule::{id, list, month_feeds, owned, parse, read_tables, side, text, About, Feed, Table};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Season {
    /// "2026", "2026–27".
    pub label: String,
    /// A race series' meetings or a promotion's cards, in order.
    pub rounds: Vec<Round>,
    /// A league's: regular season, playoffs.
    pub parts: Vec<Part>,
    pub tables: Vec<Table>,
    /// Decided playoffs, first round first and the final last. A round has twice the places of the one after it, each pair
    /// leading to the next's place; empty where a side had no game to play.
    pub bracket: Vec<Vec<Option<Series>>>,
    /// Playoffs being played, latest first.
    pub series: Vec<Series>,
    pub champions: Vec<Champion>,
    /// Each table's championship as it went (more.rs), where that's known: as many as there are tables, or none.
    pub runs: Vec<super::more::Run>,
    pub facts: Vec<super::more::Fact>,
    pub boards: Vec<super::more::Board>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Round {
    pub title: String,
    /// A card's main event.
    pub note: Option<String>,
    pub start: i64,
    /// When its last session starts.
    pub end: i64,
    pub over: bool,
    pub winner: Option<String>,
    /// The first three of its race, the winner among them.
    pub podium: Vec<String>,
    pub pole: Option<String>,
    pub fastest: Option<String>,
    /// Who won it the season before, for one still to come.
    pub last_winner: Option<String>,
    /// The whole name of its winner, or of the last one: whose picture it can have.
    #[serde(skip)]
    pub by: Option<String>,
    /// That picture, where the place has none, and who took it.
    pub portrait: Option<String>,
    pub credit: Option<String>,
    /// What its series calls it.
    #[serde(skip)]
    pub key: String,
    /// Its circuit.
    pub venue: Option<String>,
    /// The circuit's shape, as an SVG path on a 200 by 200 grid, or a picture of it: white on nothing.
    pub outline: Option<String>,
    pub map: Option<String>,
    pub photo: Option<String>,
    /// A main event's two fighters.
    pub faces: Vec<String>,
    /// Where its photograph may be, best first, when that isn't known.
    #[serde(skip)]
    pub photos: Vec<String>,
    #[serde(skip)]
    pub at: Whereabouts,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Part {
    pub name: String,
    pub start: i64,
    pub end: i64,
}

/// Two sides' games in one round. Each side's score is the games it won, or of a single game, the score.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Series {
    pub round: String,
    pub sides: Vec<Side>,
    pub won: Option<usize>,
    pub start: i64,
    pub end: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Champion {
    pub name: String,
    pub logo: Option<String>,
    pub note: Option<String>,
    /// Their picture, cut out of its background or not, and who took it.
    pub photo: Option<String>,
    pub cut: bool,
    pub credit: Option<String>,
}

/// Its season is rounds one after another, not a table of teams.
pub fn by_rounds(sport: &Sport) -> bool {
    sport.shape == Shape::Meeting || sport.is_card()
}

pub fn has_season(sport: &Sport) -> bool {
    by_rounds(sport) || sport.has_teams()
}

fn feed(name: String, url: String) -> Feed {
    Feed { name, url, fresh_minutes: 360 }
}

/// A year's rounds. Formula 1's are ESPN's too where its own source has none of the times yet, which is until weeks
/// before the year starts.
pub fn calendar_feeds(sport: &Sport, year: i64) -> Vec<Feed> {
    let key = sport.key;
    let espn = |path: &str| feed(format!("{key}-y{year}"), format!("https://site.api.espn.com/apis/site/v2/sports/{path}/scoreboard?limit=200&dates={year}"));
    match (key, sport.espn) {
        ("f1", _) => vec![feed(format!("f1-{year}"), format!("https://api.jolpi.ca/ergast/f1/{year}/races/?limit=100")), espn("racing/f1")],
        ("motogp", _) => vec![feed(format!("motogp-{year}"), format!("https://api.pulselive.motogp.com/motogp/v1/events?seasonYear={year}"))],
        (_, Some(path)) => vec![espn(path)],
        _ => Vec::new(),
    }
}

/// A year's rounds from the first of its calendars that has any.
fn year_rounds(sport: &Sport, year: i64, copy: &dyn Fn(&str) -> Option<Vec<u8>>, now: i64) -> Vec<Round> {
    let won = copy(&format!("f1-won-{year}")).filter(|_| sport.key == "f1");
    let read = |f: &Feed| rounds(sport, &copy(&f.name)?, won.as_deref(), now).filter(|r| !r.is_empty());
    let Some((from, mut out)) = calendar_feeds(sport, year).iter().enumerate().find_map(|(n, f)| Some((n, read(f)?))) else { return Vec::new() };
    if sport.key == "f1" && from > 0 {
        let known: Vec<String> = copy(&format!("f1-{}", year - 1)).and_then(|c| rounds(sport, &c, None, now)).unwrap_or_default().into_iter().map(|r| r.title).collect();
        for r in &mut out {
            r.title = unsponsored(r, &known);
        }
    }
    out
}

/// "Gulf Air Bahrain" is Bahrain: ESPN has a race's sponsor before its place. `known`: the places as the last season had
/// them, which come first; any other goes by its address.
fn unsponsored(r: &Round, known: &[String]) -> String {
    let title = r.title.as_str();
    let place = known.iter().filter(|k| title == k.as_str() || title.ends_with(&format!(" {k}"))).max_by_key(|k| k.len());
    place.cloned().unwrap_or_else(|| r.at.place(title))
}

/// A Formula 1 year's sessions from the first of its calendars that has them, each race by its place and not its sponsor.
pub fn race_days(sport: &Sport, year: i64, copy: &dyn Fn(&str) -> Option<Vec<u8>>, now: i64) -> Vec<super::events::SportEvent> {
    let read = |f: &Feed| parse(sport, &copy(&f.name)?, now).filter(|e| !e.is_empty());
    let mut all = calendar_feeds(sport, year).iter().find_map(read).unwrap_or_default();
    let names: HashMap<String, String> = year_rounds(sport, year, copy, now).into_iter().map(|r| (r.key, r.title)).collect();
    for e in &mut all {
        if let (Some(place), Some(session)) = (e.meeting.as_ref().and_then(|m| names.get(m)), &e.session) {
            e.title = format!("{place} Grand Prix · {session}");
        }
    }
    all
}

/// When each of a round's sessions is, as its calendar has them.
pub(super) fn sessions(sport: &Sport, year: i64, r: &Round, copy: &dyn Fn(&str) -> Option<Vec<u8>>, now: i64) -> Vec<super::round::Session> {
    let read = |f: &Feed| {
        // MotoGP's rounds go by their days alone.
        let own = |e: &super::events::SportEvent| if r.key.is_empty() { (r.start - DAY..=r.end + DAY).contains(&e.start) } else { e.meeting.as_deref().unwrap_or(&e.id) == r.key };
        let mine: Vec<_> = parse(sport, &copy(&f.name)?, now)?.into_iter().filter(own).collect();
        (!mine.is_empty()).then_some(mine)
    };
    let mut out: Vec<super::round::Session> = calendar_feeds(sport, year).iter().find_map(read).unwrap_or_default().into_iter()
        .map(|e| super::round::Session { name: e.session.clone().unwrap_or_else(|| "Race".into()), start: e.start }).collect();
    out.sort_by_key(|s| s.start);
    out
}

/// The rest of what a season is made from, but for a league's playoffs ([`playoff_feeds`]), whose days are among it.
pub fn feeds(sport: &Sport, year: i64) -> Vec<Feed> {
    let key = sport.key;
    if key == "f1" {
        let of = |name: &str, path: &str| feed(format!("f1-{name}-{year}"), format!("https://api.jolpi.ca/ergast/f1/{year}/{path}/?limit=100"));
        return vec![of("won", "results/1"), of("drivers", "driverstandings"), of("teams", "constructorstandings"), circuits::feed()];
    }
    let Some(path) = sport.espn.filter(|_| !sport.is_card()) else { return Vec::new() };
    let mut out = vec![feed(format!("table-{key}-{year}"), format!("https://site.api.espn.com/apis/v2/sports/{path}/standings?season={year}"))];
    if let Some((kind, league)) = path.split_once('/').filter(|_| !by_rounds(sport)) {
        out.push(feed(format!("types-{key}-{year}"), format!("https://sports.core.api.espn.com/v2/sports/{kind}/leagues/{league}/seasons/{year}/types?limit=40")));
    }
    out
}

/// A league's stages, once its list of them is here.
pub fn part_feeds(sport: &Sport, year: i64, copy: &dyn Fn(&str) -> Option<Vec<u8>>) -> Vec<Feed> {
    let Some((kind, league)) = sport.espn.and_then(|p| p.split_once('/')).filter(|_| !by_rounds(sport)) else { return Vec::new() };
    let of = |n: String| feed(format!("part-{}-{year}-{n}", sport.key), format!("https://sports.core.api.espn.com/v2/sports/{kind}/leagues/{league}/seasons/{year}/types/{n}"));
    super::more::part_ids(sport, year, copy).into_iter().map(of).collect()
}

/// What a stage is called, or none for one that's no part of the season: "Regular season", "Round of 16".
pub(super) fn stage(v: &Value) -> Option<String> {
    let name = text(&v["name"])?;
    // "Western Conference Playoffs - Wild Card": both conferences' are one stage.
    let name = name.rsplit_once(" - ").map_or(name, |n| n.1);
    Some(match name {
        "Preseason" | "Off Season" | "Combined" => return None,
        n if n.contains("All-Star") => return None,
        "Regular Season" => "Regular season".into(),
        "Postseason" => PLAYOFFS.into(),
        "Play-In Season" => "Play-In".into(),
        "Knockout Round Playoffs" => "Knockout play-offs".into(),
        // "2026-27 English Premier League", "2026 REG NRL"
        n if n.starts_with(|c: char| c.is_ascii_digit()) => if n.contains(" FINAL") { "Finals" } else if n.contains(" REG") { "Regular season" } else { "Season" }.into(),
        n => n.into(),
    })
}

const PLAYOFFS: &str = "Playoffs";

/// The months a league's playoffs are in so far.
pub fn playoff_feeds(sport: &Sport, parts: &[Part], now: i64) -> Vec<Feed> {
    let Some(p) = parts.iter().find(|p| p.name == PLAYOFFS && p.start <= now) else { return Vec::new() };
    let last = p.end.min(now) / DAY;
    let (mut y, mut m, _) = date(p.start / DAY);
    let mut out = Vec::new();
    while days(y, m, 1) <= last {
        out.extend(month_feeds(sport, days(y, m, 1)));
        (y, m) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    }
    out
}

/// The year of the season on now or next, for a sport of rounds: next year's once this one's are over and it has some.
pub fn round_year(sport: &Sport, year: i64, copy: &dyn Fn(&str) -> Option<Vec<u8>>, now: i64) -> i64 {
    let over = year_rounds(sport, year, copy, now).iter().all(|r| r.over);
    year + i64::from(over && !year_rounds(sport, year + 1, copy, now).is_empty())
}

/// The year of a league's season, as its scoreboard has it.
pub fn league_year(scoreboard: &[u8]) -> Option<i64> {
    serde_json::from_slice::<Value>(scoreboard).ok()?["leagues"][0]["season"]["year"].as_i64()
}

pub fn parts(sport: &Sport, year: i64, copy: &dyn Fn(&str) -> Option<Vec<u8>>) -> Vec<Part> {
    let mut out: Vec<Part> = super::more::part_ids(sport, year, copy)
        .into_iter()
        .filter_map(|n| {
            let v: Value = serde_json::from_slice(&copy(&format!("part-{}-{year}-{n}", sport.key))?).ok()?;
            Some(Part { name: stage(&v)?, start: utc(text(&v["startDate"])?)?, end: utc(text(&v["endDate"])?)? })
        })
        .collect();
    out.sort_by_key(|p| p.start);
    // Whatever is played before a regular season is no part of it (baseball's spring).
    if let Some(at) = out.iter().position(|p| p.name == "Regular season") {
        out.drain(..at);
    }
    out.dedup_by(|b, a| a.name == b.name && a.start == b.start);
    out
}

/// "Monaco Grand Prix" and "NASCAR Cup Series at Miami" by their places.
pub(super) fn place(name: &str) -> String {
    let cut = name.strip_suffix(" Grand Prix").or_else(|| [" at ", "Grand Prix of "].iter().find_map(|w| name.split_once(w)).map(|(_, p)| p));
    cut.unwrap_or(name).trim().to_string()
}

fn rounds(sport: &Sport, calendar: &[u8], results: Option<&[u8]>, now: i64) -> Option<Vec<Round>> {
    let v: Value = serde_json::from_slice(calendar).ok()?;
    if sport.key == "motogp" {
        return Some(grands_prix(&v, now));
    }
    let winners = winners(sport, results.unwrap_or(calendar));
    let places = whereabouts(sport, &v);
    let events = parse(sport, calendar, now)?;
    let mut out: Vec<(String, Round)> = Vec::new();
    for mut e in events {
        e.settle(now);
        let key = e.meeting.clone().unwrap_or_else(|| e.id.clone());
        if let Some((_, r)) = out.iter_mut().find(|r| r.0 == key) {
            (r.start, r.end, r.over) = (r.start.min(e.start), r.end.max(e.start), r.over && e.finished);
            continue;
        }
        let name = e.session.as_ref().and_then(|s| e.title.strip_suffix(&format!(" · {s}"))).unwrap_or(&e.title);
        let (title, note) = match name.split_once(": ").filter(|_| sport.is_card()) {
            Some((card, bout)) => (card.to_string(), Some(bout.to_string())),
            None if sport.is_card() => (name.to_string(), None),
            None => (place(name), None),
        };
        let winner = winners.get(&key).cloned();
        // Before a card's main event is made, its two sides are "TBA".
        let faces = if sport.is_card() { e.sides.iter().filter(|s| !s.names.iter().any(|n| n.contains("TBA"))).filter_map(|s| face(s.id.as_ref()?)).collect() } else { Vec::new() };
        let at = places.get(&key).cloned().unwrap_or_default();
        out.push((key.clone(), Round { key, title, note, start: e.start, end: e.start, over: e.finished, winner, venue: e.venue.clone(), faces, at, ..Default::default() }));
    }
    let mut out: Vec<Round> = out.into_iter().map(|r| r.1).collect();
    for r in &mut out {
        // A session called off never says it's over.
        r.over |= now > r.end + 2 * DAY;
    }
    out.sort_by_key(|r| r.start);
    Some(out)
}

/// ESPN's photograph of a fighter, by their side's id ("ufc:4236504").
pub(super) fn face(side: &str) -> Option<String> {
    let id = side.rsplit(':').next()?;
    Some(format!("https://a.espncdn.com/combiner/i?img=/i/headshots/mma/players/full/{id}.png&w=350&h=254"))
}

/// Where each of a year's Formula 1 races is, by its meeting.
fn whereabouts(sport: &Sport, v: &Value) -> HashMap<String, Whereabouts> {
    if sport.key != "f1" { return HashMap::new(); }
    let jolpica = list(&v["MRData"]["RaceTable"]["Races"]).iter().map(|r| (format!("f1:{}:{}", id(&r["season"]), id(&r["round"])), Whereabouts::read(&r["Circuit"])));
    jolpica.chain(list(&v["events"]).iter().map(|e| (format!("f1:{}", id(&e["id"])), Whereabouts::read(&e["circuit"])))).collect()
}

/// Gives Formula 1's races their circuits' shapes, and where its own site may have a photograph of each: it files them by
/// the race's place or its country.
fn dress(rounds: &mut [Round], circuits: Option<&[u8]>) {
    let circuits = circuits.map(Circuits::read);
    for r in rounds {
        r.outline = circuits.as_ref().and_then(|c| c.outline(&r.at));
        // What it has for Miami is a picture of the track in Austin.
        if r.title == "Miami" { continue; }
        // Its own names for some: "Saudi_Arabia", and two countries by their other names.
        let country = r.at.country.as_deref().unwrap_or("");
        let other = match country { "UK" | "United Kingdom" => "Great Britain", "Türkiye" => "Turkey", c => c };
        let names = [r.title.clone(), country.to_string(), other.to_string(), other.replace(' ', "_")].into_iter().filter(|n| !n.is_empty());
        r.photos = names.map(|n| format!("https://media.formula1.com/image/upload/c_fill,w_960/q_auto/content/dam/fom-website/2018-redesign-assets/Racehub%20header%20images%2016x9/{}.jpg", n.replace(' ', "%20"))).filter(|u| u.is_ascii()).collect();
    }
}

/// MotoGP's meetings by their days: the sessions' times come only weeks ahead.
fn grands_prix(v: &Value, now: i64) -> Vec<Round> {
    let of = |gp: &Value| {
        let title = text(&gp["additional_name"]).map(|n| if n.len() <= 3 { n.to_string() } else { title_word(n) }).or_else(|| owned(&gp["name"]))?;
        // Noon: a day with no hour is that day everywhere from America to Japan.
        let day = |k: &str| utc(&format!("{}T12:00Z", text(&gp[k])?.get(..10)?));
        let (start, end) = (day("date_start")?, day("date_end")?);
        let photo = list(&gp["assets"]).iter().filter(|a| a["type"] == "BACKGROUND").find_map(|a| owned(&a["path"]));
        let map = owned(&gp["circuit"]["track"]["assets"]["simple"]["path"]);
        Some(Round { title, start, end, over: now > end + DAY / 2, venue: owned(&gp["circuit"]["name"]), map, photo, ..Default::default() })
    };
    let mut out: Vec<Round> = list(v).iter().filter(|g| g["kind"] == "GP").filter_map(of).collect();
    out.sort_by_key(|r| r.start);
    out
}

/// Who won each meeting's race, or a card's main event, by the meeting or the card.
fn winners(sport: &Sport, results: &[u8]) -> HashMap<String, String> {
    let Ok(v) = serde_json::from_slice::<Value>(results) else { return HashMap::new() };
    if sport.key == "f1" {
        let won = |r: &Value| Some((format!("f1:{}:{}", id(&r["season"]), id(&r["round"])), owned(&r["Results"][0]["Driver"]["familyName"])?));
        return list(&v["MRData"]["RaceTable"]["Races"]).iter().filter_map(won).collect();
    }
    let won = |e: &Value| {
        let last = list(&e["competitions"]).last()?;
        let who = list(&last["competitors"]).iter().find(|c| c["winner"] == true)?;
        let key = if sport.is_card() { format!("espn:{}:{}", sport.key, id(&e["id"])) } else { format!("{}:{}", sport.key, id(&e["id"])) };
        Some((key, owned(&who["athlete"]["displayName"])?))
    };
    list(&v["events"]).iter().filter_map(won).collect()
}

/// Formula 1's drivers or teams with their points.
fn points(name: &str, text_of: &[u8]) -> Option<Table> {
    let v: Value = serde_json::from_slice(text_of).ok()?;
    let lists = &v["MRData"]["StandingsTable"]["StandingsLists"][0];
    let of = |r: &Value| {
        let name = match text(&r["Driver"]["familyName"]) {
            Some(family) => format!("{} {family}", text(&r["Driver"]["givenName"]).unwrap_or("")).trim().to_string(),
            None => owned(&r["Constructor"]["name"])?,
        };
        Some((Side { names: vec![name], short: owned(&r["Driver"]["code"]), ..Default::default() }, vec![owned(&r["points"])?]))
    };
    let about = |r: &Value| About { note: list(&r["Constructors"]).last().and_then(|c| owned(&c["name"])), ..Default::default() };
    let about = list(&lists["DriverStandings"]).iter().map(about).collect();
    let rows: Vec<_> = list(&lists["DriverStandings"]).iter().chain(list(&lists["ConstructorStandings"])).filter_map(of).collect();
    (!rows.is_empty()).then(|| Table { name: name.into(), columns: vec!["PTS"], rows, about })
}

/// The playoffs' series, latest first, from the months they're in.
fn series(sport: &Sport, months: &[Vec<u8>]) -> Vec<Series> {
    struct Tally { series: Series, wins: [u32; 2], games: u32, left: bool, over: bool }
    let mut out: Vec<Tally> = Vec::new();
    let mut seen = HashSet::new();
    for month in months {
        let Ok(v) = serde_json::from_slice::<Value>(month) else { continue };
        for e in list(&v["events"]) {
            let c = &e["competitions"][0];
            let status = if c["status"].is_object() { &c["status"] } else { &e["status"] };
            let (completed, state) = (status["type"]["completed"] == true, text(&status["type"]["state"]));
            let [a, b] = list(&c["competitors"]) else { continue };
            // Called off, it's in neither side's count; and an all-star game is no part of the playoffs.
            if e["season"]["type"] != 3 || c["type"]["abbreviation"] == "ALLSTAR" || state == Some("post") && !completed || !seen.insert(id(&e["id"])) {
                continue;
            }
            let sides = [side(sport, a), side(sport, b)];
            let Some(start) = text(&e["date"]).and_then(utc) else { continue };
            // A place still to be won has no team.
            if sides.iter().any(|s| s.id.is_none() || s.names.iter().any(|n| n.starts_with("TBD"))) {
                continue;
            }
            let at = out.iter().position(|t| sides.iter().all(|s| t.series.sides.iter().any(|x| x.id == s.id)));
            let n = at.unwrap_or_else(|| {
                let note = list(&c["notes"]).iter().find_map(|n| text(&n["headline"])).unwrap_or("Playoffs");
                let round = note.split(" - Game").next().unwrap_or(note).to_string();
                out.push(Tally { series: Series { round, sides: sides.to_vec(), won: None, start, end: start }, wins: [0, 0], games: 0, left: false, over: false });
                out.len() - 1
            });
            let t = &mut out[n];
            (t.series.start, t.series.end) = (t.series.start.min(start), t.series.end.max(start));
            t.left |= !completed;
            t.over |= c["series"]["completed"] == true;
            if completed {
                t.games += 1;
                for (s, v) in sides.iter().zip([a, b]) {
                    let Some(i) = t.series.sides.iter().position(|x| x.id == s.id) else { continue };
                    t.wins[i] += u32::from(v["winner"] == true);
                    t.series.sides[i].score = s.score.clone();
                }
            }
        }
    }
    let done = |mut t: Tally| {
        if t.over || !t.left && t.games > 0 {
            t.series.won = match t.wins { [a, b] if a > b => Some(0), [a, b] if b > a => Some(1), _ => None };
        }
        let single = t.games == 1 && t.series.won.is_some();
        for (s, wins) in t.series.sides.iter_mut().zip(t.wins) {
            s.periods.clear();
            if !single {
                s.score = Some(wins.to_string());
            }
        }
        t.series
    };
    let mut out: Vec<Series> = out.into_iter().map(done).collect();
    out.sort_by_key(|s| std::cmp::Reverse(s.end));
    out
}

/// How many rounds back from the final are drawn.
const ROUNDS: usize = 4;

/// The playoffs as a tree, once one side alone hasn't lost.
fn bracket(all: &[Series]) -> Vec<Vec<Option<Series>>> {
    let lost: HashSet<&Option<String>> = all.iter().filter_map(|s| Some(&s.sides[1 - s.won?].id)).collect();
    let left: HashSet<&Option<String>> = all.iter().flat_map(|s| &s.sides).map(|s| &s.id).filter(|id| !lost.contains(id)).collect();
    let won_by = |who: &Option<String>, before: i64| all.iter().filter(|s| s.end < before && s.won.is_some_and(|w| s.sides[w].id == *who)).max_by_key(|s| s.end);
    let Some(last) = left.iter().next().filter(|_| left.len() == 1).and_then(|who| won_by(who, i64::MAX)) else { return Vec::new() };
    let mut out = vec![vec![Some(last)]];
    while out.len() < ROUNDS {
        let before: Vec<Option<&Series>> = out[out.len() - 1]
            .iter()
            .flat_map(|s| match s {
                Some(s) => [won_by(&s.sides[0].id, s.start), won_by(&s.sides[1].id, s.start)],
                None => [None, None],
            })
            .collect();
        if before.iter().all(Option::is_none) {
            break;
        }
        out.push(before);
    }
    out.into_iter().rev().map(|round| round.into_iter().map(|s| s.cloned()).collect()).collect()
}

/// "2026" or "2026–27".
fn label(year: i64, parts: &[Part]) -> String {
    let (Some(first), Some(last)) = (parts.first(), parts.last()) else { return year.to_string() };
    let (from, to) = (date(first.start / DAY).0, date(last.end / DAY).0);
    if from == to { from.to_string() } else { format!("{from}–{:02}", to % 100) }
}

/// The season from what's here of it: `copy` gives a downloaded feed by its name.
pub fn season(sport: &Sport, year: i64, copy: &dyn Fn(&str) -> Option<Vec<u8>>, now: i64) -> Season {
    let key = sport.key;
    let table = copy(&format!("table-{key}-{year}")).and_then(|t| read_tables(sport, &t, true)).unwrap_or_default();
    if by_rounds(sport) {
        let mut rounds = year_rounds(sport, year, copy, now);
        if key == "f1" {
            dress(&mut rounds, copy(&circuits::feed().name).as_deref());
        }
        let tables: Vec<Table> = if key == "f1" {
            [("Drivers", "drivers"), ("Teams", "teams")].iter().filter_map(|(name, file)| points(name, &copy(&format!("f1-{file}-{year}"))?)).collect()
        } else {
            table.into_iter().map(|t| Table { name: "Drivers".into(), ..t }).collect()
        };
        let over = !rounds.is_empty() && rounds.iter().all(|r| r.over);
        let first = |t: &Table| {
            let (side, values) = t.rows.first()?;
            let points = t.columns.iter().position(|c| *c == "PTS").and_then(|n| values.get(n)).map(|n| format!("{n} points"));
            Some(Champion { name: side.names.first()?.clone(), logo: side.logo.clone(), note: points, ..Default::default() })
        };
        let champions = if over { tables.iter().filter_map(first).collect() } else { Vec::new() };
        // Before its first round a season's table is everyone on nothing.
        let begun = rounds.iter().any(|r| r.over);
        let mut out = Season { label: year.to_string(), rounds, tables: if begun { tables } else { Vec::new() }, champions, ..Default::default() };
        super::more::add(sport, year, &mut out, copy);
        if let (Some(c), Some(photo)) = (out.champions.first_mut(), out.tables.first().and_then(|t| t.about.first()?.photo.clone())) {
            (c.photo, c.cut) = (Some(photo), true);
        }
        if sport.shape == Shape::Meeting {
            let full = |of: &Season, name: &String| of.tables.first().and_then(|t| t.rows.iter().filter_map(|r| r.0.names.first()).find(|n| super::more::same(n, name))).unwrap_or(name).clone();
            let names: Vec<Option<String>> = out.rounds.iter().map(|r| r.winner.as_ref().map(|w| full(&out, w))).collect();
            out.rounds.iter_mut().zip(names).for_each(|(r, n)| r.by = n);
            // Next year's asks this year's, and this year's the last's: no further.
            if out.rounds.iter().any(|r| !r.over) && year >= date(now / DAY).0 {
                let last = season(sport, year - 1, copy, now);
                for r in out.rounds.iter_mut().filter(|r| !r.over) {
                    r.last_winner = last.rounds.iter().find(|x| x.title == r.title).and_then(|x| x.winner.as_ref()).map(|w| full(&last, w));
                    r.by = r.by.take().or_else(|| r.last_winner.clone());
                }
            }
        }
        return out;
    }
    let parts = parts(sport, year, copy);
    let months: Vec<Vec<u8>> = playoff_feeds(sport, &parts, now).iter().filter_map(|f| copy(&f.name)).collect();
    let mut series = series(sport, &months);
    let bracket = bracket(&series);
    let over = parts.last().is_some_and(|p| p.end < now);
    let last = bracket.last().and_then(|r| r[0].as_ref()).and_then(|s| Some((s, s.won?)));
    let name = |s: &Side| s.names.first().cloned().unwrap_or_default();
    let champions = match last {
        Some((s, w)) => {
            let (us, them) = (&s.sides[w], &s.sides[1 - w]);
            let score = |s: &Side| s.score.clone().unwrap_or_default();
            vec![Champion { name: name(us), logo: us.logo.clone(), note: Some(format!("{}: beat {} {}–{}", s.round, name(them), score(us), score(them))), ..Default::default() }]
        }
        // A league without playoffs is won by its table.
        None if over && table.len() == 1 && parts.len() == 1 => {
            table[0].rows.first().map(|(s, _)| Champion { name: name(s), logo: s.logo.clone(), ..Default::default() }).into_iter().collect()
        }
        None => Vec::new(),
    };
    if !bracket.is_empty() {
        series.clear();
    }
    let mut out = Season { label: label(year, &parts), parts, tables: table, bracket, series, champions, ..Default::default() };
    super::more::add(sport, year, &mut out, copy);
    out
}

#[cfg(test)]
mod tests {
    use super::super::events::sport_by_key;
    use super::*;
    use serde_json::json;

    fn at(day: &str) -> i64 {
        utc(&format!("{day}T00:00Z")).unwrap()
    }

    fn game(n: u32, day: &str, round: &str, a: (&str, bool), b: (&str, bool)) -> Value {
        let team = |t: (&str, bool)| json!({"team": {"id": t.0, "displayName": format!("Team {}", t.0)}, "winner": t.1, "score": if t.1 { "100" } else { "90" }});
        json!({"id": n.to_string(), "date": format!("{day}T00:00Z"), "season": {"type": 3}, "status": {"type": {"state": "post", "completed": true}},
            "competitions": [{"competitors": [team(a), team(b)], "notes": [{"headline": format!("{round} - Game {n}")}]}]})
    }

    /// Two semi-finals and a final, one side with a round less to play: the tree keeps its place empty.
    #[test]
    fn playoffs_make_a_tree() {
        let nba = sport_by_key("nba").unwrap();
        let month = json!({"events": [
            game(1, "2026-05-01", "First round", ("4", false), ("1", true)), game(2, "2026-05-03", "First round", ("4", false), ("1", true)),
            game(3, "2026-05-10", "East Finals", ("1", true), ("2", false)), game(4, "2026-05-12", "East Finals", ("2", true), ("1", false)), game(5, "2026-05-14", "East Finals", ("1", true), ("2", false)),
            game(6, "2026-05-11", "West Finals", ("3", true), ("5", false)),
            game(7, "2026-06-01", "NBA Finals", ("1", true), ("3", false)), game(8, "2026-06-03", "NBA Finals", ("3", false), ("1", true)),
        ]});
        let mut month = month;
        let mut stars = game(9, "2026-05-20", "All-Star Game", ("8", true), ("9", false));
        stars["competitions"][0]["type"] = json!({"abbreviation": "ALLSTAR"});
        month["events"].as_array_mut().unwrap().push(stars);
        let all = series(nba, &[serde_json::to_vec(&month).unwrap()]);
        assert_eq!(all.len(), 4);
        let tree = bracket(&all);
        let shape: Vec<Vec<Option<&str>>> = tree.iter().map(|r| r.iter().map(|s| s.as_ref().map(|s| s.round.as_str())).collect()).collect();
        assert_eq!(shape, vec![vec![Some("First round"), None, None, None], vec![Some("East Finals"), Some("West Finals")], vec![Some("NBA Finals")]]);
        let scores = |s: &Series| s.sides.iter().map(|x| x.score.clone().unwrap()).collect::<Vec<_>>();
        assert_eq!((scores(tree[1][0].as_ref().unwrap()), scores(tree[1][1].as_ref().unwrap())), (vec!["2".into(), "1".into()], vec!["100".into(), "90".into()]));
        // With the final still to be decided there's no tree, only the series.
        assert!(bracket(&all[1..]).is_empty());
    }

    /// A race series is its meetings with their winners, and turns to next year's once they are all over.
    #[test]
    fn a_race_season_has_its_winners() {
        let indy = sport_by_key("indycar").unwrap();
        let race = |n: u32, name: &str, day: &str, won: bool| json!({"id": n.to_string(), "name": name, "date": format!("{day}T18:00Z"),
            "competitions": [{"id": n.to_string(), "date": format!("{day}T18:00Z"), "status": {"type": {"state": if won { "post" } else { "pre" }}}, "competitors": [{"athlete": {"displayName": "A Driver"}, "winner": won}]}]});
        let year = |events: Vec<Value>| serde_json::to_vec(&json!({"leagues": [{"name": "IndyCar"}], "events": events})).unwrap();
        let (this, next) = (year(vec![race(2, "Indianapolis 500", "2026-05-24", true), race(1, "Grand Prix of Phoenix", "2026-03-07", true)]), year(vec![race(3, "Grand Prix of Phoenix", "2027-03-14", false)]));
        let copy = |name: &str| match name { "indycar-y2026" => Some(this.clone()), "indycar-y2027" => Some(next.clone()), _ => None };
        let now = at("2026-12-27");
        assert_eq!((round_year(indy, 2026, &copy, now), round_year(indy, 2027, &copy, now)), (2027, 2027));
        let s = season(indy, 2026, &copy, now);
        assert_eq!(s.rounds.iter().map(|r| (r.title.as_str(), r.winner.as_deref(), r.over)).collect::<Vec<_>>(), [("Phoenix", Some("A Driver"), true), ("Indianapolis 500", Some("A Driver"), true)]);
        assert_eq!(season(indy, 2027, &copy, now).rounds[0].winner, None);
        // One to come has who won it last, and its picture is theirs.
        assert_eq!((season(indy, 2027, &copy, now).rounds[0].last_winner.as_deref(), s.rounds[0].by.as_deref()), (Some("A Driver"), Some("A Driver")));
    }

    /// Next year's races are out before their times are: Formula 1's then come from ESPN, and MotoGP's have only days.
    #[test]
    fn next_year_shows_before_its_times_are_out() {
        let (f1, motogp) = (sport_by_key("f1").unwrap(), sport_by_key("motogp").unwrap());
        let jolpica = |races: Value| serde_json::to_vec(&json!({"MRData": {"RaceTable": {"Races": races}}})).unwrap();
        let last = jolpica(json!([{"season": "2026", "round": "1", "raceName": "Las Vegas Grand Prix", "date": "2026-11-21", "time": "04:00:00Z"}]));
        let race = |n: u32, name: &str, day: &str| json!({"id": n.to_string(), "name": name, "circuit": {"fullName": "A Circuit", "address": {"city": "Jeddah", "country": "Saudi Arabia"}}, "competitions": [{"id": "1", "type": {"abbreviation": "FP1"}, "date": format!("{day}T10:00Z"), "status": {"type": {"state": "pre"}}}, {"id": "2", "type": {"abbreviation": "Race"}, "date": format!("{day}T15:00Z"), "status": {"type": {"state": "pre"}}}]});
        let espn = serde_json::to_vec(&json!({"leagues": [{"name": "Formula 1"}], "events": [race(1, "Gulf Air Bahrain Grand Prix", "2027-03-14"), race(2, "Heineken Las Vegas Grand Prix", "2027-11-20"), race(3, "STC Saudi Arabian Grand Prix", "2027-03-21")]})).unwrap();
        let gp = serde_json::to_vec(&json!([{"kind": "TEST", "additional_name": "QATAR"}, {"kind": "GP", "additional_name": "SPAIN", "name": "GRAND PRIX OF SPAIN", "broadcasts": [], "date_start": "2027-05-07T08:00:00+02:00", "date_end": "2027-05-09T18:00:00+02:00"}])).unwrap();
        let copy = |name: &str| match name { "f1-2026" => Some(last.clone()), "f1-2027" => Some(jolpica(json!([]))), "f1-y2027" => Some(espn.clone()), "motogp-2027" => Some(gp.clone()), _ => None };
        let now = at("2026-12-27");
        assert_eq!(round_year(f1, 2026, &copy, now), 2027);
        let titles = |s: Season| s.rounds.iter().map(|r| r.title.clone()).collect::<Vec<_>>();
        assert_eq!((titles(season(f1, 2027, &copy, now)), titles(season(f1, 2026, &copy, now))), (vec!["Bahrain".into(), "Saudi Arabian".into(), "Las Vegas".into()], vec!["Las Vegas".into()]));
        let spain = season(motogp, 2027, &copy, now).rounds;
        assert_eq!((spain.len(), spain[0].title.as_str(), spain[0].over, spain[0].end), (1, "Spain", false, at("2027-05-09") + DAY / 2));
    }

    /// Baseball's spring isn't its season; a football league's only part is.
    #[test]
    fn a_season_leaves_out_whats_before_it() {
        let part = |name: &str| serde_json::to_vec(&json!({"name": name, "startDate": "2026-02-19T08:00Z", "endDate": "2026-03-25T06:59Z"})).unwrap();
        let mlb = |name: &str| match name { "part-mlb-2026-1" => Some(part("Spring Training")), "part-mlb-2026-2" => Some(part("Regular Season")), _ => None };
        let names = |parts: Vec<Part>| parts.into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(names(parts(sport_by_key("mlb").unwrap(), 2026, &mlb)), ["Regular season"]);
        let epl = |name: &str| (name == "part-epl-2026-1").then(|| part("2026-27 English Premier League"));
        assert_eq!(names(parts(sport_by_key("epl").unwrap(), 2026, &epl)), ["Season"]);
    }

    #[test]
    fn a_season_is_named_by_its_years() {
        let part = |name: &str, a: &str, b: &str| Part { name: name.into(), start: at(a), end: at(b) };
        assert_eq!(label(2027, &[part("Regular season", "2026-10-20", "2027-04-12"), part(PLAYOFFS, "2027-04-17", "2027-06-26")]), "2026–27");
        assert_eq!(label(2026, &[part("Season", "2026-02-20", "2026-12-06")]), "2026");
        assert_eq!((place("Monaco Grand Prix"), place("NASCAR Cup Series at Miami"), place("Grand Prix of Phoenix")), ("Monaco".into(), "Miami".into(), "Phoenix".into()));
    }
}
