//! What Live TV's Sport and TV pages show: the week's games from core (/api/live/sports), pictures and last night's
//! programmes (/api/live/tv), and the clock words they're written with. The channels themselves are `Window`'s.
use super::*;
use serde::Deserialize;
use std::collections::HashMap;

pub(super) const HOUR: i64 = 60 * MIN;

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Club { pub id: String, pub name: String, pub short: String, pub logo: Option<String>, pub colour: Option<String>, pub score: Option<String>, pub lines: Vec<String> }

/// One way to watch a game: a stream named for it, a channel the guide lists it on, or a channel that carries it.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Way { pub title: String, pub kind: String, pub regions: Vec<String>, pub replay: bool, pub quality: i64, pub count: usize, pub keys: Vec<String>, pub stations: Vec<(String, String)> }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Event {
    pub id: String, pub sport: String, pub league: String, pub title: String, pub start: i64, pub end: Option<i64>, pub live: bool, pub done: bool,
    pub detail: Option<String>, pub detail_long: Option<String>, pub close: bool, pub meeting: Option<String>, pub session: Option<String>,
    pub first_day: Option<i64>, pub days: i64, pub leaders: Vec<[String; 3]>, pub sides: Vec<Club>, pub ways: Vec<Way>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct SportInfo { pub key: String, pub label: String, pub logo: Option<String>, pub colour: String, pub teams: bool, pub meeting: bool }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Later { pub sport: String, pub title: Option<String>, pub start: Option<i64> }

/// A race series' own side feeds: a camera per driver, the pit lane.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Extras { pub drivers: Vec<(String, String)>, pub feeds: Vec<(String, String)> }

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct SportFeed { pub loading: bool, pub followed: Vec<String>, pub teams: Vec<String>, pub regions: Vec<String>, pub sports: Vec<SportInfo>, pub events: Vec<Event>, pub later: Vec<Later>, pub extras: HashMap<String, Extras>,
    #[serde(skip)] pub loaded: bool }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Art { pub id: i64, pub title: String, pub year: Option<i64>, pub poster: Option<String>, pub backdrop: Option<String>, pub rating: Option<f64>, pub have: bool }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Past { pub title: String, pub start: i64, pub end: i64, pub channel: String, pub key: String, pub art: Option<String>, pub poster: Option<String> }

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct PastNight { pub region: Option<String>, pub days: i64, pub items: Vec<Past> }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Loop { pub name: String, pub key: String, pub art: Option<String>, pub poster: Option<String> }

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct TvFeed { pub art: HashMap<String, (Option<Art>, Option<Art>)>, pub past: PastNight, pub loops: Vec<Loop>, #[serde(skip)] pub loaded: bool }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Team { pub id: String, pub name: String, pub short: String, pub logo: Option<String> }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Standing { pub id: String, pub name: String, pub logo: Option<String>, pub values: Vec<String> }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Table { pub name: String, pub columns: Vec<String>, pub rows: Vec<Standing> }

impl Event {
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
    pub fn streams(&self) -> usize { self.ways.iter().filter(|w| w.kind == "stream" && !w.replay).map(|w| w.count).sum() }
    /// "19 streams, ABC": what the account has for it.
    pub fn having(&self) -> Option<String> {
        let n = self.streams();
        let channel = self.ways.iter().find(|w| w.kind != "stream" && !w.replay);
        let channels = self.ways.iter().filter(|w| w.kind != "stream" && !w.replay).count();
        let streams = (n > 0).then(|| plural(n, "stream"));
        let on = channel.map(|w| if channels > 2 { plural(channels, "channel") } else { w.title.clone() });
        match (streams, on) { (Some(a), Some(b)) => Some(format!("{a}, {b}")), (a, b) => a.or(b) }
    }
    pub fn best(&self) -> Option<&Way> { self.ways.iter().find(|w| !w.replay && !w.keys.is_empty()) }
}

pub(super) fn plural(n: usize, what: &str) -> String { format!("{n} {what}{}", if n == 1 { "" } else { "s" }) }

// ---- clock and calendar --------------------------------------------------------------------------------------------

/// Minutes ahead of UTC here at `t`. The platform gives the local time of day; the offset it implies is between
/// UTC-10 and UTC+14.
fn zone(t: i64) -> i64 { (local(t) - (t / MIN).rem_euclid(1440) + 600).rem_euclid(1440) - 600 }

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

const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

pub(super) fn weekday(day: i64) -> &'static str { WEEKDAYS[(day + 3).rem_euclid(7) as usize] }
pub(super) fn date_number(day: i64) -> i64 { civil(day).2 }
/// "26 Dec"
pub(super) fn date_short(day: i64) -> String { let (_, m, d) = civil(day); format!("{d} {}", &MONTHS[m - 1][..3]) }
/// "17 January"
pub(super) fn date_long(day: i64) -> String { let (_, m, d) = civil(day); format!("{d} {}", MONTHS[m - 1]) }
/// "Today", "Tomorrow", else the weekday.
pub(super) fn day_name(day: i64, today: i64) -> &'static str { match day - today { 0 => "Today", 1 => "Tomorrow", _ => weekday(day) } }
/// The year at `t`, for a season whose dates aren't out.
pub(super) fn year_after(t: i64) -> i64 { civil(day_of(t) + 7).0 }

/// "12:00 pm"
pub(super) fn clock(t: i64) -> String { let (a, b) = clock_parts(t); format!("{a} {b}") }
/// "12:00", "pm"
pub(super) fn clock_parts(t: i64) -> (String, &'static str) {
    let m = local(t);
    let h = m / 60;
    (format!("{}:{:02}", if h % 12 == 0 { 12 } else { h % 12 }, m % 60), if h < 12 { "am" } else { "pm" })
}
/// "11:00 to 11:30 am", "11:30 am to 12:30 pm"
pub(super) fn between(a: i64, b: i64) -> String {
    let (from, to) = (clock_parts(a), clock_parts(b));
    if from.1 == to.1 { format!("{} to {} {}", from.0, to.0, to.1) } else { format!("{} {} to {} {}", from.0, from.1, to.0, to.1) }
}
/// "1 h 40 min"
pub(super) fn length(ms: i64) -> String {
    let m = (ms.max(0) + MIN - 1) / MIN;
    match (m / 60, m % 60) { (0, m) => format!("{m} min"), (h, 0) => format!("{h} h"), (h, m) => format!("{h} h {m} min") }
}

/// A country as a chip names it ("UK").
pub(super) fn country(code: &str) -> &str { match code { "GB" => "UK", "US" => "US", c => region_name(c) } }
/// The same after "on": "the UK and the US".
pub(super) fn countries(codes: &[String], most: usize) -> String {
    let named: Vec<&str> = codes.iter().take(most).map(|c| country(c)).collect();
    let more = codes.len() > most;
    match named.as_slice() {
        [] => String::new(),
        [a] => if more { format!("{a} and others") } else { a.to_string() },
        [rest @ .., last] => if more { format!("{} and others", named.join(", ")) } else { format!("{} and {last}", rest.join(", ")) },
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
    pub(super) fn event(&self, id: &str) -> Option<&Event> { self.sport.events.iter().find(|e| e.id == id) }
    pub(super) fn sport_info(&self, key: &str) -> Option<&SportInfo> { self.sport.sports.iter().find(|s| s.key == key) }
    /// A followed team plays in it.
    pub(super) fn mine(&self, e: &Event) -> bool { e.sides.iter().any(|s| self.sport.teams.contains(&s.id)) }
}
