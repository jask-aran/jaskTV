//! The sports schedules, read into [`SportEvent`]s: ESPN's site feeds, Jolpica for Formula 1 and MotoGP's own.
//! ESPN's and MotoGP's are undocumented and can change without notice: anything missing is skipped, never guessed.

use super::events::{date, days, utc, variants, Shape, Side, Sport, SportEvent, DAY, HOUR, MINUTE};
use super::names::title_word;
use super::rx;
use serde::Serialize;
use serde_json::Value;

/// One schedule to download, the name its copy is kept under and how long that stays good.
#[derive(Clone)]
pub struct Feed {
    pub name: String,
    pub url: String,
    pub fresh_minutes: i64,
}

/// What to download for a sport, for the days around `now`.
pub fn feeds(sport: &Sport, now: i64) -> Vec<Feed> {
    let today = now.div_euclid(DAY);
    let year = date(today).0;
    let feed = |name: String, url: String, fresh_minutes| Feed { name, url, fresh_minutes };
    let espn = |path: &str| format!("https://site.api.espn.com/apis/site/v2/sports/{path}/scoreboard");
    match (sport.key, sport.espn) {
        ("f1", _) => (year..=year + i64::from(date(today).1 == 12))
            .map(|y| feed(format!("f1-{y}"), format!("https://api.jolpi.ca/ergast/f1/{y}/races/?limit=100"), 360))
            .collect(),
        ("motogp", _) => (year..=year + i64::from(date(today).1 == 12))
            .map(|y| {
                let url = format!("https://api.pulselive.motogp.com/motogp/v1/events?seasonYear={y}");
                feed(format!("motogp-{y}"), url, 360)
            })
            .collect(),
        // Alone it has what is on; asked by day, the week. A Test is in each of its days, so the first one counts.
        ("cricket", _) => {
            let url = "https://site.web.api.espn.com/apis/v2/scoreboard/header?sport=cricket";
            let day = |d| format!("{url}&dates={}", compact(today + d));
            std::iter::once(feed("cricket".into(), url.into(), 20))
                .chain((0..=DAYS).map(|d| feed(format!("cricket-{}", compact(today + d)), day(d), if d == 0 { 20 } else { 360 })))
                .collect()
        }
        // Undated, a racing scoreboard is the current or next meeting with all its sessions, and UFC's the next card.
        (key, Some(path)) if sport.shape == Shape::Meeting || sport.is_card() => vec![feed(key.into(), espn(path), 20)],
        // A tournament's is the current or next one, whole.
        (key, Some(paths)) if sport.shape == Shape::Tournament => {
            paths.split(',').map(|p| feed(format!("{key}-{}", p.rsplit('/').next().unwrap_or(p)), espn(p), 20)).collect()
        }
        (key, Some(paths)) if paths.contains(',') => paths
            .split(',')
            // From yesterday, as below: ESPN's days are American, and a Saturday afternoon in New Zealand is their Friday.
            .flat_map(|p| (-1..=DAYS).map(move |d| (p, d)))
            .map(|(p, d)| {
                let day = compact(today + d);
                feed(format!("{key}-{}-{day}", p.rsplit('/').next().unwrap_or(p)), format!("{}?dates={day}", espn(p)), if d <= 0 { 20 } else { 360 })
            })
            .collect(),
        // ESPN refuses date ranges: one request a day.
        (key, Some(path)) => (-1..=DAYS)
            .map(|d| {
                let day = compact(today + d);
                feed(format!("{key}-{day}"), format!("{}?dates={day}", espn(path)), if d <= 0 { 20 } else { 360 })
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Where a whole month is (`first`: the day number of its first). Leagues' days are American, so the last day before it
/// is read too: that evening's games are on the first in Europe and Australia.
pub fn month_feeds(sport: &Sport, first: i64) -> Vec<Feed> {
    let (y, m, _) = date(first);
    let month = format!("{y}{m:02}");
    let before = compact(first - 1);
    let feed = |name: String, url: String| Feed { name, url, fresh_minutes: 360 };
    match (sport.key, sport.espn) {
        ("f1" | "motogp", _) => super::season::calendar_feeds(sport, y),
        ("cricket", _) => {
            let url = "https://site.web.api.espn.com/apis/v2/scoreboard/header?sport=cricket&dates=";
            // By the day: asked for a month ESPN stops at 300 matches, and for one some way off it fails.
            let next = if m == 12 { days(y + 1, 1, 1) } else { days(y, m + 1, 1) };
            (first - 1..next).map(|d| feed(format!("cricket-{}", compact(d)), format!("{url}{}", compact(d)))).collect()
        }
        (key, Some(paths)) => paths
            .split(',')
            .flat_map(|p| {
                let name = if paths.contains(',') { format!("{key}-{}", p.rsplit('/').next().unwrap_or(p)) } else { key.to_string() };
                let url = format!("https://site.api.espn.com/apis/site/v2/sports/{p}/scoreboard?limit=1000&dates=");
                let whole = feed(format!("{name}-m{month}"), format!("{url}{month}"));
                let eve = (sport.shape == Shape::League && !sport.is_card()).then(|| feed(format!("{name}-{before}"), format!("{url}{before}")));
                std::iter::once(whole).chain(eve)
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// How many days ahead are read: the week the Sport page lays out.
pub const DAYS: i64 = 7;

/// "20261119", as ESPN takes a day.
fn compact(day: i64) -> String {
    let (y, m, d) = date(day);
    format!("{y}{m:02}{d:02}")
}

/// The events in one downloaded feed, or none if it isn't JSON.
pub fn parse(sport: &Sport, text: &[u8], now: i64) -> Option<Vec<SportEvent>> {
    let v: Value = serde_json::from_slice(text).ok()?;
    Some(match (sport.key, sport.shape) {
        // ESPN has a year's times months before Jolpica does.
        ("f1", _) if v["events"].is_array() => racing(sport, &v),
        ("f1", _) => formula1(&v, now),
        ("motogp", _) => motogp(&v),
        ("cricket", _) => cricket(sport, &v, now),
        (_, Shape::Meeting) => racing(sport, &v),
        (_, Shape::Tournament) => tournaments(sport, &v, now),
        _ => scoreboard(sport, &v),
    })
}

/// The first thing a feed lists after `from`, for a sport with nothing on this week: its season's calendar.
pub fn next(sport: &Sport, text_of: &[u8], from: i64) -> Option<(Option<String>, i64)> {
    let v: Value = serde_json::from_slice(text_of).ok()?;
    let calendar = list(&v["leagues"][0]["calendar"]).iter().filter_map(|c| match c.as_str() {
        Some(day) => Some((None, utc(day)?)),
        None => Some((owned(&c["label"]), text(&c["startDate"]).and_then(utc)?)),
    });
    let listed = parse(sport, text_of, from)?.into_iter().map(|e| {
        let title = e.session.as_ref().and_then(|s| e.title.strip_suffix(&format!(" · {s}")));
        (Some(title.unwrap_or(&e.title).to_string()), e.start)
    });
    calendar.chain(listed).filter(|(_, at)| *at > from).min_by_key(|(_, at)| *at)
}

// ---- One game -----------------------------------------------------------------------------------------------------

/// Everything known of one game beyond its score, by side.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Detail {
    pub sides: Vec<SideDetail>,
    /// Where the sides meet more than once in a season: how often, and their meetings so far, latest first.
    pub meetings: usize,
    pub met: Vec<Met>,
    /// Over: it won't change any more.
    pub over: bool,
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct SideDetail {
    /// As [`Side::id`].
    pub id: String,
    /// Its last games before this one, latest first.
    pub form: Vec<Past>,
    /// Players who are out or doubtful: name and how.
    pub out: Vec<[String; 2]>,
    /// The box score, in the sport's own parts.
    pub players: Vec<Group>,
    /// What's counted of the whole side: a label and its count.
    pub stats: Vec<[String; 2]>,
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Met {
    pub at: i64,
    /// Each side's score, by its id, the winner's first.
    pub scores: Vec<(String, String)>,
}

/// A side's last games before `before`, latest first, out of `events`: the source leaves them out of a game that has begun.
pub fn form(sport: &Sport, events: &[SportEvent], side: &str, before: i64) -> Vec<Past> {
    let mut all: Vec<(i64, Past)> = events.iter().filter(|e| e.finished && e.start < before && e.sides.len() == 2).filter_map(|e| {
        let own = e.sides.iter().position(|s| s.id.as_deref() == Some(side))?;
        let (us, them) = (&e.sides[own], &e.sides[1 - own]);
        let points = |s: &super::events::Side| s.score.as_ref()?.trim().parse::<u32>().ok();
        let (a, b) = (points(us)?, points(them)?);
        let result = match a.cmp(&b) { std::cmp::Ordering::Greater => "W", std::cmp::Ordering::Less => "L", _ => "D" };
        let opponent = them.short.clone().or_else(|| them.names.first().cloned())?;
        Some((e.start, Past { result: result.into(), score: format!("{}-{}", a.max(b), a.min(b)), away: (own == 0) == sport.away_first(), opponent, logo: them.logo.clone() }))
    }).collect();
    all.sort_by_key(|g| std::cmp::Reverse(g.0));
    all.dedup_by_key(|g| g.0);
    all.into_iter().map(|g| g.1).take(5).collect()
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Past {
    /// "W", "L" or "D".
    pub result: String,
    pub score: String,
    pub away: bool,
    pub opponent: String,
    pub logo: Option<String>,
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Group {
    pub name: String,
    /// Most telling first: a narrow page drops the last ones.
    pub columns: Vec<String>,
    pub rows: Vec<(String, Vec<String>)>,
}

/// Where one of [`feeds`]' games is told in full: a league's, by its event's id.
pub fn detail_url(sport: &Sport, event: &str) -> Option<String> {
    let path = sport.espn.filter(|p| sport.shape == Shape::League && !sport.is_card() && !p.contains(','))?;
    let id = event.strip_prefix("espn:")?.strip_prefix(sport.key)?.strip_prefix(':')?;
    let plain = !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit());
    plain.then(|| format!("https://site.api.espn.com/apis/site/v2/sports/{path}/summary?event={id}"))
}

/// The parts of a box score worth showing: the source's name, ours, its columns, and how many players.
type Part = (&'static [&'static str], &'static str, &'static [&'static str], usize);

fn parts(sport: &Sport) -> &'static [Part] {
    match sport.key {
        "nba" | "nbl" | "wnba" | "ncaab" => &[(&[""], "", &["PTS", "REB", "AST", "FG", "3PT", "MIN"], 10)],
        "nfl" | "ncaaf" => &[
            (&["passing"], "Passing", &["YDS", "TD", "INT", "C/ATT"], 1),
            (&["rushing"], "Rushing", &["YDS", "TD", "CAR"], 2),
            (&["receiving"], "Receiving", &["YDS", "TD", "REC"], 4),
        ],
        "nhl" => &[(&["forwards", "defenses"], "Skaters", &["G", "A", "S", "+/-", "TOI"], 8), (&["goalies"], "Goalies", &["SV", "GA", "SV%"], 1)],
        "mlb" => &[(&["batting"], "Batting", &["H", "R", "RBI", "HR", "AB"], 7), (&["pitching"], "Pitching", &["IP", "K", "H", "ER"], 3)],
        _ => &[],
    }
}

/// A side's counts by the source's name, and ours.
const COUNTED: &[(&str, &str)] = &[
    // Basketball
    ("fieldGoalPct", "FG%"), ("threePointFieldGoalPct", "3PT%"), ("freeThrowPct", "FT%"), ("totalRebounds", "Rebounds"), ("assists", "Assists"),
    ("steals", "Steals"), ("blocks", "Blocks"), ("totalTurnovers", "Turnovers"), ("pointsInPaint", "In the paint"), ("fastBreakPoints", "Fast break"),
    // American football
    ("totalYards", "Total yards"), ("netPassingYards", "Passing"), ("rushingYards", "Rushing"), ("firstDowns", "First downs"), ("thirdDownEff", "Third downs"), ("possessionTime", "Possession"),
    // Hockey
    ("shotsTotal", "Shots"), ("hits", "Hits"), ("blockedShots", "Blocked"), ("powerPlayPct", "Power play %"), ("faceoffPercent", "Faceoffs %"), ("penaltyMinutes", "Penalty mins"),
    // Football
    ("possessionPct", "Possession %"), ("totalShots", "Shots"), ("shotsOnTarget", "On target"), ("wonCorners", "Corners"), ("foulsCommitted", "Fouls"), ("yellowCards", "Yellows"), ("saves", "Saves"),
];

pub fn detail(sport: &Sport, text_of: &[u8]) -> Option<Detail> {
    let v: Value = serde_json::from_slice(text_of).ok()?;
    let game = &v["header"]["competitions"][0];
    let state = game["status"]["type"]["state"].as_str();
    let mut sides: Vec<SideDetail> = Vec::new();
    for c in list(&game["competitors"]) {
        let own = id(if c["team"]["id"].is_null() { &c["id"] } else { &c["team"]["id"] });
        // Each part of the answer lists the sides in an order of its own.
        let of = |all: &'_ Value| -> Value { list(all).iter().find(|x| id(&x["team"]["id"]) == own).cloned().unwrap_or(Value::Null) };
        let past = |g: &Value| {
            Some(Past {
                result: owned(&g["gameResult"])?,
                score: owned(&g["score"])?,
                away: g["atVs"] == "@",
                opponent: owned(&g["opponent"]["abbreviation"]).or_else(|| owned(&g["opponent"]["displayName"]))?,
                logo: owned(&g["opponentLogo"]),
            })
        };
        let mut form: Vec<(Option<i64>, Past)> = list(&of(&v["lastFiveGames"])["events"]).iter().filter_map(|g| Some((text(&g["gameDate"]).and_then(utc), past(g)?))).collect();
        form.sort_by_key(|g| std::cmp::Reverse(g.0));
        let hurt = of(&v["injuries"]);
        let out = list(&hurt["injuries"]).iter().filter_map(|i| Some([owned(&i["athlete"]["shortName"]).or_else(|| owned(&i["athlete"]["displayName"]))?, owned(&i["status"])?])).collect();
        let counts = of(&v["boxscore"]["teams"]);
        let begun = matches!(state, Some("in" | "post"));
        let count = |(name, label): &(&str, &str)| {
            let s = list(&counts["statistics"]).iter().find(|s| s["name"] == *name)?;
            Some([label.to_string(), owned(&s["displayValue"])?])
        };
        let mut stats: Vec<[String; 2]> = COUNTED.iter().filter(|_| begun).filter_map(count).collect();
        stats.truncate(10);
        sides.push(SideDetail {
            id: format!("{}:{own}", sport.key),
            form: form.into_iter().map(|g| g.1).take(5).collect(),
            out,
            players: if begun { box_score(sport, &of(&v["boxscore"]["players"]), &v["keyEvents"], &own) } else { Vec::new() },
            stats,
        });
    }
    let series = list(&v["seasonseries"]).iter().find(|s| s["type"] == "season").map_or(&[][..], |s| list(&s["events"]));
    let mut met: Vec<Met> = series.iter().filter(|e| e["status"] == "post" && e["id"] != v["header"]["id"]).filter_map(|e| {
        let side = |c: &Value| Some((format!("{}:{}", sport.key, id(&c["team"]["id"])), owned(&c["score"])?));
        let mut scores: Vec<(String, String)> = list(&e["competitors"]).iter().filter_map(side).collect();
        scores.sort_by_key(|s| std::cmp::Reverse(s.1.parse::<u32>().unwrap_or(0)));
        Some(Met { at: text(&e["date"]).and_then(utc)?, scores }).filter(|m| m.scores.len() == 2)
    }).collect();
    met.sort_by_key(|m| std::cmp::Reverse(m.at));
    (!sides.is_empty()).then_some(Detail { sides, meetings: series.len(), met, over: state == Some("post") })
}

fn box_score(sport: &Sport, side: &Value, events: &Value, own: &str) -> Vec<Group> {
    let mut out = Vec::new();
    for (names, title, columns, most) in parts(sport) {
        let mut rows: Vec<(String, Vec<String>)> = Vec::new();
        for g in list(&side["statistics"]) {
            let name = text(&g["name"]).or_else(|| text(&g["type"])).unwrap_or("");
            if !names.contains(&name) {
                continue;
            }
            let labels: Vec<&str> = list(&g["labels"]).iter().filter_map(Value::as_str).collect();
            let at: Vec<Option<usize>> = columns.iter().map(|c| labels.iter().position(|l| l == c)).collect();
            for p in list(&g["athletes"]) {
                let who = &p["athlete"];
                let (Some(name), stats) = (owned(&who["shortName"]).or_else(|| owned(&who["displayName"])), list(&p["stats"])) else { continue };
                // One who didn't play has none.
                if !stats.is_empty() {
                    rows.push((name, at.iter().map(|i| i.and_then(|i| owned(&stats[i.min(stats.len() - 1)])).unwrap_or_default()).collect()));
                }
            }
        }
        // By the first column, then the next: the scorers, the longest gainers.
        let n = |r: &(String, Vec<String>), i: usize| r.1.get(i).and_then(|x| x.parse::<f64>().ok()).unwrap_or(0.0);
        if *title != "Pitching" {
            rows.sort_by(|a, b| n(b, 0).total_cmp(&n(a, 0)).then(n(b, 1).total_cmp(&n(a, 1))).then(n(b, 2).total_cmp(&n(a, 2))));
        }
        rows.truncate(*most);
        if !rows.is_empty() {
            out.push(Group { name: title.to_string(), columns: columns.iter().map(|c| c.to_string()).collect(), rows });
        }
    }
    let goals = list(events).iter().filter(|e| e["scoringPlay"] == true && e["shootout"] != true && id(&e["team"]["id"]) == own);
    let goals: Vec<_> = goals.filter_map(|e| Some((owned(&e["participants"][0]["athlete"]["displayName"])?, vec![owned(&e["clock"]["displayValue"])?]))).collect();
    if !goals.is_empty() {
        out.push(Group { name: "Goals".into(), columns: vec![String::new()], rows: goals });
    }
    out
}

// ---- Teams and tables --------------------------------------------------------------------------------------------

pub fn teams_feed(sport: &Sport) -> Option<Feed> {
    let path = sport.espn.filter(|_| sport.has_teams())?;
    let url = format!("https://site.api.espn.com/apis/site/v2/sports/{path}/teams?limit=100");
    Some(Feed { name: format!("teams-{}", sport.key), url, fresh_minutes: 7 * 24 * 60 })
}

pub fn table_feed(sport: &Sport) -> Option<Feed> {
    let path = sport.espn.filter(|p| sport.shape == Shape::League && !p.contains(','))?;
    let url = format!("https://site.api.espn.com/apis/v2/sports/{path}/standings");
    Some(Feed { name: format!("table-{}", sport.key), url, fresh_minutes: 20 })
}

/// A league's teams, by name.
pub fn teams(sport: &Sport, text: &[u8]) -> Option<Vec<Side>> {
    let v: Value = serde_json::from_slice(text).ok()?;
    let mut out: Vec<Side> = list(&v["sports"][0]["leagues"][0]["teams"]).iter().map(|t| side(sport, t)).collect();
    out.sort_by(|a, b| a.names.cmp(&b.names));
    Some(out)
}

/// One table of a league (a conference, or the whole league) and its rows, best first.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Table {
    pub name: String,
    pub columns: Vec<&'static str>,
    pub rows: Vec<(Side, Vec<String>)>,
    /// More of each row, or nothing.
    pub about: Vec<About>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct About {
    /// A driver's team, or what a place in the table is worth ("Champions League").
    pub note: Option<String>,
    /// `rrggbb`: the team's, or that place's.
    pub colour: Option<String>,
    pub photo: Option<String>,
}

pub fn tables(sport: &Sport, text_of: &[u8]) -> Option<Vec<Table>> {
    read_tables(sport, text_of, false)
}

/// `full`: every column there's a use for, where there's a page's width to show them.
pub(super) fn read_tables(sport: &Sport, text_of: &[u8], full: bool) -> Option<Vec<Table>> {
    const COLUMNS: &[(&str, &str)] = &[
        ("gamesPlayed", "P"), ("wins", "W"), ("ties", "D"), ("losses", "L"), ("otLosses", "OTL"), ("winPercent", "PCT"),
        ("gamesBehind", "GB"), ("Home", "HOME"), ("Road", "AWAY"), ("Last Ten Games", "L10"), ("streak", "STRK"),
        ("pointsFor", "FOR"), ("pointsAgainst", "AGST"), ("pointDifferential", "+/-"), ("points", "PTS"), ("championshipPts", "PTS"),
    ];
    let shown: &[&str] = match sport.key {
        _ if sport.shape == Shape::Meeting => &["championshipPts"],
        "nba" | "mlb" if full => &["wins", "losses", "winPercent", "gamesBehind", "Home", "Road", "Last Ten Games", "streak"],
        "nfl" if full => &["wins", "losses", "ties", "winPercent", "Home", "Road", "streak", "pointsFor", "pointsAgainst", "pointDifferential"],
        "nhl" if full => &["gamesPlayed", "wins", "losses", "otLosses", "Home", "Road", "Last Ten Games", "streak", "points"],
        "nba" | "mlb" => &["wins", "losses", "winPercent", "gamesBehind"],
        "nfl" => &["wins", "losses", "ties", "winPercent"],
        "nhl" => &["gamesPlayed", "wins", "losses", "otLosses", "points"],
        _ if full => &["gamesPlayed", "wins", "ties", "losses", "pointsFor", "pointsAgainst", "pointDifferential", "points"],
        _ => &["gamesPlayed", "wins", "ties", "losses", "pointDifferential", "points"],
    };
    fn groups<'a>(v: &'a Value, name: &str, out: &mut Vec<(String, &'a [Value])>) {
        let entries = list(&v["standings"]["entries"]);
        if !entries.is_empty() {
            out.push((name.to_string(), entries));
        }
        for c in list(&v["children"]) {
            groups(c, text(&c["name"]).unwrap_or(""), out);
        }
    }
    let stat = |e: &Value, name: &str| {
        let s = list(&e["stats"]).iter().find(|s| s["name"] == name)?;
        Some((owned(&s["displayValue"])?, s["value"].as_f64().unwrap_or(0.0)))
    };
    let place = |e: &Value| stat(e, "playoffSeed").or_else(|| stat(e, "rank")).map(|s| s.1).filter(|n| *n > 0.0);
    let v: Value = serde_json::from_slice(text_of).ok()?;
    let mut found = Vec::new();
    groups(&v, sport.label, &mut found);
    let table = |(name, entries): (String, &[Value])| {
        let columns: Vec<_> = COLUMNS
            .iter()
            .filter(|c| shown.contains(&c.0) && entries.iter().any(|e| stat(e, c.0).is_some()))
            .collect();
        let mut rows: Vec<&Value> = entries.iter().collect();
        if rows.iter().all(|e| place(e).is_some()) {
            rows.sort_by(|a, b| place(a).unwrap_or(0.0).total_cmp(&place(b).unwrap_or(0.0)));
        }
        let row = |e: &&Value| {
            let values = columns.iter().map(|c| stat(e, c.0).map(|s| s.0).unwrap_or_default()).collect();
            (side(sport, e), values)
        };
        let about = |e: &&Value| About { note: owned(&e["note"]["description"]), colour: text(&e["note"]["color"]).map(|c| c.trim_start_matches('#').to_string()), photo: None };
        let about = if full && rows.iter().any(|e| e["note"].is_object()) { rows.iter().map(about).collect() } else { Vec::new() };
        Table { name, columns: columns.iter().map(|c| c.1).collect(), rows: rows.iter().map(row).collect(), about }
    };
    Some(found.into_iter().map(table).collect())
}

pub(super) fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
pub(super) fn text(v: &Value) -> Option<&str> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty() && *s != "null")
}
pub(super) fn owned(v: &Value) -> Option<String> {
    text(v).map(str::to_string)
}
pub(super) fn id(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_string)
}
fn colour(v: &Value) -> Option<String> {
    let hex = text(v)?.trim_start_matches('#');
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hex.to_lowercase())
}
/// A competitor (or a team in a list or a table), with its score.
pub(super) fn side(sport: &Sport, v: &Value) -> Side {
    let team = [&v["team"], &v["athlete"]].into_iter().find(|t| t.is_object()).unwrap_or(v);
    let number = [&team["id"], &v["id"]].into_iter().find(|i| i.is_string() || i.is_number());
    let score = &v["score"];
    let period = |l: &Value| owned(&l["displayValue"]).or_else(|| l["value"].as_f64().map(|n| format!("{n:.0}")));
    Side {
        names: variants(["displayName", "shortDisplayName", "name"].iter().filter_map(|k| text(&team[*k]))),
        logo: owned(&team["logo"]).or_else(|| owned(&team["logos"][0]["href"]))
            // A fighter goes by their country's flag.
            .or_else(|| owned(&team["flag"]["href"])),
        colour: colour(&team["color"]),
        short: owned(&team["shortDisplayName"]),
        place: owned(&team["location"]),
        id: number.map(|i| format!("{}:{}", sport.key, id(i))),
        score: owned(score).or_else(|| owned(&score["displayValue"])),
        periods: list(&v["linescores"]).iter().map(|l| period(l).unwrap_or_default()).collect(),
    }
}

/// Little between the sides late on, by each sport's own measure.
fn close_game(sport: &str, status: &Value, sides: &[Side]) -> bool {
    let score = |i: usize| sides.get(i)?.score.as_ref()?.parse::<i64>().ok();
    let (Some(a), Some(b)) = (score(0), score(1)) else { return false };
    let gap = (a - b).abs();
    let period = status["period"].as_i64().unwrap_or(0);
    let clock = status["clock"].as_f64().unwrap_or(0.0) / 60.0;
    match sport {
        "nba" => period >= 4 && gap <= 5 && clock <= 5.0,
        "ncaab" => period >= 2 && gap <= 5 && clock <= 5.0,
        "nfl" | "ncaaf" => period >= 4 && gap <= 8 && clock <= 10.0,
        "nhl" => period >= 3 && gap <= 1 && clock <= 10.0,
        "mlb" => period >= 8 && gap <= 1,
        "afl" => period >= 4 && gap <= 9,
        // Football's clocks run up.
        "epl" | "ucl" | "aleague" => clock >= 75.0 && gap <= 1,
        "nrl" => period >= 2 && clock >= 60.0 && gap <= 6,
        _ => false,
    }
}

/// The best performers of a game being played or over. Before it starts ESPN gives season averages there.
fn leaders(a: &Value, b: &Value) -> Vec<[String; 3]> {
    let best = |v: &Value, name: &Value| {
        let l = &list(&v["leaders"]).iter().find(|l| l["name"] == *name)?["leaders"][0];
        let who = text(&l["athlete"]["shortName"]).or_else(|| text(&l["athlete"]["displayName"]))?;
        Some(format!("{who}, {}", text(&l["displayValue"])?))
    };
    list(&a["leaders"])
        .iter()
        .filter(|l| l["name"] != "rating")
        .filter_map(|l| Some([owned(&l["displayName"])?, best(a, &l["name"])?, best(b, &l["name"])?]))
        .take(4)
        .collect()
}

/// The networks ESPN lists for a competition.
fn networks(c: &Value) -> Vec<String> {
    let geo = list(&c["geoBroadcasts"]).iter().filter_map(|b| owned(&b["media"]["shortName"]));
    let named = list(&c["broadcasts"]).iter().flat_map(|b| list(&b["names"])).filter_map(owned);
    let mut out: Vec<String> = Vec::new();
    for n in geo.chain(named) {
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

/// Words a provider uses for a racing session; any one names it in a slot.
fn session_words(session: &str) -> Vec<String> {
    let s = session.to_lowercase();
    if s.starts_with("fp") || s.contains("practice") {
        let digit = s.chars().last().filter(char::is_ascii_digit).map(String::from).unwrap_or_default();
        vec!["practice".into(), format!("fp{digit}")]
    } else if s.starts_with("sprint q") || s.contains("shootout") {
        vec!["sprint qualifying".into(), "sprint quali".into(), "sprint shootout".into()]
    } else if s.contains("qual") || s.starts_with('q') {
        vec!["qualifying".into(), "quali".into()]
    } else if s.contains("sprint") || s == "spr" {
        vec!["sprint".into()]
    } else {
        // "Las Vegas Grand Prix: Practice" isn't the race: [`super::find`] checks the session as well.
        vec!["race".into(), "grand prix".into()]
    }
}

fn formula1(v: &Value, now: i64) -> Vec<SportEvent> {
    const SESSIONS: &[(&str, &str, i64)] = &[
        ("FirstPractice", "Practice 1", 70),
        ("SecondPractice", "Practice 2", 70),
        ("ThirdPractice", "Practice 3", 70),
        ("SprintQualifying", "Sprint qualifying", 60),
        ("SprintShootout", "Sprint qualifying", 60),
        ("Sprint", "Sprint", 60),
        ("Qualifying", "Qualifying", 80),
        ("", "Race", 150),
    ];
    let mut out = Vec::new();
    for race in list(&v["MRData"]["RaceTable"]["Races"]) {
        let Some(name) = text(&race["raceName"]) else { continue };
        let place = name.replace("Grand Prix", "").trim().to_string();
        for (field, session, minutes) in SESSIONS {
            let at = if field.is_empty() { race } else { &race[*field] };
            // A date without a time must never quietly become midnight.
            let (Some(day), Some(time)) = (text(&at["date"]), text(&at["time"])) else { continue };
            let Some(start) = utc(&format!("{day}T{time}")) else { continue };
            // The schedule gives no end: a session's usual length and a little for delays.
            let end = start + minutes * MINUTE;
            out.push(SportEvent {
                id: format!("f1:{}:{}:{session}", id(&race["season"]), id(&race["round"])),
                sport: "f1".into(),
                league: "Formula 1".into(),
                title: format!("{name} · {session}"),
                start,
                end: Some(end),
                live: start <= now && now < end,
                finished: now >= end,
                word_groups: vec![vec![place.clone(), name.into()], session_words(session)],
                league_logo: Some("https://a.espncdn.com/i/teamlogos/leagues/500/f1.png".into()),
                meeting: Some(format!("f1:{}:{}", id(&race["season"]), id(&race["round"]))),
                session: Some(session.to_string()),
                days: 1,
                venue: owned(&race["Circuit"]["circuitName"]),
                ..Default::default()
            });
        }
    }
    out
}

fn motogp(v: &Value) -> Vec<SportEvent> {
    let mut out = Vec::new();
    for gp in list(v).iter().filter(|g| g["kind"] == "GP") {
        let place = text(&gp["additional_name"]).map(title_word);
        let title = match &place {
            Some(p) => format!("{p} Grand Prix"),
            None => owned(&gp["name"]).unwrap_or_default(),
        };
        let places: Vec<String> = place.clone().into_iter().chain(owned(&gp["circuit"]["country"])).collect();
        for b in list(&gp["broadcasts"]) {
            let short = b["shortname"].as_str().unwrap_or("");
            if b["type"] != "SESSION" || b["category"]["acronym"] != "MGP" || short == "WUP" {
                continue;
            }
            let Some(start) = text(&b["date_start"]).and_then(utc) else { continue };
            let session = match short {
                "FP1" => "Practice 1",
                "FP2" => "Practice 2",
                "PR" => "Practice",
                "Q1" => "Qualifying 1",
                "Q2" => "Qualifying 2",
                "SPR" => "Sprint",
                "RAC" => "Race",
                _ => text(&b["name"]).unwrap_or("Session"),
            };
            out.push(SportEvent {
                id: format!("motogp:{}", id(&b["id"])),
                sport: "motogp".into(),
                league: "MotoGP".into(),
                title: format!("{title} · {session}"),
                start,
                end: text(&b["date_end"]).and_then(utc),
                live: b["live"] == true || b["status"] == "STARTED",
                finished: b["status"] == "FINISHED",
                word_groups: vec![vec!["MotoGP".into(), "Moto GP".into()], places.clone(), session_words(session)],
                meeting: Some(format!("motogp:{}", id(&gp["id"]))),
                session: Some(session.into()),
                days: 1,
                venue: owned(&gp["circuit"]["name"]),
                photos: list(&gp["assets"]).iter().filter(|a| a["type"] == "BACKGROUND").filter_map(|a| owned(&a["path"])).collect(),
                ..Default::default()
            });
        }
    }
    out
}

/// ESPN's racing: each competition of the meeting is a session.
pub(super) fn racing(sport: &Sport, v: &Value) -> Vec<SportEvent> {
    let league = &v["leagues"][0];
    let league_name = text(&league["name"]).unwrap_or(sport.label);
    let mut out = Vec::new();
    for event in list(&v["events"]) {
        let name = text(&event["name"]).unwrap_or(sport.label);
        // "NASCAR Cup Series at Miami" → "Miami"; "Grand Prix of Monterey" → "Monterey".
        let place = [" at ", " of "].iter().find_map(|w| name.rsplit_once(w)).map_or(name, |(_, p)| p.trim());
        let sessions = list(&event["competitions"]);
        for c in sessions {
            let Some(start) = text(&c["date"]).and_then(utc) else { continue };
            let session = match (sport.key, text(&c["type"]["abbreviation"]).unwrap_or("Race")) {
                ("f1", "FP1") => "Practice 1",
                ("f1", "FP2") => "Practice 2",
                ("f1", "FP3") => "Practice 3",
                ("f1", "SS") => "Sprint qualifying",
                ("f1", "SR") => "Sprint",
                ("f1", "Qual") => "Qualifying",
                (_, s) => s,
            };
            let mut word_groups = vec![
                vec![sport.label.to_string(), league_name.to_string()],
                vec![place.to_string(), name.to_string()],
            ];
            let mut title = name.to_string();
            if sessions.len() > 1 {
                word_groups.push(session_words(session));
                title = format!("{name} · {session}");
            }
            let state = c["status"]["type"]["state"].as_str();
            out.push(SportEvent {
                id: format!("espn:{}:{}:{}", sport.key, id(&event["id"]), id(&c["id"])),
                sport: sport.key.into(),
                league: league_name.into(),
                title,
                start,
                live: state == Some("in"),
                finished: state == Some("post"),
                broadcasters: networks(c),
                word_groups,
                league_logo: owned(&league["logos"][0]["href"]),
                meeting: Some(format!("{}:{}", sport.key, id(&event["id"]))),
                session: Some(session.into()),
                days: 1,
                venue: owned(&event["circuit"]["fullName"]).or_else(|| owned(&c["venue"]["fullName"])),
                ..Default::default()
            });
        }
    }
    out
}

/// Where ESPN has a picture of an arena, if it has: for these leagues it mostly does.
fn arenas(sport: &Sport, venue: &Value) -> Vec<String> {
    let league = match sport.key {
        k @ ("nba" | "wnba" | "nfl" | "nhl" | "mlb" | "afl") => k,
        "ncaaf" => "college-football",
        _ => return Vec::new(),
    };
    let id = id(venue);
    if id.is_empty() {
        return Vec::new();
    }
    ["day", "day/interior"].iter().map(|w| format!("https://a.espncdn.com/i/venues/{league}/{w}/{id}.jpg")).collect()
}

/// ESPN's tennis and golf: a competition over days, with no times for any of them.
fn tournaments(sport: &Sport, v: &Value, now: i64) -> Vec<SportEvent> {
    let league = &v["leagues"][0];
    let mut out = Vec::new();
    for event in list(&v["events"]) {
        let (Some(name), Some(first)) = (text(&event["name"]), text(&event["date"]).and_then(utc)) else { continue };
        let last = text(&event["endDate"]).and_then(utc).unwrap_or(first).max(first);
        // Tennis's end is the last minute of its last day, golf's the last day's start.
        let days = (last - first) / DAY + 1;
        let state = event["status"]["type"]["state"].as_str();
        let inside = list(&event["groupings"]).iter().flat_map(|g| list(&g["competitions"])).chain(list(&event["competitions"]));
        let playing = inside.into_iter().any(|c| c["status"]["type"]["name"] == "STATUS_IN_PROGRESS");
        let today = ((now - first).max(0) / DAY).min(days - 1);
        let key = format!("{}:{}", sport.key, id(&event["id"]));
        out.push(SportEvent {
            id: format!("espn:{key}"),
            sport: sport.key.into(),
            league: text(&league["name"]).unwrap_or(sport.label).into(),
            title: name.split(" presented by ").next().unwrap_or(name).into(),
            start: first + today * DAY,
            end: Some(first + (today + 1) * DAY),
            live: state == Some("in") && playing,
            finished: state == Some("post"),
            word_groups: vec![vec![name.into(), name.split(" presented by ").next().unwrap_or(name).into()]],
            meeting: Some(key),
            session: (days > 1 && state == Some("in")).then(|| format!("Day {}", today + 1)),
            first_day: Some(first),
            days: days as u32,
            all_day: true,
            venue: owned(&event["venue"]["displayName"]),
            ..Default::default()
        });
    }
    out
}

fn scoreboard(sport: &Sport, v: &Value) -> Vec<SportEvent> {
    let league = &v["leagues"][0];
    let event_of = |event: &Value| {
        let bouts = list(&event["competitions"]);
        // A fight card's last bout is its main event; the card is on from its first.
        let card = sport.is_card();
        let c = if card { bouts.last()? } else { bouts.first()? };
        let start = text(&event["date"]).and_then(utc)?;
        // In the order the game is written.
        let mut competitors: Vec<&Value> = list(&c["competitors"]).iter().collect();
        let last = if sport.away_first() { "home" } else { "away" };
        competitors.sort_by_key(|s| s["homeAway"] == last);
        let mut sides: Vec<Side> = competitors.iter().map(|s| side(sport, s)).collect();
        let status = if c["status"].is_object() { &c["status"] } else { &event["status"] };
        let mut state = status["type"]["state"].as_str();
        if card && bouts.iter().any(|b| b["status"]["type"]["state"] == "in") {
            state = Some("in");
        }
        let begun = matches!(state, Some("in" | "post"));
        for s in &mut sides {
            if card {
                s.score = None;
                s.short = s.names.first().and_then(|n| n.rsplit(' ').next()).map(str::to_string);
            }
            if !begun {
                s.score = None;
                s.periods.clear();
            }
        }
        // "2:41 - 4th" reads "4th, 2:41".
        let stage = text(&status["type"]["shortDetail"]).filter(|_| begun).map(|d| match d.split_once(" - ") {
            Some((clock, period)) => format!("{period}, {clock}"),
            None => d.to_string(),
        });
        // A playoff series ("East 1st Round: Celtics v Heat"), else a note ("NBA Cup · West Group B").
        let series = text(&c["series"]["title"]).map(|title| {
            let mut teams: Vec<&str> =
                sides.iter().filter_map(|s| s.short.as_deref().or(s.names.first().map(String::as_str))).collect();
            teams.sort_unstable();
            format!("{title}: {}", teams.join(" v "))
        });
        Some(SportEvent {
            id: format!("espn:{}:{}", sport.key, id(&event["id"])),
            sport: sport.key.into(),
            league: text(&league["name"]).unwrap_or(sport.label).into(),
            title: owned(&event["name"])?,
            start,
            live: state == Some("in"),
            finished: state == Some("post"),
            broadcasters: networks(c),
            league_logo: owned(&league["logos"][0]["href"]),
            group: series.or_else(|| list(&c["notes"]).iter().find_map(|n| owned(&n["headline"]))),
            // "UFC 336: Van vs. Kape": the card's own name.
            session: text(&event["name"]).filter(|_| card).and_then(|n| n.split(':').next()).map(str::to_string),
            stage,
            close: state == Some("in") && close_game(sport.key, status, &sides),
            leaders: match competitors[..] {
                [a, b, ..] if begun => leaders(a, b),
                _ => Vec::new(),
            },
            sides,
            days: 1,
            venue: owned(&c["venue"]["fullName"]),
            photos: arenas(sport, &c["venue"]["id"]),
            ..Default::default()
        })
    };
    list(&v["events"]).iter().filter_map(event_of).collect()
}

rx!(overs, r"^\s*([\d.]+)(?:/\d+)? ov");

/// "14/0 (4.2/90 ov)": the score, and how many overs of it so far.
fn innings(text: &str) -> (Option<String>, Option<String>) {
    let (score, rest) = text.split_once('(').unwrap_or((text, ""));
    let so_far = overs().captures(rest).map(|c| format!("{} overs", &c[1]));
    (Some(score.trim().to_string()).filter(|s| !s.is_empty()), so_far)
}

/// Between two Test nations, or in one of the leagues people follow.
fn big_cricket(league: &str, sides: &[Side]) -> bool {
    const NATIONS: &[&str] = &[
        "Afghanistan", "Australia", "Bangladesh", "England", "India", "Ireland", "New Zealand", "Pakistan",
        "South Africa", "Sri Lanka", "West Indies", "Zimbabwe",
    ];
    const LEAGUES: &[&str] = &[
        "big bash", "indian premier league", "women's premier league", "the hundred", "sa20", "sheffield shield",
        "world cup", "champions trophy",
    ];
    let nation = |s: &Side| s.names.iter().any(|n| NATIONS.contains(&n.as_str()));
    let league = league.to_lowercase();
    (sides.len() == 2 && sides.iter().all(nation)) || LEAGUES.iter().any(|l| league.contains(l))
}

/// ESPN's cricket. A match over several days stays "in" overnight with the summary "Stumps": then it isn't on,
/// and its next day's play is what's coming. The event is the current day's play.
fn cricket(sport: &Sport, v: &Value, now: i64) -> Vec<SportEvent> {
    let mut out = Vec::new();
    for league in list(&v["sports"][0]["leagues"]) {
        for event in list(&league["events"]) {
            let (Some(first), Some(title)) = (text(&event["date"]).and_then(utc), text(&event["name"])) else { continue };
            let mut so_far = None;
            let mut sides: Vec<Side> = Vec::new();
            for competitor in list(&event["competitors"]) {
                let mut s = side(sport, competitor);
                if let Some((score, overs)) = s.score.take().map(|t| innings(&t)) {
                    s.score = score;
                    so_far = overs.or(so_far);
                }
                sides.push(s);
            }
            let league_name = text(&league["name"]).unwrap_or("Cricket");
            let status = event["status"].as_str().unwrap_or("");
            let started = status != "pre";
            // The end is the last day plus one: a one-day game's is under 2½ days after its start, a Test's over 3.
            let end = text(&event["endDate"]).and_then(utc);
            let days = end.filter(|e| e - first > 3 * DAY).map_or(1, |e| (e - first) / DAY);
            let stumps = status == "in"
                && event["summary"].as_str().is_some_and(|s| s.trim_start().to_lowercase().starts_with("stumps"));
            let today = (now - first).max(0) / DAY;
            let over = stumps && today + 1 >= days;
            let day = if days > 1 && started { (today + i64::from(stumps && !over)).min(days - 1) } else { 0 };
            // "2nd Test, Sri Lanka tour of Pakistan at Rawalpindi, Nov 17-21" → "2nd Test".
            let what = text(&event["description"]).and_then(|d| d.split(',').next()).map(str::trim).filter(|w| !w.is_empty());
            let part: Vec<String> = what
                .map(str::to_string)
                .into_iter()
                .chain((days > 1 && started).then(|| format!("Day {}", day + 1)))
                .collect();
            let start = first + day * DAY;
            // At stumps the event is its next day's play, but the score is the day's just over.
            let today = (days > 1 && started).then(|| format!("Day {}", today.min(days - 1) + 1));
            let stage = match status {
                "in" if stumps => Some(format!("{}, stumps", today.unwrap_or_else(|| "Play over".into()))),
                "in" => {
                    // Why the score stands still. `fullStatus.summary` is only who won the toss.
                    let summary = text(&event["summary"]).unwrap_or("").trim().to_lowercase();
                    let held = match summary.as_str() {
                        s if s.contains("delay") => Some(if s.contains("rain") { "rain delay" } else { "play delayed" }.to_string()),
                        "tea" | "lunch" | "dinner" | "drinks" | "innings break" => Some(summary.clone()),
                        _ => None,
                    };
                    [today, held.or(so_far)].into_iter().flatten().reduce(|a, b| format!("{a}, {b}"))
                }
                "post" => owned(&event["fullStatus"]["summary"]).or_else(|| owned(&event["summary"])),
                _ => None,
            };
            out.push(SportEvent {
                id: format!("espn:cricket:{}", id(&event["id"])),
                sport: "cricket".into(),
                league: league_name.into(),
                stage,
                minor: !big_cricket(league_name, &sides),
                title: title.into(),
                sides,
                start,
                // A day's play and its breaks. The feed's own end is only good to a day or two.
                end: Some(start + 9 * HOUR),
                live: status == "in" && !stumps,
                finished: status == "post" || over,
                meeting: (days > 1).then(|| format!("cricket:{}", id(&event["id"]))),
                session: (!part.is_empty()).then(|| part.join(" · ")),
                first_day: (days > 1).then_some(first),
                days: days as u32,
                venue: owned(&event["location"]),
                ..Default::default()
            });
        }
    }
    out
}


#[cfg(test)]
mod tests {
    use super::super::events::sport_by_key;
    use super::*;
    use serde_json::json;

    fn read(key: &str, v: Value, now: &str) -> Vec<SportEvent> {
        parse(sport_by_key(key).unwrap(), v.to_string().as_bytes(), utc(now).unwrap()).unwrap()
    }

    #[test]
    fn a_grand_prix_is_one_meeting_of_sessions() {
        let race = json!({"season": "2026", "round": "22", "raceName": "Las Vegas Grand Prix",
            "date": "2026-11-22", "time": "04:00:00Z", "Qualifying": {"date": "2026-11-21", "time": "04:00:00Z"},
            "FirstPractice": {"date": "2026-11-20"}});
        let all = read("f1", json!({"MRData": {"RaceTable": {"Races": [race]}}}), "2026-11-21T04:30Z");
        let shown: Vec<_> = all.iter().map(|e| (e.session.as_deref().unwrap(), e.live)).collect();
        assert_eq!(shown, [("Qualifying", true), ("Race", false)], "no time, no session");
        assert_eq!(all[0].meeting, all[1].meeting);
        assert_eq!(all[0].word_groups[0][0], "Las Vegas");
    }

    #[test]
    fn a_test_at_stumps_is_its_next_day() {
        let test = |status: &str, summary: &str, now: &str| {
            let event = json!({"id": 7, "date": "2026-11-14T08:00Z", "endDate": "2026-11-19T23:59Z", "name": "A v B",
                "description": "1st Test, B tour of A", "status": status, "summary": summary,
                "fullStatus": {"summary": "Beta won toss & fielded"},
                "competitors": [{"displayName": "Alpha"}, {"displayName": "Beta"}]});
            read("cricket", json!({"sports": [{"leagues": [{"name": "Tour", "events": [event]}]}]}), now).remove(0)
        };
        let playing = test("in", "Day 3", "2026-11-16T10:00Z");
        assert!(playing.live);
        assert_eq!((playing.session.as_deref(), playing.days), (Some("1st Test · Day 3"), 5));
        let night = test("in", "Stumps, day 3", "2026-11-16T18:00Z");
        assert!(!night.live && !night.finished);
        assert_eq!(night.session.as_deref(), Some("1st Test · Day 4"));
        assert_eq!(night.stage.as_deref(), Some("Day 3, stumps"));
        assert_eq!(night.start, utc("2026-11-17T08:00Z").unwrap());
        assert!(test("in", "Stumps", "2026-11-18T18:00Z").finished);
        let rain = test("in", "Match delayed by rain", "2026-11-16T12:00Z");
        assert!(rain.live && rain.stage.as_deref().is_some_and(|s| s.ends_with("rain delay")), "{:?}", rain.stage);
        assert_eq!(test("in", "Tea", "2026-11-16T12:00Z").stage.as_deref(), Some("Day 3, tea"));
    }

    #[test]
    fn a_game_told_in_full_goes_by_side() {
        let nba = sport_by_key("nba").unwrap();
        assert!(detail_url(nba, "espn:nba:42").unwrap().ends_with("basketball/nba/summary?event=42"));
        assert_eq!((detail_url(nba, "espn:nba:4&x"), detail_url(nba, "espn:nbl:42"), detail_url(sport_by_key("f1").unwrap(), "espn:f1:1")), (None, None, None));
        let man = |name: &str, stats: &[&str]| json!({"athlete": {"shortName": name}, "stats": stats});
        let v = |state: &str| json!({
            "header": {"competitions": [{"status": {"type": {"state": state}}, "competitors": [{"team": {"id": "2"}}, {"team": {"id": "1"}}]}]},
            "boxscore": {
                "teams": [{"team": {"id": "1"}, "statistics": [{"name": "fieldGoalPct", "displayValue": "34"}, {"name": "odd", "displayValue": "9"}]}],
                "players": [{"team": {"id": "1"}, "statistics": [{"labels": ["MIN", "PTS", "REB"], "athletes": [man("A. Low", &["30", "7", "1"]), man("B. High", &["31", "41", "13"]), man("C. Sat", &[])]}]}]
            },
            "lastFiveGames": [{"team": {"id": "2"}, "events": [
                {"gameResult": "L", "score": "9-8", "atVs": "@", "gameDate": "2026-12-17T00:00Z", "opponent": {"abbreviation": "OLD"}},
                {"gameResult": "W", "score": "7-6", "atVs": "vs", "gameDate": "2026-12-19T00:00Z", "opponent": {"abbreviation": "NEW"}}]}],
            "seasonseries": [{"type": "season", "events": [
                {"id": "9", "status": "post", "date": "2026-11-26T00:00Z", "competitors": [{"team": {"id": "2"}, "score": "97"}, {"team": {"id": "1"}, "score": "115"}]},
                {"id": "42", "status": "in", "date": "2026-12-20T00:00Z", "competitors": []}, {"id": "43", "status": "pre", "date": "2027-01-20T00:00Z"}]}],
            "injuries": [{"team": {"id": "2"}, "injuries": [{"athlete": {"shortName": "D. Out"}, "status": "Out"}]}]});
        let read = |state| detail(nba, v(state).to_string().as_bytes()).unwrap();
        let d = read("post");
        assert!(d.over && d.sides[0].id == "nba:2" && d.sides[0].players.is_empty());
        assert_eq!(d.sides[0].form.iter().map(|g| g.opponent.as_str()).collect::<Vec<_>>(), ["NEW", "OLD"]);
        assert_eq!(d.sides[0].out, [["D. Out".to_string(), "Out".to_string()]]);
        let g = &d.sides[1].players[0];
        assert_eq!(g.rows.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["B. High", "A. Low"], "by points; one who sat out isn't there");
        assert_eq!((g.columns[0].as_str(), g.rows[0].1[0].as_str(), g.rows[0].1[2].as_str()), ("PTS", "41", ""));
        assert_eq!(d.sides[1].stats, [["FG%".to_string(), "34".to_string()]]);
        assert_eq!(d.met, [Met { at: utc("2026-11-26T00:00Z").unwrap(), scores: vec![("nba:1".into(), "115".into()), ("nba:2".into(), "97".into())] }]);
        assert_eq!(d.meetings, 3, "with this one and one to come");
        // Before it starts those are the season's, not the game's.
        assert!(!read("pre").over && read("pre").sides[1].stats.is_empty() && read("pre").sides[1].players.is_empty());
    }

    #[test]
    fn a_side_has_its_last_games_while_it_plays() {
        let game = |id: &str, day: i64, state: &str, home: (&str, &str), away: (&str, &str)| json!({"id": id, "date": format!("2026-12-{day:02}T01:00Z"), "name": "x", "competitions": [{
            "competitors": [{"homeAway": "home", "score": home.1, "team": {"id": home.0, "displayName": format!("Town {} Owls", home.0)}}, {"homeAway": "away", "score": away.1, "team": {"id": away.0, "displayName": format!("Town {} Owls", away.0)}}],
            "status": {"type": {"state": state}}}]});
        let v = json!({"leagues": [{"name": "NBA"}], "events": [game("1", 10, "post", ("1", "99"), ("2", "101")), game("2", 12, "post", ("3", "90"), ("1", "104")),
            game("3", 14, "post", ("2", "80"), ("3", "81")), game("4", 16, "in", ("1", "50"), ("2", "48")), game("5", 18, "pre", ("1", "0"), ("3", "0"))]});
        let all = read("nba", v, "2026-12-16T02:00Z");
        let f = form(sport_by_key("nba").unwrap(), &all, "nba:1", utc("2026-12-16T01:00Z").unwrap());
        assert_eq!(f.iter().map(|g| (g.result.as_str(), g.score.as_str(), g.away)).collect::<Vec<_>>(), [("W", "104-90", true), ("L", "101-99", false)]);
    }

    /// `JASKTV_FEEDS=<folder> cargo test real_games -- --ignored --nocapture`: reads `summary_<sport>_<any>.json` files.
    #[test]
    #[ignore = "needs downloaded games"]
    fn real_games() {
        for f in std::fs::read_dir(std::env::var("JASKTV_FEEDS").expect("JASKTV_FEEDS")).unwrap().flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            let Some(sport) = name.strip_prefix("summary_").and_then(|n| sport_by_key(n.split('_').next()?)) else { continue };
            let d = detail(sport, &std::fs::read(f.path()).unwrap()).expect(&name);
            println!("{name}: {} bytes", serde_json::to_string(&d).unwrap().len());
            for s in &d.sides {
                println!("  {} form {} out {} stats {:?}", s.id, s.form.len(), s.out.len(), s.stats);
                for g in &s.players {
                    println!("    {} {:?} {:?}", g.name, g.columns, g.rows.iter().take(3).collect::<Vec<_>>());
                }
            }
        }
    }

    #[test]
    fn a_tournament_is_one_event_over_its_days() {
        let v = |state: &str, bout: &str| json!({"leagues": [{"name": "ATP"}], "events": [{"id": "7", "name": "Example Open presented by Acme",
            "date": "2026-11-16T05:00Z", "endDate": "2026-11-23T04:59Z", "status": {"type": {"state": state}}, "venue": {"displayName": "Centre Court, Example"},
            "groupings": [{"competitions": [{"status": {"type": {"name": bout}}}]}]}]});
        let e = read("tennis", v("in", "STATUS_IN_PROGRESS"), "2026-11-18T10:00Z").remove(0);
        assert_eq!((e.title.as_str(), e.days, e.session.as_deref()), ("Example Open", 7, Some("Day 3")));
        assert!(e.live && e.all_day && e.on(utc("2026-11-18T10:00Z").unwrap()));
        let mut night = read("tennis", v("in", "STATUS_FINAL"), "2026-11-18T23:00Z").remove(0);
        night.settle(utc("2026-11-18T23:00Z").unwrap());
        assert!(!night.live && !night.finished && !night.on(utc("2026-11-18T23:00Z").unwrap()));
    }

    #[test]
    fn a_game_has_its_sides_networks_and_state() {
        let v = json!({"leagues": [{"name": "Example League"}], "events": [{"id": "1", "date": "2026-11-18T01:00Z",
            "name": "Alpha Owls at Beta Foxes", "competitions": [{
                "competitors": [{"team": {"displayName": "Beta Foxes", "shortDisplayName": "Foxes", "color": "#00FF00"}},
                    {"team": {"displayName": "Alpha Owls", "abbreviation": "ALP"}}],
                "status": {"type": {"state": "in"}}, "geoBroadcasts": [{"media": {"shortName": "ESPN"}}],
                "broadcasts": [{"names": ["ESPN", "ABC"]}]}]}, {"id": "2"}]});
        let all = read("nba", v, "2026-11-18T01:30Z");
        assert_eq!(all.len(), 1, "an entry with no time is skipped");
        assert_eq!(all[0].broadcasters, ["ESPN", "ABC"]);
        assert_eq!(all[0].sides[0].names, ["Beta Foxes", "Foxes"]);
        assert_eq!(all[0].sides[0].colour.as_deref(), Some("00ff00"));
        assert!(all[0].live);
        assert!(parse(sport_by_key("nba").unwrap(), b"<html>", 0).is_none());
    }

    /// `JASKTV_FEEDS=<folder> cargo test real_schedules -- --ignored --nocapture`: lists the addresses each sport asks
    /// for in `urls.txt`, and reads whichever of their answers are there as `<name>.json`.
    #[test]
    #[ignore = "needs downloaded schedules"]
    fn real_schedules() {
        let dir = std::path::PathBuf::from(std::env::var("JASKTV_FEEDS").expect("JASKTV_FEEDS"));
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        let mut urls = String::new();
        for sport in super::super::events::SPORTS {
            let mut events = Vec::new();
            for f in feeds(sport, now) {
                urls += &format!("{}\t{}\n", f.name, f.url);
                let Ok(text) = std::fs::read(dir.join(format!("{}.json", f.name))) else { continue };
                events.extend(parse(sport, &text, now).expect(&f.name));
            }
            let badges = events.iter().flat_map(|e| &e.sides).filter(|s| s.logo.is_none()).count();
            let venues = events.iter().filter(|e| e.venue.is_some()).count();
            println!("{:12} {:3} events, {venues:3} with a venue, {badges:3} sides without a badge, e.g. {:?}", sport.key, events.len(), events.iter().find(|e| !e.finished).or(events.first()).map(|e| (&e.title, &e.league, &e.venue, e.days)));
        }
        std::fs::write(dir.join("urls.txt"), urls).unwrap();
    }

    #[test]
    fn feeds_for_the_days_around_now() {
        let names = |key: &str| -> Vec<String> {
            feeds(sport_by_key(key).unwrap(), utc("2026-12-31T10:00Z").unwrap()).into_iter().map(|f| f.name).collect()
        };
        let nba = names("nba");
        assert_eq!((nba.len(), nba[0].as_str(), nba[2].as_str()), (9, "nba-20261230", "nba-20270101"));
        assert_eq!(names("f1"), ["f1-2026", "f1-2027"]);
        assert_eq!(names("indycar"), ["indycar"]);
        assert_eq!(names("tennis"), ["tennis-atp", "tennis-wta"]);
        assert_eq!((names("rugby").len(), names("rugby")[2].as_str()), (45, "rugby-267979-20270101"));
        assert!(names("boxing").is_empty());
        let month = |key| month_feeds(sport_by_key(key).unwrap(), utc("2027-01-01T00:00Z").unwrap() / DAY).into_iter().map(|f| f.name).collect::<Vec<_>>();
        assert_eq!(month("nba"), ["nba-m202701", "nba-20261231"]);
        assert_eq!(month("tennis"), ["tennis-atp-m202701", "tennis-wta-m202701"]);
        // Its second is read only where the first has none of the times.
        assert_eq!(month("f1"), ["f1-2027", "f1-y2027"]);
        let cricket = month("cricket");
        assert_eq!((cricket.len(), cricket[0].as_str(), cricket[31].as_str()), (32, "cricket-20261231", "cricket-20270131"));
    }
}
