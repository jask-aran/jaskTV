//! What a phone tells its owner about with the app closed: games and programmes they asked for, and new episodes. Core writes
//! what is to come into one small file, `notices.json`, whenever something it goes by changes; the phone's own side
//! (Notices.kt) sets its alarm from that file alone, so nothing of core has to run for a notification. A Windows PC goes by the
//! same plan, with core running by the clock ([`plan`]).
//!
//! A game can be moved. A few times a day the phone has [`refresh`] read the schedules again, which needs no core either: it
//! asks the sports sources for the teams and games in the file, and never the playlist's provider.
use crate::api::whats_on::{download_all, kept, modified, save};
use crate::messages;
use crate::reminders::Reminder;
use crate::search::enc;
use jasktv_engine::live::events::{sport_by_key, SportEvent, DAY, HOUR, MINUTE};
use jasktv_engine::live::schedule::{self, Feed};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

/// Which kinds this phone is to be told of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Wants {
    pub games: bool,
    pub programmes: bool,
    pub episodes: bool,
}

/// One thing to be told.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub id: String,
    /// "game", "programme" or "episode".
    pub kind: String,
    /// When, and no more after `until`. With a `day` ("2026-12-31") it's that day's evening where the phone is, and not before `at`.
    pub at: i64,
    pub day: Option<String>,
    pub until: i64,
    pub title: String,
    pub text: String,
    /// The catalogue key (with `core.`) for `text` and its named arguments, so a phone can say it in its own language;
    /// `title` and `text` stay as English for readers that predate this.
    pub key: String,
    pub args: BTreeMap<String, String>,
    /// The page it opens.
    pub open: String,
}

/// The file: whose it is, what it's made from, and what comes of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Plan {
    pub profile: String,
    pub wants: Wants,
    pub reminders: Vec<Reminder>,
    pub teams: Vec<String>,
    pub episodes: Vec<Entry>,
    pub entries: Vec<Entry>,
}

/// The file's one writer at a time: core, and the phone's refresh.
static WRITING: Mutex<()> = Mutex::new(());
static WANTS: Mutex<Wants> = Mutex::new(Wants { games: false, programmes: false, episodes: false });
static TOLD: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
static LOOK: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// `tell` hears that the file has changed. Only a phone and a Windows PC ask: nothing of this runs where nobody does.
pub fn on_plan(tell: impl Fn() + Send + Sync + 'static) {
    let _ = TOLD.set(Box::new(tell));
}

/// Which kinds are on, from the app's settings.
pub fn want(wants: Wants) {
    let changed = std::mem::replace(&mut *WANTS.lock().unwrap(), wants) != wants;
    if changed { look(); }
}

/// Something it goes by may have changed.
pub(crate) fn look() {
    *LOOK.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
    LOOK.1.notify_all();
}

/// Whether anyone listens.
pub(crate) fn wanted() -> bool { TOLD.get().is_some() }

pub(crate) fn wants() -> Wants { *WANTS.lock().unwrap() }

/// Waits for [`look`], or for `most`.
pub(crate) fn wait(most: Duration) {
    let held = LOOK.0.lock().unwrap_or_else(|e| e.into_inner());
    let (mut held, _) = LOOK.1.wait_timeout_while(held, most, |looked| !*looked).unwrap_or_else(|e| e.into_inner());
    *held = false;
}

fn file(base: &Path) -> PathBuf { base.join("notices.json") }

pub(crate) fn read(base: &Path) -> Plan {
    std::fs::read(file(base)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// The plan, for an app that runs: none while it's still that of a profile the device has left.
pub fn plan() -> Option<Plan> {
    let plan = read(&crate::base_dir());
    (on_profile()? == plan.profile).then_some(plan)
}

/// A new secret, for an app whose notifications come back as links.
pub fn key() -> String { jasktv_engine::crypto::random_secret(24) }

/// The profile this device is on.
pub fn on_profile() -> Option<String> { crate::share::core().map(|c| c.link.profile()) }

fn write(base: &Path, plan: &Plan) -> bool {
    if read(base) == *plan && file(base).exists() { return false; }
    save(&file(base), &serde_json::to_vec(plan).unwrap_or_default());
    true
}

/// Core's own: the plan as it should be now. Told of when it changed.
pub(crate) fn put(base: &Path, mut plan: Plan, now: i64) {
    let changed = {
        let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        plan.entries = entries(&plan, &events(base, &plan, now), now);
        write(base, &plan)
    };
    if changed { tell(); }
}

/// Has the phone look at the file.
pub(crate) fn tell() {
    if let Some(tell) = TOLD.get() { tell(); }
}

/// Reads the schedules the plan needs again, those whose copies are old, and works the times out anew. Whether anything is
/// different. `base` is core's folder; core itself needn't be running.
pub fn refresh(base: &Path) -> bool {
    let now = crate::link::now_ms();
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let mut plan = read(base);
    fetch(base, &plan, now);
    plan.entries = entries(&plan, &events(base, &plan, now), now);
    write(base, &plan)
}

fn live(base: &Path) -> PathBuf { base.join("cache").join("api").join("live") }

pub(crate) fn fetch(base: &Path, plan: &Plan, now: i64) {
    let dir = live(base);
    let feeds = feeds(plan, now);
    let old = |f: &&Feed| !modified(&kept(&dir, f)).and_then(|t| t.elapsed().ok()).is_some_and(|age| age < Duration::from_secs(f.fresh_minutes as u64 * 60));
    let due: Vec<&Feed> = feeds.iter().map(|(_, f)| f).filter(old).collect();
    download_all(&dir, &due, &[2]);
}

/// A programme's name has the channel in it; a game's never does.
fn is_programme(id: &str) -> bool { id.contains('|') }

/// The sport in a game's name: "espn:nba:401", "f1:2026:3:race".
fn sport_of(id: &str) -> Option<&str> {
    let mut parts = id.split(':');
    match parts.next()? { "espn" => parts.next(), own => Some(own) }
}

/// The schedules of the days that matter: from yesterday (their days are American) to the day after tomorrow, and those of the
/// single games. Nothing for a kind that's off.
fn feeds(plan: &Plan, now: i64) -> Vec<(&'static str, Feed)> {
    if !plan.wants.games { return Vec::new(); }
    let today = now.div_euclid(DAY);
    let mut days: BTreeMap<&str, BTreeSet<i64>> = BTreeMap::new();
    for team in &plan.teams {
        if let Some((sport, _)) = team.split_once(':') { days.entry(sport).or_default().extend(today - 1..=today + 2); }
    }
    for r in plan.reminders.iter().filter(|r| !is_programme(&r.id) && r.at > now - 6 * HOUR) {
        let day = r.at.div_euclid(DAY);
        if let Some(sport) = sport_of(&r.id) { days.entry(sport).or_default().extend(day - 1..=day + 1); }
    }
    days.iter().filter_map(|(sport, days)| Some((sport_by_key(sport)?, days))).flat_map(|(sport, days)| {
        schedule::feeds(sport, now).into_iter().filter(|f| dated(&f.name).is_none_or(|d| days.contains(&d))).map(|f| (sport.key, f)).collect::<Vec<_>>()
    }).collect()
}

/// The day a schedule is of, from the end of its name ("nba-20261231"); none for one that has more than a day.
fn dated(name: &str) -> Option<i64> {
    let d = name.rsplit('-').next().filter(|d| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()))?;
    Some(jasktv_engine::live::events::days(d[..4].parse().ok()?, d[4..6].parse().ok()?, d[6..].parse().ok()?))
}

fn events(base: &Path, plan: &Plan, now: i64) -> Vec<SportEvent> {
    let dir = live(base);
    let mut out: Vec<SportEvent> = Vec::new();
    for (sport, feed) in feeds(plan, now) {
        let Some(text) = std::fs::read(kept(&dir, &feed)).ok() else { continue };
        for e in sport_by_key(sport).and_then(|s| schedule::parse(s, &text, now)).unwrap_or_default() {
            // A Test is in each of its days: the first counts, as in live TV's own list.
            if !out.iter().any(|o| o.id == e.id) { out.push(e); }
        }
    }
    out
}

/// What there is to tell, soonest first.
fn entries(plan: &Plan, events: &[SportEvent], now: i64) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    let game = |id: &str, title: &str, at: i64| Entry {
        id: format!("game|{id}"), kind: "game".into(), at, day: None, until: at + 2 * HOUR,
        title: title.into(), text: "Starting now".into(), key: messages::key(messages::NOTICE_STARTING), args: BTreeMap::new(),
        open: format!("game/{}", enc(id)),
    };
    for r in &plan.reminders {
        if is_programme(&r.id) {
            if !plan.wants.programmes { continue; }
            out.push(Entry {
                id: format!("programme|{}", r.id), kind: "programme".into(), at: r.at, day: None, until: r.at + 30 * MINUTE,
                title: r.title.clone(), text: "Starting now".into(), key: messages::key(messages::NOTICE_STARTING), args: BTreeMap::new(),
                open: format!("channel/{}/{}", r.keys.first().map(|k| enc(k)).unwrap_or_default(), enc(&r.title)),
            });
        } else if plan.wants.games {
            // As its schedule has it now. A start that only gives the day says nothing of the hour.
            let held = events.iter().find(|e| e.id == r.id);
            if held.is_some_and(|e| e.finished) { continue; }
            let at = held.filter(|e| !e.all_day && !e.live && e.days <= 1).map_or(r.at, |e| e.start);
            out.push(game(&r.id, &r.title, at));
        }
    }
    if plan.wants.games {
        for e in events.iter().filter(|e| !e.finished && !e.all_day && !e.minor) {
            let theirs = e.sides.iter().filter_map(|s| s.id.as_ref()).any(|id| plan.teams.contains(id));
            let entry = game(&e.id, &e.title, e.start);
            if theirs && !out.iter().any(|o| o.id == entry.id) { out.push(entry); }
        }
    }
    if plan.wants.episodes { out.extend(plan.episodes.iter().cloned()); }
    out.retain(|e| e.until > now);
    out.sort_by(|a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));
    out
}

#[cfg(test)]
#[path = "notices_tests.rs"]
mod tests;
