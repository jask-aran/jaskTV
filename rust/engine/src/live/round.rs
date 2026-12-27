//! One round of a season on a page of its own: when each session is, how it finished, who fights on a card, and who has
//! won there before. All of it is out of the season's own files but for a circuit's past winners.

use super::events::{date, Shape, Side, Sport, DAY};
use super::schedule::{id, list, owned, side, text, Feed};
use super::season::{calendar_feeds, place, season, sessions, Round, Season};
use serde::Serialize;
use serde_json::Value;

type Copy<'a> = &'a dyn Fn(&str) -> Option<Vec<u8>>;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Detail {
    pub sessions: Vec<Session>,
    /// How it finished, the winner first.
    pub order: Vec<Place>,
    /// Who won it before, the latest first.
    pub winners: Vec<Past>,
    /// A card's fights, the main one first.
    pub bouts: Vec<Bout>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Session {
    pub name: String,
    pub start: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Place {
    pub name: String,
    pub team: Option<String>,
    /// Its time, how far behind it was, or why it stopped.
    pub note: Option<String>,
    pub points: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Past {
    pub year: String,
    pub name: String,
    pub team: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Bout {
    pub weight: Option<String>,
    pub sides: Vec<Fighter>,
    pub won: Option<usize>,
    /// "Knockout, round 2".
    pub how: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Fighter {
    pub name: String,
    pub record: Option<String>,
    pub photo: Option<String>,
}

/// A side of a fight nobody is in yet.
const UNKNOWN: &str = "To be announced";

/// How many years back a race is looked for.
const YEARS: i64 = 5;

fn json(copy: Copy, name: &str) -> Option<Value> {
    serde_json::from_slice(&copy(name)?).ok()
}

/// A Formula 1 race's circuit by Jolpica's name for it, out of the last few years' calendars.
fn circuit(year: i64, r: &Round, copy: Copy) -> Option<String> {
    (0..=YEARS).filter_map(|n| json(copy, &format!("f1-{}", year - n))).find_map(|v| {
        list(&v["MRData"]["RaceTable"]["Races"]).iter().find(|x| text(&x["raceName"]).is_some_and(|n| place(n) == r.title)).and_then(|x| owned(&x["Circuit"]["circuitId"]))
    })
}

/// What a round's page needs beyond its season's files.
pub fn feeds(sport: &Sport, year: i64, r: &Round, copy: Copy) -> Vec<Feed> {
    match sport.key {
        "f1" => circuit(year, r, copy).map(|c| Feed { name: format!("f1-at-{c}"), url: format!("https://api.jolpi.ca/ergast/f1/circuits/{c}/results/1/?limit=100"), fresh_minutes: 7 * 24 * 60 }).into_iter().collect(),
        _ if sport.shape == Shape::Meeting && sport.key != "motogp" => (1..=3).flat_map(|n| calendar_feeds(sport, year - n)).map(|f| Feed { fresh_minutes: 180 * 24 * 60, ..f }).collect(),
        _ => Vec::new(),
    }
}

pub fn detail(sport: &Sport, year: i64, s: &Season, r: &Round, copy: Copy, now: i64) -> Detail {
    if sport.is_card() {
        return Detail { bouts: bouts(sport, year, r, copy), ..Default::default() };
    }
    Detail { sessions: sessions(sport, year, r, copy, now), order: if r.over { order(sport, year, s, r, copy) } else { Vec::new() }, winners: winners(sport, year, r, copy, now), bouts: Vec::new() }
}

fn order(sport: &Sport, year: i64, s: &Season, r: &Round, copy: Copy) -> Vec<Place> {
    match sport.key {
        "f1" => super::more::f1_orders(year, "results", "Results", copy).unwrap_or_default().into_iter().filter(|x| x.0 == r.key).filter_map(|(_, x)| {
            let name = format!("{} {}", text(&x["Driver"]["givenName"]).unwrap_or(""), text(&x["Driver"]["familyName"])?).trim().to_string();
            Some(Place { name, team: owned(&x["Constructor"]["name"]), note: owned(&x["Time"]["time"]).or_else(|| owned(&x["status"])), points: owned(&x["points"]) })
        }).collect(),
        "motogp" => super::more::motogp_order(year, r, copy).iter().flat_map(|v| list(&v["classification"]).to_vec()).filter_map(|x| {
            let (first, gap) = (x["position"] == 1, text(&x["gap"]["first"]).unwrap_or(""));
            let note = match text(&x["status"]) { Some("INSTND") | None if first => owned(&x["time"]), Some("INSTND") | None => Some(format!("+{gap}")), _ => Some("Did not finish".into()) };
            Some(Place { name: owned(&x["rider"]["full_name"])?, team: owned(&x["team"]["name"]), note, points: x["points"].as_f64().map(|p| p.to_string()) })
        }).collect(),
        key => {
            let v = json(copy, &format!("{key}-y{year}")).unwrap_or_default();
            let Some(e) = list(&v["events"]).iter().find(|e| r.key == format!("{key}:{}", id(&e["id"]))) else { return Vec::new() };
            let mut all: Vec<(i64, String)> = list(&e["competitions"]).last().map_or(&[][..], |c| list(&c["competitors"])).iter().filter_map(|c| Some((c["order"].as_i64()?, owned(&c["athlete"]["displayName"])?))).collect();
            all.sort();
            // An order that isn't the finish has another in front.
            if s.rounds.is_empty() || all.first().map(|f| &f.1) != r.winner.as_ref() {
                return Vec::new();
            }
            all.into_iter().map(|(_, name)| Place { name, ..Default::default() }).collect()
        }
    }
}

fn winners(sport: &Sport, year: i64, r: &Round, copy: Copy, now: i64) -> Vec<Past> {
    if sport.key == "f1" {
        let v = circuit(year, r, copy).and_then(|c| json(copy, &format!("f1-at-{c}"))).unwrap_or_default();
        let mut all: Vec<Past> = list(&v["MRData"]["RaceTable"]["Races"]).iter().filter(|x| id(&x["season"]).parse().is_ok_and(|y: i64| y < year)).filter_map(|x| {
            let won = &x["Results"][0];
            Some(Past { year: id(&x["season"]), name: format!("{} {}", text(&won["Driver"]["givenName"]).unwrap_or(""), text(&won["Driver"]["familyName"])?).trim().to_string(), team: owned(&won["Constructor"]["name"]) })
        }).collect();
        all.sort_by(|a, b| b.year.cmp(&a.year));
        all.truncate(10);
        return all;
    }
    (1..=YEARS).filter(|n| calendar_feeds(sport, year - n).iter().any(|f| copy(&f.name).is_some())).filter_map(|n| {
        let s = season(sport, year - n, copy, now);
        let won = s.rounds.iter().find(|x| x.title == r.title)?.winner.clone()?;
        Some(Past { year: (year - n).to_string(), name: won, team: None })
    }).collect()
}

fn bouts(sport: &Sport, year: i64, r: &Round, copy: Copy) -> Vec<Bout> {
    let files = [year, date(r.start / DAY).0].map(|y| json(copy, &format!("{}-y{y}", sport.key)));
    let Some(e) = files.iter().flatten().flat_map(|v| list(&v["events"])).find(|e| r.key.ends_with(&format!(":{}", id(&e["id"])))) else { return Vec::new() };
    let of = |c: &Value| {
        let sides: Vec<&Value> = list(&c["competitors"]).iter().collect();
        let fighter = |x: &&Value| {
            let s: Side = side(sport, x);
            let name = s.names.first().cloned().unwrap_or_default();
            // Before a fight's made, a side is "TBA".
            let known = !name.contains("TBA") && !name.is_empty();
            Fighter { photo: s.id.as_ref().filter(|_| known).and_then(|n| super::season::face(n)), name: if known { name } else { UNKNOWN.into() }, record: owned(&x["records"][0]["summary"]) }
        };
        let status = &c["status"];
        let how = list(&c["details"]).iter().find_map(|d| text(&d["type"]["text"])?.strip_prefix("Unofficial Winner ")).map(|h| {
            let round = status["period"].as_i64().unwrap_or(0);
            match h { "Kotko" | "KO/TKO" => format!("Knockout, round {round}"), "Submission" => format!("Submission, round {round}"), h => h.to_string() }
        });
        Bout { weight: owned(&c["type"]["abbreviation"]), won: sides.iter().position(|x| x["winner"] == true), sides: sides.iter().map(fighter).collect(), how }
    };
    let mut all: Vec<Bout> = list(&e["competitions"]).iter().rev().map(of).collect();
    // Two places with nobody in either are no fight yet.
    all.retain(|b| b.sides.iter().any(|s| s.name != UNKNOWN));
    all
}

#[cfg(test)]
mod tests {
    use super::super::events::{sport_by_key, utc};
    use super::*;
    use serde_json::json;

    /// A race to come has its sessions, though its times are ESPN's and the circuit's winners Jolpica's.
    #[test]
    fn a_race_to_come_has_its_sessions_and_past_winners() {
        let race = |y: &str| json!({"MRData": {"RaceTable": {"Races": [{"season": y, "round": "4", "raceName": "Miami Grand Prix", "date": format!("{y}-05-03"), "Circuit": {"circuitId": "miami"}}]}}});
        let won = |y: &str, who: &str| json!({"season": y, "Results": [{"Driver": {"givenName": "A", "familyName": who}, "Constructor": {"name": "Red"}}]});
        let session = |n: &str, day: &str| json!({"id": n, "type": {"abbreviation": n}, "date": format!("{day}T20:00Z"), "status": {"type": {"state": "pre"}}, "competitors": []});
        let files = [
            ("f1-2026", race("2026")), ("f1-2027", json!({"MRData": {"RaceTable": {"Races": []}}})),
            ("f1-y2027", json!({"leagues": [{"name": "Formula 1"}], "events": [{"id": "9", "name": "Big Bank Miami Grand Prix", "date": "2027-05-01T20:00Z", "competitions": [session("Qual", "2027-05-01"), session("Race", "2027-05-02")]}]})),
            ("f1-at-miami", json!({"MRData": {"RaceTable": {"Races": [won("2025", "One"), won("2026", "Two")]}}})),
        ];
        let copy = |name: &str| files.iter().find(|f| f.0 == name).map(|f| serde_json::to_vec(&f.1).unwrap());
        let now = utc("2026-12-27T00:00Z").unwrap();
        let f1 = sport_by_key("f1").unwrap();
        let s = season(f1, 2027, &copy, now);
        assert_eq!(feeds(f1, 2027, &s.rounds[0], &copy)[0].name, "f1-at-miami");
        let d = detail(f1, 2027, &s, &s.rounds[0], &copy, now);
        assert_eq!((d.sessions.len(), d.sessions[1].start, d.order.len()), (2, utc("2027-05-02T20:00Z").unwrap(), 0));
        assert_eq!(d.winners.iter().map(|w| (w.year.as_str(), w.name.as_str())).collect::<Vec<_>>(), [("2026", "A Two"), ("2025", "A One")]);
    }

    /// A card's fights, the main one first, with how each ended.
    #[test]
    fn a_card_has_its_fights() {
        let fight = |a: (&str, bool), b: (&str, bool), how: &str| json!({"type": {"abbreviation": "Lightweight"}, "date": "2026-01-24T22:00Z", "status": {"period": 2, "type": {"state": "post", "completed": true}},
            "details": [{"type": {"text": how}}], "competitors": [{"id": "1", "athlete": {"displayName": a.0}, "winner": a.1}, {"id": "2", "athlete": {"displayName": b.0}, "winner": b.1}]});
        let year = json!({"events": [{"id": "77", "name": "UFC 324: A vs. B", "date": "2026-01-24T22:00Z", "competitions": [fight(("Clark", true), ("Davis", false), "Unofficial Winner Decision"), fight(("Adams", false), ("Brown", true), "Unofficial Winner Kotko")]}]});
        let copy = |name: &str| (name == "ufc-y2026").then(|| serde_json::to_vec(&year).unwrap());
        let r = Round { key: "espn:ufc:77".into(), over: true, ..Default::default() };
        let d = detail(sport_by_key("ufc").unwrap(), 2026, &Season::default(), &r, &copy, 0);
        assert_eq!(d.bouts.iter().map(|b| (b.sides[0].name.as_str(), b.won, b.how.as_deref())).collect::<Vec<_>>(), [("Adams", Some(1), Some("Knockout, round 2")), ("Clark", Some(0), Some("Decision"))]);
    }
}
