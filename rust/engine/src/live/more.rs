//! What a season is told with beyond its calendar and its tables: how a championship went from race to race, who stood on
//! each podium, the league's leaders and awards. Some of it is asked for by what came before
//! (a league's leaders are numbers whose names are elsewhere), so it comes in turns, and a season shows without it.

use super::events::{Side, Sport, DAY};
use super::schedule::{id, list, owned, text, About, Feed, Table};
use super::season::{Round, Season};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

type Copy<'a> = &'a dyn Fn(&str) -> Option<Vec<u8>>;

/// A championship's points after each round, for its table's first few.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Run {
    pub rounds: Vec<String>,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Line {
    pub name: String,
    pub short: Option<String>,
    pub points: Vec<f64>,
}

/// Something of the season in a line: "Most wins", who and how many.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Fact {
    pub what: String,
    pub who: String,
    pub note: Option<String>,
}

/// People under one heading: a league's top scorers, or its awards.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Board {
    pub name: String,
    pub rows: Vec<Honour>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Honour {
    /// The award, on the board of them.
    pub what: Option<String>,
    pub name: String,
    pub value: Option<String>,
    pub note: Option<String>,
    pub photo: Option<String>,
    pub logo: Option<String>,
}

const HOUR: i64 = 60;
/// What a finished season's files say doesn't change.
const KEPT: i64 = 180 * 24 * HOUR;
/// How many of a table are drawn as lines.
const LINES: usize = 10;
const LEADERS: usize = 3;
const BOARDS: usize = 6;

fn json(copy: Copy, name: &str) -> Option<Value> {
    serde_json::from_slice(&copy(name)?).ok()
}

fn secure(v: &Value) -> Option<String> {
    Some(text(&v["$ref"])?.replacen("http:", "https:", 1))
}

/// The number a reference ends in: ".../athletes/3945274?lang=en".
fn last_part(url: &str) -> &str {
    url.split('?').next().unwrap_or(url).rsplit('/').next().unwrap_or("")
}

/// The stages of a league's year, as it lists them, by their numbers. None listed yet: those most have.
pub fn part_ids(sport: &Sport, year: i64, copy: Copy) -> Vec<String> {
    let listed = json(copy, &format!("types-{}-{year}", sport.key)).map(|v| list(&v["items"]).iter().filter_map(secure).map(|u| last_part(&u).to_string()).filter(|n| n.len() < 4).collect::<Vec<_>>());
    listed.filter(|l| !l.is_empty()).unwrap_or_else(|| [1, 2, 5, 3].map(|n: u8| n.to_string()).to_vec())
}

fn league(sport: &Sport) -> Option<String> {
    let (kind, league) = sport.espn?.split_once('/')?;
    Some(format!("https://sports.core.api.espn.com/v2/sports/{kind}/leagues/{league}"))
}

/// What to download next, given what's here. Asked again after each turn, until there's nothing new.
pub fn feeds(sport: &Sport, year: i64, s: &Season, copy: Copy, now: i64) -> Vec<Feed> {
    let key = sport.key;
    let feed = |name: String, url: String, fresh_minutes: i64| Feed { name, url, fresh_minutes };
    let (begun, over) = if s.rounds.is_empty() { (s.parts.first().is_some_and(|p| p.start < now), s.parts.last().is_some_and(|p| p.end < now)) } else { (s.rounds[0].over, s.rounds.iter().all(|r| r.over)) };
    let fresh = if over { KEPT } else { 3 * HOUR };
    // ESPN's list of a card sport's champions is years old, so there's nothing more to ask of those.
    if !begun || sport.is_card() {
        return Vec::new();
    }
    match key {
        "f1" => {
            let of = |name: &str, path: &str, from: usize| feed(format!("f1-{name}-{year}"), format!("https://api.jolpi.ca/ergast/f1/{year}/{path}/?limit={PAGE}&offset={from}"), fresh);
            let mut out = vec![of("pole", "qualifying/1", 0), feed(format!("f1-run-{year}"), format!("https://site.api.espn.com/apis/v2/sports/racing/f1/standings?season={year}"), fresh)];
            for (name, path) in F1_ORDERS {
                // The first page says how many there are.
                let all = json(copy, &format!("f1-{name}0-{year}")).and_then(|v| id(&v["MRData"]["total"]).parse::<usize>().ok()).unwrap_or(1);
                out.extend((0..all.max(1).div_ceil(PAGE)).map(|n| of(&format!("{name}{n}"), path, n * PAGE)));
            }
            out
        }
        "motogp" => motogp_feeds(year, copy, over),
        _ if super::season::by_rounds(sport) => Vec::new(),
        _ => league_feeds(sport, year, s, copy, over, fresh),
    }
}

/// Formula 1's finishing orders, a page at a time: the races' and the sprints'.
const F1_ORDERS: [(&str, &str); 2] = [("results", "results"), ("sprints", "sprint")];
const PAGE: usize = 100;

/// Every line of those pages, by its round, or none while a page is missing.
pub(super) fn f1_orders(year: i64, name: &str, of: &str, copy: Copy) -> Option<Vec<(String, Value)>> {
    let mut out = Vec::new();
    let mut pages = 1;
    let mut n = 0;
    while n < pages {
        let v = json(copy, &format!("f1-{name}{n}-{year}"))?;
        pages = id(&v["MRData"]["total"]).parse::<usize>().unwrap_or(0).div_ceil(PAGE);
        for race in list(&v["MRData"]["RaceTable"]["Races"]) {
            let key = format!("f1:{}:{}", id(&race["season"]), id(&race["round"]));
            out.extend(list(&race[of]).iter().map(|r| (key.clone(), r.clone())));
        }
        n += 1;
    }
    Some(out)
}

const MOTOGP: &str = "https://api.pulselive.motogp.com/motogp/v1/results";

/// MotoGP gives no table: each race's and sprint's order with its points, by event and session.
fn motogp_feeds(year: i64, copy: Copy, over: bool) -> Vec<Feed> {
    let feed = |name: String, path: String, fresh_minutes: i64| Feed { name, url: format!("{MOTOGP}/{path}"), fresh_minutes };
    let mut out = vec![feed("motogp-seasons".into(), "seasons".into(), 7 * 24 * HOUR)];
    let Some(season) = json(copy, "motogp-seasons").and_then(|v| list(&v).iter().find(|s| s["year"] == year).and_then(|s| owned(&s["id"]))) else { return out };
    out.push(feed(format!("motogp-classes-{year}"), format!("categories?seasonUuid={season}"), KEPT));
    out.push(feed(format!("motogp-events-{year}"), format!("events?seasonUuid={season}&isFinished=true"), if over { KEPT } else { 3 * HOUR }));
    let Some(class) = json(copy, &format!("motogp-classes-{year}")).and_then(|v| list(&v).iter().find(|c| text(&c["name"]).is_some_and(|n| n.starts_with("MotoGP"))).and_then(|c| owned(&c["id"]))) else { return out };
    for e in motogp_events(year, copy) {
        let event = id(&e["id"]);
        // An event's sessions, and their orders once it's finished, don't change.
        out.push(feed(format!("motogp-sessions-{event}"), format!("sessions?eventUuid={event}&categoryUuid={class}"), KEPT));
        out.extend(motogp_races(&event, copy).into_iter().map(|(_, n)| feed(format!("motogp-order-{n}"), format!("session/{n}/classification?test=false"), KEPT)));
    }
    out
}

fn motogp_events(year: i64, copy: Copy) -> Vec<Value> {
    let mut all: Vec<Value> = json(copy, &format!("motogp-events-{year}")).map(|v| list(&v).iter().filter(|e| e["test"] != true).cloned().collect()).unwrap_or_default();
    all.sort_by_key(|e| owned(&e["date_start"]));
    all
}

/// An event's sessions with points: whether each is the race, not the sprint, and its number.
fn motogp_races(event: &str, copy: Copy) -> Vec<(bool, String)> {
    let v = json(copy, &format!("motogp-sessions-{event}")).unwrap_or_default();
    list(&v).iter().filter_map(|s| match text(&s["type"])? { "RAC" => Some((true, id(&s["id"]))), "SPR" => Some((false, id(&s["id"]))), _ => None }).collect()
}

fn league_feeds(sport: &Sport, year: i64, s: &Season, copy: Copy, over: bool, fresh: i64) -> Vec<Feed> {
    let (Some(base), key) = (league(sport), sport.key) else { return Vec::new() };
    // The part the leaders are of: the regular season, or a league's only one.
    let stage = part_ids(sport, year, copy).into_iter().find(|n| json(copy, &format!("part-{key}-{year}-{n}")).is_some_and(|v| super::season::stage(&v).is_some_and(|p| s.parts.iter().any(|x| x.name == p) && p != "Play-In"))).unwrap_or("1".into());
    let mut out = vec![Feed { name: format!("leaders-{key}-{year}"), url: format!("{base}/seasons/{year}/types/{stage}/leaders?limit={LEADERS}"), fresh_minutes: fresh }];
    if over {
        out.push(Feed { name: format!("awards-{key}-{year}"), url: format!("{base}/seasons/{year}/awards"), fresh_minutes: 7 * 24 * HOUR });
    }
    let awards = json(copy, &format!("awards-{key}-{year}")).unwrap_or_default();
    let awards: Vec<String> = list(&awards["items"]).iter().take(24).filter_map(secure).collect();
    out.extend(awards.iter().map(|u| Feed { name: format!("award-{key}-{year}-{}", last_part(u)), url: u.clone(), fresh_minutes: KEPT }));
    let mut people: Vec<String> = boards(key, year, copy).iter().flat_map(|(_, rows)| rows.iter().filter_map(|r| secure(&r["athlete"]))).collect();
    people.extend(awards.iter().filter_map(|u| json(copy, &format!("award-{key}-{year}-{}", last_part(u)))).filter_map(|v| secure(&sole_winner(&v)?["athlete"])));
    let mut seen = HashSet::new();
    out.extend(people.into_iter().filter(|u| seen.insert(last_part(u).to_string())).map(|u| Feed { name: format!("person-{key}-{}", last_part(&u)), url: u, fresh_minutes: 30 * 24 * HOUR }));
    out
}

/// The leaders' headings and who is under each.
fn boards(key: &str, year: i64, copy: Copy) -> Vec<(String, Vec<Value>)> {
    let v = json(copy, &format!("leaders-{key}-{year}")).unwrap_or_default();
    // Football's come twice, by total and by match.
    let mut seen = HashSet::new();
    list(&v["categories"]).iter().filter(|c| !list(&c["leaders"]).is_empty() && seen.insert(text(&c["displayName"]))).take(BOARDS).filter_map(|c| Some((owned(&c["displayName"])?, list(&c["leaders"]).iter().take(LEADERS).cloned().collect()))).collect()
}

/// An award's winner; an all-star team has five.
fn sole_winner(award: &Value) -> Option<&Value> {
    match list(&award["winners"]) { [one] => Some(one), _ => None }
}

/// Adds what's here to a season.
pub fn add(sport: &Sport, year: i64, s: &mut Season, copy: Copy) {
    match sport.key {
        "f1" => f1(year, s, copy),
        "motogp" => motogp(year, s, copy),
        _ if sport.is_card() => {}
        _ if super::season::by_rounds(sport) => {
            let v = json(copy, &format!("{}-y{year}", sport.key)).unwrap_or_default();
            for e in list(&v["events"]) {
                let Some(r) = s.rounds.iter_mut().find(|r| r.key == format!("{}:{}", sport.key, id(&e["id"])) && r.over) else { continue };
                let mut first: Vec<(i64, String)> = list(&e["competitions"]).last().map_or(&[][..], |c| list(&c["competitors"])).iter().filter_map(|c| Some((c["order"].as_i64().filter(|n| (1..=3).contains(n))?, owned(&c["athlete"]["displayName"])?))).collect();
                first.sort();
                // An order that isn't the finish has another in front.
                r.podium = first.into_iter().map(|f| f.1).collect();
                if r.podium.first() != r.winner.as_ref() {
                    r.podium.clear();
                }
            }
            for t in &mut s.tables {
                count(t, &s.rounds, false);
            }
        }
        key => people(key, year, s, copy),
    }
    if !s.rounds.is_empty() && !sport.is_card() {
        facts(s);
    }
}

/// Lower case, without accents: "Pérez" and "PEREZ" are one.
fn ascii(t: &str) -> String {
    use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};
    t.nfd().filter(|c| !is_combining_mark(*c)).flat_map(char::to_lowercase).collect()
}

/// Whether a table's "Kimi Antonelli" is a podium's "Antonelli".
pub(super) fn same(full: &str, name: &str) -> bool {
    let (full, name) = (ascii(full), ascii(name));
    full == name || full.ends_with(&format!(" {name}"))
}

/// Has a drivers' table say how often each won and stood on the podium, before their points.
fn count(t: &mut Table, rounds: &[Round], poles: bool) {
    if rounds.iter().all(|r| r.podium.is_empty()) {
        return;
    }
    let Some(points) = t.columns.iter().position(|c| *c == "PTS") else { return };
    for (who, values) in &mut t.rows {
        let name = who.names.first().cloned().unwrap_or_default();
        let on = |most: usize| rounds.iter().filter(|r| r.podium.iter().take(most).any(|p| same(&name, p))).count().to_string();
        let total = values.get(points).cloned().unwrap_or_default();
        *values = vec![on(1), on(3)];
        if poles {
            values.push(rounds.iter().filter(|r| r.pole.as_ref().is_some_and(|p| same(&name, p))).count().to_string());
        }
        values.push(total);
    }
    t.columns = if poles { vec!["Wins", "Podiums", "Poles", "PTS"] } else { vec!["Wins", "Podiums", "PTS"] };
}

fn f1(year: i64, s: &mut Season, copy: Copy) {
    let results = f1_orders(year, "results", "Results", copy);
    let sprints = f1_orders(year, "sprints", "SprintResults", copy);
    let poles = json(copy, &format!("f1-pole-{year}")).unwrap_or_default();
    let poles: HashMap<String, String> = list(&poles["MRData"]["RaceTable"]["Races"]).iter().filter_map(|r| Some((format!("f1:{}:{}", id(&r["season"]), id(&r["round"])), owned(&r["QualifyingResults"][0]["Driver"]["familyName"])?))).collect();
    for r in &mut s.rounds {
        let mine = |keep: &dyn Fn(&Value) -> bool| results.iter().flatten().filter(|x| x.0 == r.key && keep(&x.1)).filter_map(|x| owned(&x.1["Driver"]["familyName"])).collect::<Vec<_>>();
        // They come in their order.
        r.podium = mine(&|x| ["1", "2", "3"].contains(&text(&x["position"]).unwrap_or("")));
        r.fastest = mine(&|x| x["FastestLap"]["rank"] == "1").pop();
        r.pole = poles.get(&r.key).cloned();
    }
    if let Some(t) = s.tables.first_mut() {
        count(t, &s.rounds, true);
    }
    let went = json(copy, &format!("f1-run-{year}")).unwrap_or_default();
    let went = &went["children"][0]["standings"]["entries"];
    let held: Vec<&Round> = s.rounds.iter().filter(|r| results.iter().flatten().any(|x| x.0 == r.key)).collect();
    // ESPN's short names for them, in the same order: "AUS", "CHN".
    let short: Vec<String> = list(&went[0]["stats"]).iter().filter(|s| s["played"] == true).filter_map(|s| owned(&s["abbreviation"])).collect();
    let rounds: Vec<String> = if short.len() == held.len() { short } else { (1..=held.len()).map(|n| n.to_string()).collect() };
    let mut runs = Vec::new();
    for (n, t) in s.tables.iter_mut().enumerate() {
        t.about.resize(t.rows.len(), About::default());
        let mut run = Run { rounds: rounds.clone(), lines: Vec::new() };
        for ((who, values), about) in t.rows.iter().zip(&mut t.about) {
            let name = who.names.first().cloned().unwrap_or_default();
            if n == 0 {
                let e = list(went).iter().find(|e| who.short.is_some() && who.short.as_deref() == text(&e["athlete"]["abbreviation"]));
                about.photo = e.and_then(|e| text(&e["athlete"]["id"])).map(|id| format!("https://a.espncdn.com/combiner/i?img=/i/headshots/rpm/players/full/{id}.png&w=350&h=254"));
            }
            let mine = |x: &Value| if n == 0 { who.short.is_some() && who.short.as_deref() == text(&x["Driver"]["code"]) } else { text(&x["Constructor"]["name"]) == Some(&name) };
            let each: Vec<f64> = held.iter().map(|r| results.iter().chain(&sprints).flatten().filter(|x| x.0 == r.key && mine(&x.1)).filter_map(|x| text(&x.1["points"])?.parse::<f64>().ok()).sum()).collect();
            // Points taken away since: a line that ends elsewhere than the table is no help.
            let total: Option<f64> = values.last().and_then(|p| p.parse().ok());
            if run.lines.len() < LINES && Some(each.iter().sum::<f64>()) == total {
                run.lines.push(Line { name, short: who.short.clone(), points: summed(&each) });
            }
        }
        runs.push(run);
    }
    if sprints.is_some() && !held.is_empty() {
        s.runs = runs;
    }
}

fn summed(each: &[f64]) -> Vec<f64> {
    each.iter().scan(0.0, |sum, p| { *sum += p; Some(*sum) }).collect()
}

/// The order MotoGP's race of a round finished in.
pub(super) fn motogp_order(year: i64, r: &Round, copy: Copy) -> Option<Value> {
    let e = motogp_events(year, copy).into_iter().find(|e| motogp_at(e, r))?;
    let (_, n) = motogp_races(&id(&e["id"]), copy).into_iter().find(|x| x.0)?;
    json(copy, &format!("motogp-order-{n}"))
}

/// Whether an event of its results is a round of its calendar: they start within a day of each other.
fn motogp_at(e: &Value, r: &Round) -> bool {
    let day = text(&e["date_start"]).and_then(|d| d.get(..10)).unwrap_or("");
    super::events::utc(&format!("{day}T12:00Z")).is_some_and(|d| (r.start - d).abs() <= DAY)
}

/// MotoGP's championship, added up from its races and sprints.
fn motogp(year: i64, s: &mut Season, copy: Copy) {
    #[derive(Default)]
    struct Rider { team: String, short: String, each: BTreeMap<usize, f64>, wins: usize, podiums: usize }
    let mut riders: HashMap<String, Rider> = HashMap::new();
    let mut held = Vec::new();
    for e in motogp_events(year, copy) {
        let races = motogp_races(&id(&e["id"]), copy);
        let orders: Vec<(bool, Value)> = races.iter().filter_map(|(race, n)| Some((*race, json(copy, &format!("motogp-order-{n}"))?))).collect();
        // Half an event would put the table wrong.
        if races.is_empty() || orders.len() < races.len() {
            return;
        }
        let at = held.len();
        held.push(owned(&e["short_name"]).unwrap_or_default());
        for (race, order) in &orders {
            let mut podium = Vec::new();
            for r in list(&order["classification"]) {
                let Some(name) = owned(&r["rider"]["full_name"]) else { continue };
                let place = r["position"].as_i64().unwrap_or(0);
                let rider = riders.entry(name.clone()).or_default();
                rider.team = owned(&r["team"]["name"]).unwrap_or_default();
                *rider.each.entry(at).or_default() += r["points"].as_f64().unwrap_or(0.0);
                if *race && (1..=3).contains(&place) {
                    rider.podiums += 1;
                    rider.wins += usize::from(place == 1);
                    podium.push((place, name));
                }
            }
            podium.sort();
            if *race {
                if let Some(r) = s.rounds.iter_mut().find(|r| motogp_at(&e, r)) {
                    r.podium = podium.into_iter().map(|p| p.1).collect();
                    r.winner = r.podium.first().cloned();
                }
            }
        }
    }
    if held.is_empty() {
        return;
    }
    let whole = |r: &Rider| summed(&(0..held.len()).map(|n| r.each.get(&n).copied().unwrap_or(0.0)).collect::<Vec<_>>());
    let show = |p: f64| if p.fract() == 0.0 { format!("{p:.0}") } else { p.to_string() };
    let mut all: Vec<(String, Rider, Vec<f64>)> = riders.into_iter().map(|(n, r)| { let w = whole(&r); (n, r, w) }).collect();
    // By family name, with an initial where two share it.
    let family = |n: &str| n.split_once(' ').map_or(n, |n| n.1).to_string();
    let names: Vec<String> = all.iter().map(|a| family(&a.0)).collect();
    for (name, r, _) in &mut all {
        let mine = family(name);
        r.short = if names.iter().filter(|n| **n == mine).count() > 1 { format!("{}. {mine}", name.chars().next().unwrap_or(' ')) } else { mine };
    }
    let total = |w: &[f64]| w.last().copied().unwrap_or(0.0);
    all.sort_by(|a, b| total(&b.2).total_cmp(&total(&a.2)).then(b.1.wins.cmp(&a.1.wins)).then(a.0.cmp(&b.0)));
    let mut teams: HashMap<String, Vec<f64>> = HashMap::new();
    for (_, r, w) in &all {
        let t = teams.entry(r.team.clone()).or_insert_with(|| vec![0.0; held.len()]);
        t.iter_mut().zip(w).for_each(|(t, p)| *t += p);
    }
    let mut teams: Vec<_> = teams.into_iter().collect();
    teams.sort_by(|a, b| total(&b.1).total_cmp(&total(&a.1)).then(a.0.cmp(&b.0)));
    let side = |name: &str, short: Option<&str>| Side { names: vec![name.into()], short: short.map(str::to_string), ..Default::default() };
    let line = |name: &str, short: Option<&str>, w: &[f64]| Line { name: name.into(), short: short.map(str::to_string), points: w.to_vec() };
    s.runs = vec![
        Run { rounds: held.clone(), lines: all.iter().take(LINES).map(|(n, r, w)| line(n, Some(&r.short), w)).collect() },
        Run { rounds: held, lines: teams.iter().take(LINES).map(|(n, w)| line(n, None, w)).collect() },
    ];
    s.tables = vec![
        Table { name: "Riders".into(), columns: vec!["Wins", "Podiums", "PTS"], rows: all.iter().map(|(n, r, w)| (side(n, Some(&r.short)), vec![r.wins.to_string(), r.podiums.to_string(), show(total(w))])).collect(), about: all.iter().map(|(_, r, _)| About { note: Some(r.team.clone()), ..Default::default() }).collect() },
        Table { name: "Teams".into(), columns: vec!["PTS"], rows: teams.iter().map(|(n, w)| (side(n, None), vec![show(total(w))])).collect(), about: Vec::new() },
    ];
    if s.rounds.iter().all(|r| r.over) {
        s.champions = s.tables.iter().filter_map(|t| t.rows.first()).map(|(who, v)| super::season::Champion { name: who.names[0].clone(), note: v.last().map(|p| format!("{p} points")), ..Default::default() }).collect();
    }
}

/// What stands out of a season of races.
fn facts(s: &mut Season) {
    let Some(t) = s.tables.first() else { return };
    let name = |n: usize| t.rows.get(n).and_then(|r| r.0.names.first()).cloned().unwrap_or_default();
    let most = |column: &str| -> Option<(String, usize)> {
        let at = t.columns.iter().position(|c| *c == column)?;
        let n = |r: &(Side, Vec<String>)| r.1.get(at).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
        let best = t.rows.iter().map(n).max().filter(|n| *n > 0)?;
        let who: Vec<String> = t.rows.iter().filter(|r| n(r) == best).filter_map(|r| r.0.names.first().cloned()).collect();
        Some((if who.len() > 2 { format!("{} drivers", who.len()) } else { who.join(" and ") }, best))
    };
    let mut out = Vec::new();
    for (what, column) in [("Most wins", "Wins"), ("Most podiums", "Podiums"), ("Most poles", "Poles")] {
        out.extend(most(column).map(|(who, n)| Fact { what: what.into(), who, note: Some(n.to_string()) }));
    }
    let mut fast: HashMap<&String, usize> = HashMap::new();
    s.rounds.iter().filter_map(|r| r.fastest.as_ref()).for_each(|f| *fast.entry(f).or_default() += 1);
    if let Some((who, n)) = fast.iter().max_by_key(|(who, n)| (**n, std::cmp::Reverse(**who))) {
        let full = t.rows.iter().filter_map(|r| r.0.names.first()).find(|f| same(f, who)).unwrap_or(who);
        out.push(Fact { what: "Most fastest laps".into(), who: full.clone(), note: Some(n.to_string()) });
    }
    let points = |n: usize| t.columns.iter().position(|c| *c == "PTS").and_then(|at| t.rows.get(n)?.1.get(at)?.parse::<f64>().ok());
    if let (Some(a), Some(b)) = (points(0), points(1)) {
        out.push(Fact { what: if s.rounds.iter().all(|r| r.over) { "Won by" } else { "Leads by" }.into(), who: name(0), note: Some(format!("{} points", a - b)) });
    }
    if let Some(run) = s.runs.first().filter(|r| r.lines.len() > 1 && r.lines[0].name == name(0)) {
        // The first round after which nobody else was level or ahead again.
        let ahead = |n: usize| run.lines[1..].iter().all(|l| l.points[n] < run.lines[0].points[n]);
        let from = (0..run.rounds.len()).rev().take_while(|n| ahead(*n)).last();
        out.extend(from.map(|n| Fact { what: "Led for good from".into(), who: format!("Round {}", n + 1), note: s.rounds.iter().filter(|r| r.over).nth(n).filter(|_| s.rounds.iter().filter(|r| r.over).count() == run.rounds.len()).map(|r| r.title.clone()) }));
    }
    s.facts = out;
}

/// A league's leaders and its awards, with their names and faces.
fn people(key: &str, year: i64, s: &mut Season, copy: Copy) {
    let teams: HashMap<String, (Option<String>, Option<String>)> = s.tables.iter().flat_map(|t| &t.rows).filter_map(|(w, _)| Some((w.id.as_ref()?.rsplit(':').next()?.to_string(), (w.short.clone(), w.logo.clone())))).collect();
    let of = |who: &Value, what: Option<String>, value: Option<String>| {
        let v = json(copy, &format!("person-{key}-{}", last_part(&secure(&who["athlete"])?)))?;
        let team = secure(&who["team"]).and_then(|u| teams.get(last_part(&u)).cloned()).unwrap_or_default();
        Some(Honour { what, name: owned(&v["displayName"])?, value, note: team.0, photo: owned(&v["headshot"]["href"]), logo: team.1 })
    };
    let number = |r: &Value| {
        let shown = owned(&r["displayValue"])?;
        // "Matches: 35, Goals: 27" is a sentence.
        Some(if shown.len() > 8 { r["value"].as_f64().map(|n| if n.fract() == 0.0 { format!("{n:.0}") } else { format!("{n:.1}") })? } else { shown })
    };
    for (name, rows) in boards(key, year, copy) {
        let rows: Vec<Honour> = rows.iter().filter_map(|r| of(r, None, number(r))).collect();
        if !rows.is_empty() {
            s.boards.push(Board { name, rows });
        }
    }
    let v = json(copy, &format!("awards-{key}-{year}")).unwrap_or_default();
    let awards = list(&v["items"]).iter().filter_map(secure).filter_map(|u| json(copy, &format!("award-{key}-{year}-{}", last_part(&u))));
    let rows: Vec<Honour> = awards.filter_map(|a| of(sole_winner(&a)?, owned(&a["name"]), None)).take(12).collect();
    if !rows.is_empty() {
        s.boards.insert(0, Board { name: "Awards".into(), rows });
    }
}

#[cfg(test)]
mod tests {
    use super::super::events::{sport_by_key, utc};
    use super::super::season::season;
    use super::*;
    use serde_json::json;

    fn files(all: Vec<(&'static str, Value)>) -> impl Fn(&str) -> Option<Vec<u8>> {
        move |name: &str| all.iter().find(|f| f.0 == name).map(|f| serde_json::to_vec(&f.1).unwrap())
    }

    /// Formula 1: each race's podium, who won how often, and the points race by race, which end where the table does.
    #[test]
    fn a_championship_is_told_race_by_race() {
        let races = |of: &str, who: [&str; 2]| json!({"MRData": {"RaceTable": {"Races": (1..3).map(|n| json!({"season": "2026", "round": n.to_string(), "raceName": format!("Place {n} Grand Prix"), "date": format!("2026-03-0{n}"), "time": "04:00:00Z", of: [{"Driver": {"familyName": who[n - 1]}}]})).collect::<Vec<_>>()}}});
        let order = |of: &str, each: [[(&str, &str, u32); 3]; 2]| json!({"MRData": {"total": "6", "RaceTable": {"Races": each.iter().enumerate().map(|(n, o)| json!({"season": "2026", "round": (n + 1).to_string(), of: o.iter().enumerate().map(|(p, x)| json!({"position": (p + 1).to_string(), "points": x.2.to_string(), "Driver": {"code": x.0, "familyName": x.1}, "Constructor": {"name": "Red Bull"}, "FastestLap": {"rank": (p + 1).to_string()}})).collect::<Vec<_>>()})).collect::<Vec<_>>()}}});
        let driver = |given: &str, family: &str, code: &str, points: &str| json!({"points": points, "Driver": {"givenName": given, "familyName": family, "code": code}, "Constructors": [{"name": "Red Bull"}]});
        let went = |code: &str, id: &str, each: [u32; 2]| json!({"athlete": {"id": id, "abbreviation": code}, "stats": [{"name": "rank"}, {"abbreviation": "AUS", "played": true, "value": each[0]}, {"abbreviation": "BRN", "played": false, "value": 0}, {"abbreviation": "CHN", "played": true, "value": each[1]}]});
        let copy = files(vec![
            ("f1-2026", races("none", ["", ""])), ("f1-won-2026", races("Results", ["Pérez", "Norris"])), ("f1-results0-2026", order("Results", [[("PER", "Pérez", 25), ("NOR", "Norris", 18), ("ALB", "Albon", 15)], [("NOR", "Norris", 20), ("PER", "Pérez", 18), ("ALB", "Albon", 15)]])), ("f1-sprints0-2026", json!({"MRData": {"total": "0", "RaceTable": {"Races": []}}})),
            ("f1-pole-2026", races("QualifyingResults", ["Norris", "Norris"])),
            ("f1-drivers-2026", json!({"MRData": {"StandingsTable": {"StandingsLists": [{"DriverStandings": [driver("Sergio", "Pérez", "PER", "43"), driver("Lando", "Norris", "NOR", "40")]}]}}})),
            ("f1-run-2026", json!({"children": [{"standings": {"entries": [went("NOR", "7", [18, 20]), went("PER", "8", [25, 18])]}}]})),
        ]);
        let s = season(sport_by_key("f1").unwrap(), 2026, &copy, utc("2026-12-27T00:00Z").unwrap());
        assert_eq!((s.rounds[0].podium.clone(), s.rounds[1].pole.as_deref()), (vec!["Pérez".into(), "Norris".into(), "Albon".into()], Some("Norris")));
        let t = &s.tables[0];
        assert_eq!((t.columns.clone(), t.rows[0].1.clone(), t.rows[1].1.clone()), (vec!["Wins", "Podiums", "Poles", "PTS"], vec!["1".into(), "2".into(), "0".into(), "43".to_string()], vec!["1".into(), "2".into(), "2".into(), "40".to_string()]));
        assert_eq!((t.about[0].note.as_deref(), t.about[0].photo.as_ref().is_some_and(|p| p.contains("/8.png"))), (Some("Red Bull"), true));
        // Norris's 38 in the races isn't his 40 in the table: no line for him.
        assert_eq!((s.runs[0].rounds.clone(), s.runs[0].lines.iter().map(|l| (l.name.as_str(), l.points.clone())).collect::<Vec<_>>()), (vec!["AUS".to_string(), "CHN".into()], vec![("Sergio Pérez", vec![25.0, 43.0])]));
        let fact = |what: &str| s.facts.iter().find(|f| f.what == what).map(|f| (f.who.clone(), f.note.clone().unwrap()));
        assert_eq!((fact("Won by"), fact("Most wins"), fact("Most poles")), (Some(("Sergio Pérez".into(), "3 points".into())), Some(("Sergio Pérez and Lando Norris".into(), "1".into())), Some(("Lando Norris".into(), "2".into()))));
    }

    /// MotoGP has no table to read: it's added up, sprints and all, and not from half an event.
    #[test]
    fn motogps_table_is_added_up() {
        let team = |who: &str| if who == "Pecco B" { "Blue" } else { "Red" };
        let order = |a: (&str, u8), b: (&str, u8)| json!({"classification": [{"position": 1, "points": a.1, "rider": {"full_name": a.0}, "team": {"name": team(a.0)}}, {"position": 2, "points": b.1, "rider": {"full_name": b.0}, "team": {"name": team(b.0)}}]});
        let all = |with_race: bool| {
            let mut f = vec![
                ("motogp-2026", json!([{"kind": "GP", "additional_name": "THAILAND", "date_start": "2026-02-27T08:00:00+07:00", "date_end": "2026-03-01T18:00:00+07:00"}])),
                ("motogp-seasons", json!([{"id": "y", "year": 2026}])), ("motogp-classes-2026", json!([{"id": "c", "name": "MotoGP\u{2122}"}])),
                ("motogp-events-2026", json!([{"id": "e", "short_name": "THA", "date_start": "2026-02-27", "test": false}])),
                ("motogp-sessions-e", json!([{"id": "q", "type": "Q"}, {"id": "s", "type": "SPR"}, {"id": "r", "type": "RAC"}])), ("motogp-order-s", order(("Marc M", 12), ("Pecco B", 9))),
            ];
            if with_race { f.push(("motogp-order-r", order(("Pecco B", 25), ("Marc M", 20)))); }
            files(f)
        };
        let now = utc("2026-12-27T00:00Z").unwrap();
        let motogp = sport_by_key("motogp").unwrap();
        let s = season(motogp, 2026, &all(true), now);
        assert_eq!(s.tables[0].rows.iter().map(|r| (r.0.names[0].as_str(), r.1.join(" "))).collect::<Vec<_>>(), [("Pecco B", "1 1 34".to_string()), ("Marc M", "0 1 32".into())]);
        assert_eq!((s.rounds[0].winner.as_deref(), s.champions[0].name.as_str(), s.tables[1].rows[0].0.names[0].as_str()), (Some("Pecco B"), "Pecco B", "Blue"));
        let copy = all(false);
        let half = season(motogp, 2026, &copy, now);
        assert!(half.tables.is_empty());
        assert!(feeds(motogp, 2026, &half, &copy, now).iter().any(|f| f.name == "motogp-order-r"), "the race is asked for next");
    }

    /// A cup's stages go by their own names, both conferences' as one, and none twice.
    #[test]
    fn stages_have_their_names() {
        let part = |name: &str, a: &str, b: &str| json!({"name": name, "startDate": format!("2026-{a}T00:00Z"), "endDate": format!("2026-{b}T00:00Z")});
        let refs = |n: usize| json!({"items": (1..=n).map(|n| json!({"$ref": format!("http://x/types/{n}?lang=en")})).collect::<Vec<_>>()});
        let ucl = files(vec![("types-ucl-2026", refs(4)), ("part-ucl-2026-1", part("League Phase", "08-27", "09-15")), ("part-ucl-2026-2", part("Knockout Round Playoffs", "09-15", "10-08")), ("part-ucl-2026-3", part("Round of 16", "10-08", "10-20")), ("part-ucl-2026-4", part("Final", "11-01", "11-02"))]);
        let names = |key: &str, copy: Copy| super::super::season::parts(sport_by_key(key).unwrap(), 2026, copy).into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(names("ucl", &ucl), ["League Phase", "Knockout play-offs", "Round of 16", "Final"]);
        let mls = files(vec![("types-mls-2026", refs(4)), ("part-mls-2026-1", part("Regular Season", "01-01", "11-09")), ("part-mls-2026-2", part("All-Star Game", "07-29", "07-30")), ("part-mls-2026-3", part("Eastern Conference Playoffs - Wild Card", "11-09", "11-20")), ("part-mls-2026-4", part("Western Conference Playoffs - Wild Card", "11-09", "11-20"))]);
        assert_eq!(names("mls", &mls), ["Regular season", "Wild Card"]);
    }
}
