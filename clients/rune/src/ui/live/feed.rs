//! What Live TV's Sport and TV pages show: the games core finds (`/api/live/on`) as the pages draw them, pictures and
//! last night's programmes (`/api/live/tv`), and the clock words they're written with. The channels themselves are
//! `Window`'s.
use super::*;
use crate::{t, tf, tp};
use serde::Deserialize;
use std::collections::HashMap;

pub(super) const HOUR: i64 = 60 * MIN;

/// One side of a game.
#[derive(Clone, Default)]
pub(crate) struct Club { pub id: String, pub name: String, pub short: String, pub logo: Option<String>, pub colour: Option<String>, pub score: Option<String>, pub lines: Vec<String> }

/// How core knows a stream shows something, strongest first (the engine's `live::find::Evidence`).
#[derive(Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Evidence { #[default] Slot, Guide, Broadcaster, Dedicated }

/// One way to watch a game. `regions` and `quality` are its streams'.
#[derive(Clone, Default)]
pub(crate) struct Way { pub title: String, pub logo: Option<String>, pub from: Evidence, pub regions: Vec<String>, pub replay: bool, pub quality: i64, pub count: usize, pub keys: Vec<String>, pub stations: Vec<(String, String)>, pub checked: Option<bool> }

/// A game, a race session, or one that only a stream is named for.
#[derive(Clone, Default)]
pub(crate) struct Event {
    pub id: String, pub sport: String, pub league: String, pub title: String, pub start: i64, pub live: bool, pub done: bool,
    /// Nothing says when it's on: `start` only puts it at the end of today's.
    pub untimed: bool,
    pub detail: Option<String>, pub detail_long: Option<String>, pub close: bool, pub meeting: Option<String>, pub session: Option<String>,
    pub first_day: Option<i64>, pub days: i64,
    /// On for the whole of its days: a tournament, which has no times.
    pub all_day: bool,
    /// Networks showing it that the account has nothing for.
    pub elsewhere: Vec<String>,
    /// Where it's played.
    pub photo: Option<String>, pub leaders: Vec<[String; 3]>, pub sides: Vec<Club>, pub ways: Vec<Way>,
    /// How it's going, set aside while scores are hidden.
    pub secret: Option<Box<Secret>>,
}

/// What gives a game away: each side's score and periods, who leads, and the words for its stage.
#[derive(Clone, Default)]
pub(crate) struct Secret { sides: Vec<(Option<String>, Vec<String>)>, leaders: Vec<[String; 3]>, detail: Option<String>, detail_long: Option<String>, close: bool }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct SportInfo { pub key: String, pub label: String, pub logo: Option<String>, pub colour: String, pub group: String, pub teams: bool, pub season: bool, pub meeting: bool, pub away_first: bool }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Later { pub sport: String, pub title: Option<String>, pub start: Option<i64> }

/// A race series' own side feeds: a camera per driver, the pit lane.
#[derive(Clone, Default)]
pub(crate) struct Extras { pub drivers: Vec<(String, String)>, pub feeds: Vec<(String, String)> }

#[derive(Default)]
pub(crate) struct SportFeed { pub loading: bool, pub streams_loading: bool, pub followed: Vec<String>, pub teams: Vec<String>, pub regions: Vec<String>, pub countries: Vec<String>, pub sports: Vec<SportInfo>, pub events: Vec<Event>, pub later: Vec<Later>, pub extras: HashMap<String, Extras>, pub loaded: bool }

/// Core's answer as it comes.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct OnTv { loading: bool, streams_loading: bool, listings: Vec<Listing>, later: Vec<Later>, side_feeds: HashMap<String, Vec<SideFeed>>, chosen: Chosen, sports: Vec<SportInfo>, regions: Vec<Country> }

#[derive(Default, Deserialize)]
#[serde(default)]
struct Chosen { regions: Vec<String>, sports: Vec<String>, teams: Vec<String> }

#[derive(Default, Deserialize)]
#[serde(default)]
struct SideFeed { name: String, driver: bool, copy: String }

#[derive(Default, Deserialize)]
#[serde(default)]
struct Listing { id: String, title: String, sport: Option<String>, start: Option<i64>, on: bool, finished: bool, event: Option<Fixture>, ways: Vec<ListedWay>, elsewhere: Vec<String> }

#[derive(Default, Deserialize)]
#[serde(default)]
struct Fixture {
    league: String, sides: Vec<Team>, stage: Option<String>, close: bool, meeting: Option<String>, session: Option<String>, first_day: Option<i64>, days: i64,
    leaders: Vec<[String; 3]>, all_day: bool, photo: Option<String>,
}

/// A side as core writes it, in a game, a list of teams or a table.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Team { id: Option<String>, names: Vec<String>, short: Option<String>, logo: Option<String>, colour: Option<String>, score: Option<String>, periods: Vec<String> }

#[derive(Default, Deserialize)]
#[serde(default)]
struct ListedWay { title: String, logo: Option<String>, regions: Vec<String>, quality: i64, evidence: Evidence, when: String, copies: Vec<String>, stations: Vec<(String, String)>, checked: Option<bool> }

/// A logo through core's image cache, so a browser asks nothing of another site; drawn for a dark page where there's one.
fn logo_path(url: Option<String>) -> Option<String> {
    let url = url?;
    Some(match url.strip_prefix("https://a.espncdn.com/").filter(|p| p.starts_with("i/")) { Some(p) => format!("/img/{}", p.replace("/500/", "/500-dark/")), None => url })
}

impl Team {
    pub(crate) fn club(self) -> Club {
        let name = self.names.first().cloned().unwrap_or_default();
        Club { id: self.id.unwrap_or_default(), short: self.short.unwrap_or_else(|| name.clone()), name, logo: logo_path(self.logo), colour: self.colour.filter(|c| c != "000000"), score: self.score, lines: self.periods }
    }
}

/// "Big Bash League 2026/27" without its season.
fn series(league: &str) -> String {
    match league.rsplit_once(' ') { Some((name, year)) if year.len() >= 4 && year.chars().all(|c| c.is_ascii_digit() || c == '/') => name.into(), _ => league.into() }
}

impl Listing {
    fn event(self, sport: &SportInfo, now: i64) -> Event {
        let ways = self.ways.into_iter().map(|w| Way { title: w.title, logo: w.logo, from: w.evidence, regions: w.regions, replay: w.when == "replay", quality: w.quality, count: w.copies.len(), keys: w.copies, stations: w.stations, checked: w.checked }).collect();
        let untimed = self.start.is_none();
        let start = self.start.unwrap_or_else(|| now + (1439 - local(now)) * MIN);
        let base = Event { id: self.id, sport: sport.key.clone(), start, untimed, live: self.on, done: self.finished, ways, elsewhere: self.elsewhere, days: 1, ..Default::default() };
        let Some(f) = self.event else { return Event { title: self.title, league: sport.label.clone(), ..base } };
        let sides: Vec<Club> = f.sides.into_iter().map(Team::club).collect();
        let title = match sides.as_slice() {
            [a, b] => if sport.away_first { tf!("live.matchAway", "a" => &a.short, "b" => &b.short) } else { tf!("live.matchHome", "a" => &a.short, "b" => &b.short) },
            _ => f.session.as_ref().and_then(|s| self.title.strip_suffix(&format!(" · {s}"))).unwrap_or(&self.title).to_string(),
        };
        let session = f.session.map(|s| s.split(" · Day ").next().unwrap_or("").to_string()).filter(|s| !s.is_empty() && !s.starts_with("Day "));
        // "Final" is a grand final to many; the card says it has ended, so only how is left ("Final/OT").
        let stage = f.stage.and_then(|t| match t.strip_prefix("Final") { Some("") => None, Some(how) => Some(how.trim_start_matches('/').to_string()), None => Some(t) });
        // "4th, 2:41" has room to be "4th quarter, 2:41" where it stands alone.
        let long = stage.as_deref().and_then(|d| d.split_once(", ")).filter(|(n, clock)| ["1st", "2nd", "3rd", "4th"].contains(n) && clock.contains(':') && matches!(sport.key.as_str(), "nba" | "nfl" | "ncaaf" | "afl"));
        let ordinal = |n: &str| match n { "1st" => t!("1st"), "2nd" => t!("2nd"), "3rd" => t!("3rd"), _ => t!("4th") };
        let detail_long = long.map(|(n, clock)| tf!("live.quarter", "n" => ordinal(n), "clock" => clock)).or_else(|| stage.clone());
        Event { title, league: series(&f.league), sides, session, close: f.close && self.on, detail: stage, detail_long, meeting: f.meeting, first_day: f.first_day, days: f.days.max(1), leaders: f.leaders, all_day: f.all_day, photo: f.photo, ..base }
    }
}

/// One game in full (`/api/live/game`), by side.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct GameDetail {
    pub sides: Vec<GameSide>,
    /// How often they meet this season, and their meetings so far, latest first.
    pub meetings: usize, pub met: Vec<Met>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Met { pub at: i64, pub scores: Vec<(String, String)> }

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct GameSide {
    pub id: String,
    /// Its last games, latest first, and who is out (name, how).
    pub form: Vec<PastGame>, pub out: Vec<[String; 2]>,
    /// The box score in the sport's own parts, and the side's counts (label, count).
    pub players: Vec<BoxPart>, pub stats: Vec<[String; 2]>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct PastGame { pub result: String, pub score: String, pub away: bool, pub opponent: String, pub logo: Option<String> }

/// `columns`: the most telling first.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct BoxPart { pub name: String, pub columns: Vec<String>, pub rows: Vec<(String, Vec<String>)> }

impl GameDetail {
    pub(crate) fn read(mut self) -> Self {
        for g in self.sides.iter_mut().flat_map(|s| &mut s.form) { g.logo = logo_path(g.logo.take()); }
        self
    }
}

/// A month's events (`/api/live/month`), read with the sports the main answer has.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct MonthFeed { listings: Vec<Listing>, pub partial: bool }

impl MonthFeed {
    pub(crate) fn events(self, sports: &[SportInfo], now: i64) -> Vec<Event> {
        self.listings.into_iter().filter_map(|l| { let sport = sports.iter().find(|s| Some(&s.key) == l.sport.as_ref())?; Some(l.event(sport, now)) }).collect()
    }
}

/// The day number of the first of the month `ahead` months after `today`'s, or before it.
pub(super) fn month_first(today: i64, ahead: i64) -> i64 {
    let mut first = today - civil(today).2 + 1;
    for _ in 0..ahead { first += 32; first -= civil(first).2 - 1; }
    for _ in ahead..0 { first -= 1; first -= civil(first).2 - 1; }
    first
}
/// "January 2027", and "2027-01" as core takes it.
pub(super) fn month_name(first: i64) -> (String, String) { let (y, m, _) = civil(first); (tf!("live.monthYear", "month" => month_label(m), "year" => y), format!("{y}-{m:02}")) }

/// What the player offers to go to (`/api/live/now`): games on now, as the Sport page has them, and the viewer's channels
/// with what's on. `saved`: they are channels the viewer chose.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct NowFeed { #[serde(flatten)] on: OnTv, pub cards: Vec<Card>, pub saved: bool }

/// [`NowFeed`] as it's held: the games by id, in order, which are among the Sport page's.
#[derive(Default)]
pub(crate) struct Now { pub games: Vec<String>, pub cards: Vec<Card>, pub saved: bool }

impl NowFeed {
    pub(crate) fn loading(&self) -> bool { self.on.loading }
    pub(crate) fn split(self, now: i64) -> (SportFeed, Vec<Card>, bool) { (self.on.feed(now), self.cards, self.saved) }
}

impl OnTv {
    pub(crate) fn feed(self, now: i64) -> SportFeed {
        let sports: Vec<SportInfo> = self.sports.into_iter().map(|s| SportInfo { logo: logo_path(s.logo), ..s }).collect();
        let known = |key: &str| sports.iter().find(|s| s.key == key);
        let followed: Vec<String> = sports.iter().filter(|s| self.chosen.sports.contains(&s.key)).map(|s| s.key.clone()).collect();
        let events = self.listings.into_iter().filter_map(|l| { let sport = l.sport.as_deref().filter(|k| followed.iter().any(|f| f == k)).and_then(known)?; Some(l.event(sport, now)) }).collect();
        let short = |t: String| t.trim_start_matches("UFC Fight Night: ").replace(" vs. ", " v ");
        let later = self.later.into_iter().map(|l| Later { title: l.title.map(short), ..l }).collect();
        let extras = self.side_feeds.into_iter().map(|(sport, all)| {
            let (drivers, feeds): (Vec<_>, Vec<_>) = all.into_iter().partition(|f| f.driver);
            let pair = |f: SideFeed| (f.name, f.copy);
            (sport, Extras { drivers: drivers.into_iter().map(pair).collect(), feeds: feeds.into_iter().take(12).map(pair).collect() })
        }).collect();
        SportFeed { loading: self.loading, streams_loading: self.streams_loading, followed, teams: self.chosen.teams, regions: self.chosen.regions, countries: self.regions.into_iter().map(|c| c.code).collect(), events, later, extras, sports, loaded: true }
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Art { pub id: i64, pub title: String, pub year: Option<i64>, pub poster: Option<String>, pub backdrop: Option<String>, pub rating: Option<f64>, pub have: bool }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Past { pub title: String, pub start: i64, pub end: i64, pub channel: String, pub logo: Option<String>, pub key: String, pub art: Option<String>, pub poster: Option<String> }

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct PastNight { pub region: Option<String>, pub days: i64, pub items: Vec<Past> }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Loop { pub name: String, pub logo: Option<String>, pub key: String, pub art: Option<String>, pub poster: Option<String> }

/// A programme: start, end, title.
pub(super) type Prog = (i64, i64, String);

/// One of the TV page's channels, ready to draw and to play.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Card {
    pub key: String, pub name: String, pub logo: Option<String>,
    /// The stream its past programmes play from, and how many days back they go.
    pub archive: Option<(String, i64)>,
    /// What was on in the last hours, of a recorded channel that's playing.
    pub earlier: Vec<Prog>,
    /// Its streams, the first to try first.
    pub keys: Vec<String>,
    /// From an hour ago to some hours on.
    pub on: Vec<Prog>,
}

/// The TV page (`/api/live/tv`). Its lists are places in `cards`.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct TvFeed {
    pub loading: bool, pub guide_loading: bool, pub regions: Vec<String>, pub mine: bool, pub cards: Vec<Card>,
    /// The main channels, when `lead` is a few of the viewer's own.
    pub lead: Vec<usize>, pub main: Vec<usize>, pub films: Vec<usize>, pub news: Vec<usize>, pub documentary: Vec<usize>, pub kids: Vec<usize>,
    pub art: HashMap<String, (Option<Art>, Option<Art>)>, pub past: Option<PastNight>, pub loops: Vec<Loop>,
    #[serde(skip)] pub loaded: bool, #[serde(skip)] pub failed: bool,
}

#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub(crate) struct Country { pub code: String, pub name: String }

/// A channel by its key, with enough to draw it.
#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub(crate) struct Mark { pub key: String, pub name: String, pub logo: Option<String> }

/// One of a country's channels, in All channels and the picker.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Listed { #[serde(flatten)] pub mark: Mark, pub genre: String, pub main: bool, pub streams: usize, pub keys: Vec<String>, pub now: Option<Prog> }

/// A country's channels (`/api/live/channels`), in the order its line-up has them.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Browse {
    pub loading: bool, pub guide_loading: bool, pub region: String, pub cards: Vec<Listed>, pub mine: Vec<Mark>,
    /// The viewer's own first: `homes` of them.
    pub countries: Vec<Country>, pub homes: usize,
    /// Places in `cards`, by kind (`browse::KINDS`).
    #[serde(skip)] pub kinds: Vec<Vec<usize>>,
    #[serde(skip)] pub loaded: bool, #[serde(skip)] pub failed: bool,
}

/// A channel with all its streams (`/api/live/channel`).
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Detail { #[serde(flatten)] pub card: Card, pub streams: Vec<Stream>, pub countries: usize, pub sisters: Vec<Mark> }

/// One stream: a regional version ("BBC One Wales") says which.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Stream {
    pub key: String, pub quality: i64, pub region: String, pub service: Option<String>, pub version: Option<String>,
    /// What the provider calls it, for one it renames for each event.
    pub name: Option<String>,
    pub seen: Option<Seen>,
}

/// What a stream was the last time it was played on this device: its picture ("FHD HDR") and kilobits a second.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Seen { pub ok: bool, pub badge: String, pub kbps: i64 }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Table { pub name: String, pub columns: Vec<String>, pub rows: Vec<(Team, Vec<String>)>, pub about: Vec<RowNote>, #[serde(skip)] pub teams: Vec<(Club, Vec<String>)> }

/// More of a table's row: a driver's team, or what a place in it is worth and that place's colour.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct RowNote { pub note: Option<String>, pub colour: Option<String>, pub photo: Option<String> }

/// A championship's points after each round, for its table's first few.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Run { pub rounds: Vec<String>, pub lines: Vec<RunLine> }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct RunLine { pub name: String, pub short: Option<String>, pub points: Vec<f64> }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Fact { pub what: String, pub who: String, pub note: Option<String> }

/// One round on its own page (`/api/live/round`), as the engine's `round::Detail` has it.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct RoundDetail { pub sessions: Vec<RoundSession>, pub order: Vec<Finisher>, pub winners: Vec<PastWinner>, pub bouts: Vec<Bout>, pub partial: bool }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct RoundSession { pub name: String, pub start: i64 }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Finisher { pub name: String, pub team: Option<String>, pub note: Option<String>, pub points: Option<String> }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct PastWinner { pub year: String, pub name: String, pub team: Option<String> }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Bout { pub weight: Option<String>, pub sides: Vec<Fighter>, pub won: Option<usize>, pub how: Option<String> }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Fighter { pub name: String, pub record: Option<String>, pub photo: Option<String> }

/// A league's top scorers, or its awards.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Board { pub name: String, pub rows: Vec<Honour> }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Honour { pub what: Option<String>, pub name: String, pub value: Option<String>, pub note: Option<String>, pub photo: Option<String>, pub logo: Option<String> }

impl Table {
    pub(crate) fn read(mut self) -> Self { self.teams = std::mem::take(&mut self.rows).into_iter().map(|(s, v)| (s.club(), v)).collect(); self }
}

/// A sport's season (`/api/live/season`), as core's `Season` has it.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct SeasonFeed { label: String, rounds: Vec<Round>, parts: Vec<Part>, tables: Vec<Table>, bracket: Vec<Vec<Option<SeriesFeed>>>, series: Vec<SeriesFeed>, champions: Vec<Champion>, runs: Vec<Run>, facts: Vec<Fact>, boards: Vec<Board>, pub partial: bool }

#[derive(Default, Deserialize)]
#[serde(default)]
struct SeriesFeed { round: String, sides: Vec<Team>, won: Option<usize>, end: i64 }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Round {
    pub title: String, pub note: Option<String>, pub start: i64, pub end: i64, pub over: bool, pub winner: Option<String>, pub podium: Vec<String>, pub pole: Option<String>, pub fastest: Option<String>, pub last_winner: Option<String>, pub portrait: Option<String>, pub credit: Option<String>, pub venue: Option<String>, pub photo: Option<String>, pub faces: Vec<String>,
    /// Its circuit, as a path to draw or a picture of it.
    pub outline: Option<String>, pub map: Option<String>,
    /// The outline ready to draw, large and, with a thicker line, small.
    #[serde(skip)]
    pub shape: Option<[rune::OwnedIcon; 2]>,
}

impl Round {
    fn drawn(mut self) -> Round {
        let icon = |line: f32| {
            let d = self.outline.as_ref()?;
            let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 200"><path d="{d}" stroke="currentColor" stroke-width="{line}" fill="none" stroke-linejoin="round" stroke-linecap="round"/></svg>"#);
            rune::OwnedIcon::from_restricted_svg(format!("circuit-{line}-{}", self.title), &svg).ok()
        };
        self.shape = icon(7.0).zip(icon(13.0)).map(|(a, b)| [a, b]);
        self
    }
    /// Whether there's anything to show of it but words.
    pub fn pictured(&self) -> bool { self.photo.is_some() || self.portrait.is_some() || self.shape.is_some() || self.map.is_some() || !self.faces.is_empty() }
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Part { pub name: String, pub start: i64, pub end: i64 }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Champion { pub name: String, pub logo: Option<String>, pub note: Option<String>, pub photo: Option<String>, pub cut: bool, pub credit: Option<String> }

#[derive(Clone, Default)]
pub(crate) struct Series { pub round: String, pub sides: Vec<Club>, pub won: Option<usize>, pub end: i64 }

#[derive(Clone, Default)]
pub(crate) struct Season { pub label: String, pub rounds: Vec<Round>, pub parts: Vec<Part>, pub tables: Vec<Table>, pub bracket: Vec<Vec<Option<Series>>>, pub series: Vec<Series>, pub champions: Vec<Champion>, pub runs: Vec<Run>, pub facts: Vec<Fact>, pub boards: Vec<Board> }

impl SeasonFeed {
    pub(crate) fn read(self) -> Season {
        let series = |x: SeriesFeed| Series { round: x.round, sides: x.sides.into_iter().map(Team::club).collect(), won: x.won, end: x.end };
        let champions = self.champions.into_iter().map(|x| Champion { logo: logo_path(x.logo), ..x }).collect();
        let boards = self.boards.into_iter().map(|b| Board { rows: b.rows.into_iter().map(|h| Honour { logo: logo_path(h.logo), ..h }).collect(), ..b }).collect();
        Season { runs: self.runs, facts: self.facts, boards, label: self.label, rounds: self.rounds.into_iter().map(Round::drawn).collect(), parts: self.parts, tables: self.tables.into_iter().map(Table::read).collect(), bracket: self.bracket.into_iter().map(|r| r.into_iter().map(|x| x.map(series)).collect()).collect(), series: self.series.into_iter().map(series).collect(), champions }
    }
}

impl Event {
    /// Sets how it's going aside, or puts it back.
    pub fn conceal(&mut self, hide: bool) {
        if !hide {
            let Some(was) = self.secret.take() else { return };
            for (side, (score, lines)) in self.sides.iter_mut().zip(was.sides) { (side.score, side.lines) = (score, lines); }
            (self.leaders, self.detail, self.detail_long, self.close) = (was.leaders, was.detail, was.detail_long, was.close);
        } else if self.secret.is_none() && (self.live || self.done) {
            let secret = Secret {
                sides: self.sides.iter_mut().map(|x| (x.score.take(), std::mem::take(&mut x.lines))).collect(),
                leaders: std::mem::take(&mut self.leaders), detail: self.detail.take(), detail_long: self.detail_long.take(), close: std::mem::take(&mut self.close),
            };
            // One with nothing to hide has nothing to show either.
            if secret.sides.iter().any(|x| x.0.is_some() || !x.1.is_empty()) || !secret.leaders.is_empty() || secret.detail.is_some() { self.secret = Some(Box::new(secret)); }
        }
    }
    /// Its days as day numbers: a Test runs across several.
    pub fn day(&self) -> i64 { day_of(self.first_day.unwrap_or(self.start)) }
    pub fn last_day(&self) -> i64 { self.day() + self.days.max(1) - 1 }
    pub fn on_day(&self, day: i64) -> bool { (self.day()..=self.last_day()).contains(&day) }
    pub fn starts_in(&self, now: i64) -> i64 { self.start - now }
    /// "108–110", or a cricket total alone, once there is a score.
    pub fn score(&self) -> Option<String> {
        let mut s = self.sides.iter().map(|s| s.score.clone().filter(|x| !x.is_empty()));
        match (s.next().flatten(), s.next().flatten()) { (Some(a), Some(b)) => Some(format!("{a}–{b}")), (Some(a), None) | (None, Some(a)) => Some(a), _ => None }
    }
    pub fn streams(&self) -> usize { self.ways.iter().filter(|w| w.from == Evidence::Slot && !w.replay).map(|w| w.count).sum() }
    /// "19 streams, ABC": what the account has for it.
    pub fn having(&self) -> Option<String> {
        let n = self.streams();
        let channel = self.ways.iter().find(|w| w.from != Evidence::Slot && !w.replay);
        let channels = self.ways.iter().filter(|w| w.from != Evidence::Slot && !w.replay).count();
        let streams = (n > 0).then(|| plural(n, Count::Stream));
        let on = channel.map(|w| if channels > 2 { plural(channels, Count::Channel) } else { w.title.clone() });
        match (streams, on) { (Some(a), Some(b)) => Some(format!("{a}, {b}")), (a, b) => a.or(b) }
    }
    /// Its ways to show: not those found to have nothing on, while there's another. They stay among all its streams.
    pub fn shown(&self) -> Vec<&Way> {
        let on: Vec<&Way> = self.ways.iter().filter(|w| w.checked != Some(false)).collect();
        if on.iter().any(|w| !w.replay) { on } else { self.ways.iter().collect() }
    }
    /// It's over, and one of the account's streams has it again.
    pub fn again(&self) -> bool { self.done && self.ways.iter().any(|w| w.replay && !w.keys.is_empty()) }
    pub fn best(&self) -> Option<&Way> { self.ways.iter().find(|w| !w.replay && !w.keys.is_empty()) }
}

#[derive(Clone, Copy)]
pub(super) enum Count { Channel, Stream, Game, Event, Race, Session, Day, Result, LocalStation }

pub(super) fn plural(n: usize, what: Count) -> String {
    match what {
        Count::Channel => tp!("live.channel", n), Count::Stream => tp!("live.stream", n),
        Count::Game => tp!("live.game", n), Count::Event => tp!("live.event", n),
        Count::Race => tp!("live.race", n), Count::Session => tp!("live.session", n),
        Count::Day => tp!("live.day", n), Count::Result => tp!("live.result", n),
        Count::LocalStation => tp!("live.localStation", n),
    }
}

// ---- clock and calendar --------------------------------------------------------------------------------------------

/// Minutes ahead of UTC here at `t`. The platform gives the local time of day; the offset it implies is between
/// UTC-10 and UTC+14.
pub(crate) fn zone(t: i64) -> i64 { (local(t) - (t / MIN).rem_euclid(1440) + 600).rem_euclid(1440) - 600 }

/// The local day `t` falls on, counted from 1970.
pub(super) fn day_of(t: i64) -> i64 { (t / MIN + zone(t)).div_euclid(1440) }

/// Day number to (year, month, day).
fn civil(days: i64) -> (i64, usize, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m as usize, doy - (153 * mp + 2) / 5 + 1)
}

pub(super) fn weekday(day: i64) -> &'static str {
    match (day + 3).rem_euclid(7) { 0 => t!("live.weekday.0"), 1 => t!("live.weekday.1"), 2 => t!("live.weekday.2"), 3 => t!("live.weekday.3"), 4 => t!("live.weekday.4"), 5 => t!("live.weekday.5"), _ => t!("live.weekday.6") }
}
pub(super) fn weekday_short(day: i64) -> &'static str {
    match (day + 3).rem_euclid(7) { 0 => t!("live.weekdayShort.0"), 1 => t!("live.weekdayShort.1"), 2 => t!("live.weekdayShort.2"), 3 => t!("live.weekdayShort.3"), 4 => t!("live.weekdayShort.4"), 5 => t!("live.weekdayShort.5"), _ => t!("live.weekdayShort.6") }
}
fn month_label(m: usize) -> &'static str {
    match m { 1 => t!("live.month.1"), 2 => t!("live.month.2"), 3 => t!("live.month.3"), 4 => t!("live.month.4"), 5 => t!("live.month.5"), 6 => t!("live.month.6"), 7 => t!("live.month.7"), 8 => t!("live.month.8"), 9 => t!("live.month.9"), 10 => t!("live.month.10"), 11 => t!("live.month.11"), _ => t!("live.month.12") }
}
fn month_short_label(m: usize) -> &'static str {
    match m { 1 => t!("live.monthShort.1"), 2 => t!("live.monthShort.2"), 3 => t!("live.monthShort.3"), 4 => t!("live.monthShort.4"), 5 => t!("live.monthShort.5"), 6 => t!("live.monthShort.6"), 7 => t!("live.monthShort.7"), 8 => t!("live.monthShort.8"), 9 => t!("live.monthShort.9"), 10 => t!("live.monthShort.10"), 11 => t!("live.monthShort.11"), _ => t!("live.monthShort.12") }
}
pub(super) fn month_short(first: i64) -> &'static str { month_short_label(civil(first).1) }
pub(super) fn date_number(day: i64) -> i64 { civil(day).2 }
/// "26 Dec"
pub(super) fn date_short(day: i64) -> String { let (_, m, d) = civil(day); tf!("live.dateShort", "day" => d, "month" => month_short_label(m)) }
/// "17 January"
pub(super) fn date_long(day: i64) -> String { let (_, m, d) = civil(day); tf!("live.dateLong", "day" => d, "month" => month_label(m)) }
/// "Yesterday", "Today", "Tomorrow", else the weekday.
pub(super) fn day_name(day: i64, today: i64) -> &'static str { match day - today { -1 => t!("Yesterday"), 0 => t!("Today"), 1 => t!("Tomorrow"), _ => weekday(day) } }
/// The year at `t`, for a season whose dates aren't out.
pub(super) fn year_after(t: i64) -> i64 { civil(day_of(t) + 7).0 }

/// "12:00 pm"
pub(crate) fn clock(t: i64) -> String { let (a, b) = clock_parts(t); format!("{a} {b}") }
/// "12:00", "pm"
pub(super) fn clock_parts(t: i64) -> (String, &'static str) {
    let m = local(t);
    let h = m / 60;
    (format!("{}:{:02}", if h % 12 == 0 { 12 } else { h % 12 }, m % 60), if h < 12 { t!("am") } else { t!("pm") })
}
/// "11:00 to 11:30 am", "11:30 am to 12:30 pm"
pub(super) fn between(a: i64, b: i64) -> String {
    let (from, to) = (clock_parts(a), clock_parts(b));
    if from.1 == to.1 { tf!("live.betweenSame", "from" => from.0, "to" => to.0, "am" => to.1) }
    else { tf!("live.between", "from" => from.0, "fromAm" => from.1, "to" => to.0, "toAm" => to.1) }
}
/// "1 h 40 min"
pub(super) fn length(ms: i64) -> String {
    let m = (ms.max(0) + MIN - 1) / MIN;
    match (m / 60, m % 60) { (0, m) => tf!("live.length.min", "m" => m), (h, 0) => tf!("live.length.hours", "h" => h), (h, m) => tf!("live.length.hoursMin", "h" => h, "m" => m) }
}

/// A country as a chip names it ("UK").
pub(super) fn country(code: &str) -> String { match code { "GB" => t!("UK").to_owned(), "US" => t!("US").to_owned(), c => region_name(c) } }
/// "UK", "Australian": a country before "TV" or "channels".
pub(super) fn of_country(code: &str) -> String { match code { "AU" => t!("Australian").to_owned(), "CA" => t!("Canadian").to_owned(), "IE" => t!("Irish").to_owned(), "IN" => t!("Indian").to_owned(), c => country(c) } }
/// The same after "on": "the UK and the US".
pub(super) fn countries(codes: &[String], most: usize) -> String {
    let named: Vec<String> = codes.iter().take(most).map(|c| country(c)).collect();
    let more = codes.len() > most;
    match named.as_slice() {
        [] => String::new(),
        [a] => if more { tf!("live.andOthers", "names" => a) } else { a.clone() },
        [rest @ .., last] => if more { tf!("live.andOthers", "names" => named.join(", ")) } else { tf!("live.and", "rest" => rest.join(", "), "last" => last) },
    }
}

// ---- programmes --------------------------------------------------------------------------------------------------------

/// What a programme is, as far as the user's own catalogue knows its title.
#[derive(Clone, Default)]
pub(super) struct About { pub film: bool, pub art: Option<Art> }

impl Guide {
    /// A programme of 70 minutes or more is a film if a film has its title; anything shorter is a show.
    pub(super) fn about(&self, p: &(i64, i64, String)) -> About {
        let Some((film, show)) = self.tv.art.get(&p.2) else { return About::default() };
        if p.1 - p.0 >= 70 * MIN && film.is_some() { About { film: true, art: film.clone() } } else { About { film: false, art: show.clone() } }
    }

    /// The event with this id, as last heard.
    pub(super) fn event(&self, id: &str) -> Option<&Event> {
        self.sport.events.iter().chain(self.months.values().filter_map(|m| m.1.as_ref()).flatten()).find(|e| e.id == id)
    }
    pub(super) fn sport_info(&self, key: &str) -> Option<&SportInfo> { self.sport.sports.iter().find(|s| s.key == key) }
    /// A followed team plays in it.
    pub(super) fn mine(&self, e: &Event) -> bool { e.sides.iter().any(|s| self.sport.teams.contains(&s.id)) }
}
