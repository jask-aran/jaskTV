//! Recording in the app: what core says is scheduled, running and done, the provider logins those jobs share, and the
//! clash question asked over a player (core's recordings/routes.rs). A rule is set from a title or the guide; the
//! same model feeds the Library list, Settings and the clash card on every layout. Nothing here asks the provider:
//! every answer is core's JSON, and a made-up sample for the website's photos never talks to core at all.
use crate::{net, Dest, State};
use rune::Tx;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The three lists in the Library, in their order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tab { #[default] Upcoming, Now, Done }

impl Tab {
    pub(crate) const ALL: [Tab; 3] = [Tab::Upcoming, Tab::Now, Tab::Done];
    pub(crate) fn name(self) -> &'static str { match self { Tab::Upcoming => "Upcoming", Tab::Now => "Now", Tab::Done => "Done" } }
    pub(crate) fn key(self) -> &'static str { match self { Tab::Upcoming => "upcoming", Tab::Now => "now", Tab::Done => "done" } }
    pub(crate) fn empty(self) -> &'static str { match self { Tab::Upcoming => "Nothing scheduled", Tab::Now => "Nothing recording", Tab::Done => "Nothing recorded" } }
}

/// Who asked, stopped or recorded: the device, its name and the profile, as core sends it (routes.rs `actor`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Who { pub device: String, pub name: String, pub profile: String }

/// One scheduled job (`job_json`, routes.rs:150).
#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct JobRow {
    pub id: String,
    pub rule: String,
    pub title: String,
    pub episode: Option<String>,
    pub kind: String,
    pub source: String,
    pub channel: String,
    pub at: i64,
    pub end: i64,
    pub from: i64,
    pub until: i64,
    pub by: Who,
    pub state: String,
    pub main: bool,
    pub to: Option<String>,
    pub sport: bool,
    pub archive: bool,
}

/// One file made for a job (`part_json`, routes.rs:184).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct PartRow {
    pub index: u32,
    pub device: String,
    pub bytes: u64,
    pub state: String,
    pub started: i64,
    pub ended: i64,
    pub why: Option<String>,
}

/// A running job (`run_json`, routes.rs:276).
#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct RunRow {
    pub job: String,
    pub state: String,
    pub device: String,
    pub parts: Vec<PartRow>,
    pub bytes: u64,
    pub percent: u32,
    pub clash: Option<Clash>,
    pub why: Option<String>,
}

/// The clash on a due job: when it is asked and who is watching (`clash_json`, routes.rs:236).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Clash { pub at: i64, pub watchers: Vec<Who> }

/// A finished job (`done_row`, routes.rs:200).
#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct DoneRow {
    pub id: String,
    pub job: String,
    pub title: String,
    pub episode: Option<String>,
    pub at: i64,
    pub end: i64,
    pub device: String,
    pub state: String,
    pub why: Option<String>,
    pub bytes: u64,
    pub by: Who,
    pub parts: Vec<PartRow>,
}

/// The account's recording fleet (`Fleet`, recordings/run.rs:35).
#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Fleet { pub main: String, pub order: Vec<String>, pub low_bytes: u64 }

#[cfg(test)]
thread_local! {
    static FLEET_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ROW_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static CLASH_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static DONE_SORTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MARK_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RULE_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn clear_rule_clones() { RULE_CLONES.with(|c| c.set(0)); }

#[cfg(test)]
pub(crate) fn rule_clones() -> usize { RULE_CLONES.with(|c| c.get()) }

#[cfg(test)]
pub(crate) fn clear_clash_calls() { CLASH_CALLS.with(|c| c.set(0)); }

#[cfg(test)]
pub(crate) fn clash_calls() -> usize { CLASH_CALLS.with(|c| c.get()) }

#[cfg(test)]
pub(crate) fn clear_mark_calls() { MARK_CALLS.with(|c| c.set(0)); }

#[cfg(test)]
pub(crate) fn mark_calls() -> usize { MARK_CALLS.with(|c| c.get()) }

#[cfg(test)]
pub(crate) fn clear_done_sorts() { DONE_SORTS.with(|c| c.set(0)); }

#[cfg(test)]
pub(crate) fn done_sorts() -> usize { DONE_SORTS.with(|c| c.get()) }

impl Clone for Fleet {
    fn clone(&self) -> Self {
        #[cfg(test)]
        FLEET_CLONES.with(|c| c.set(c.get() + 1));
        Fleet { main: self.main.clone(), order: self.order.clone(), low_bytes: self.low_bytes }
    }
}

impl Fleet {
    /// Core's threshold when the account has none (`LOW_BYTES`, run.rs:26).
    pub(crate) fn low(&self) -> u64 { if self.low_bytes == 0 { 2_000_000_000 } else { self.low_bytes } }
}

/// A device that may record (routes.rs:419).
#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct DeviceRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub can_record: bool,
    pub place: String,
    pub free: u64,
    pub main: bool,
}

macro_rules! counted_clone {
    ($name:ident { $($field:ident),* $(,)? }) => {
        impl Clone for $name {
            fn clone(&self) -> Self {
                #[cfg(test)]
                ROW_CLONES.with(|c| c.set(c.get() + 1));
                $name { $($field: self.$field.clone()),* }
            }
        }
    };
}

counted_clone!(JobRow { id, rule, title, episode, kind, source, channel, at, end, from, until, by, state, main, to, sport, archive });
counted_clone!(RunRow { job, state, device, parts, bytes, percent, clash, why });
counted_clone!(DoneRow { id, job, title, episode, at, end, device, state, why, bytes, by, parts });
counted_clone!(DeviceRow { id, name, kind, can_record, place, free, main });

/// A provider login as `/api/recordings/logins` lists it (routes.rs:466).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct LoginRow {
    pub playlist: String,
    pub name: String,
    pub allowed: u64,
    /// How many streams the provider counts now; none while it hasn't said recently.
    pub counted: Option<u64>,
    pub fresh: bool,
    pub uses: Vec<UseRow>,
    pub due: Vec<DueRow>,
}

/// One stream in use on a login.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct UseRow {
    pub device: String,
    pub name: Option<String>,
    pub profile: String,
    pub kind: String,
    pub title: Option<String>,
    pub live: bool,
    pub job: Option<String>,
}

/// A job due on a login.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct DueRow { pub job: String, pub at: i64, pub title: String, pub device: String }

/// `GET /api/recordings` (routes.rs:393).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub(crate) struct Snapshot {
    pub fleet: Fleet,
    pub upcoming: Vec<JobRow>,
    pub now: Vec<RunRow>,
    pub done: Vec<DoneRow>,
    pub devices: Vec<DeviceRow>,
    pub server: bool,
}

/// `GET /api/recordings/logins` (routes.rs:484).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub(crate) struct Logins { pub logins: Vec<LoginRow> }

/// The clash shown over the player, picked from the due runs nearest in time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ClashOut<'a> {
    pub job: &'a str,
    pub title: &'a str,
    pub channel: &'a str,
    pub at: i64,
    pub watchers: &'a [Who],
    pub device: &'a str,
}

/// A rule someone is setting, filled from a title, guide programme, team or game.
#[derive(Debug, PartialEq)]
pub(crate) enum RuleWhat {
    Programme { title: String, source: String, stream: String, channel: String, at: i64, end: i64 },
    Series { title: String, source: String, stream: String },
    Team { key: String, title: String, source: String, stream: String },
    Game { title: String, source: String, stream: String, channel: String, at: i64, end: i64 },
}

impl Clone for RuleWhat {
    fn clone(&self) -> Self {
        #[cfg(test)]
        RULE_CLONES.with(|c| c.set(c.get() + 1));
        match self {
            RuleWhat::Programme { title, source, stream, channel, at, end } => RuleWhat::Programme { title: title.clone(), source: source.clone(), stream: stream.clone(), channel: channel.clone(), at: *at, end: *end },
            RuleWhat::Series { title, source, stream } => RuleWhat::Series { title: title.clone(), source: source.clone(), stream: stream.clone() },
            RuleWhat::Team { key, title, source, stream } => RuleWhat::Team { key: key.clone(), title: title.clone(), source: source.clone(), stream: stream.clone() },
            RuleWhat::Game { title, source, stream, channel, at, end } => RuleWhat::Game { title: title.clone(), source: source.clone(), stream: stream.clone(), channel: channel.clone(), at: *at, end: *end },
        }
    }
}

impl RuleWhat {
    pub(crate) fn label(&self) -> &'static str {
        match self { RuleWhat::Programme { .. } | RuleWhat::Game { .. } => "Record", RuleWhat::Series { .. } => "Record new episodes", RuleWhat::Team { .. } => "Record every game" }
    }

    /// What it is marked as once set, so the button becomes a badge.
    pub(crate) fn mark(&self) -> String {
        #[cfg(test)]
        MARK_CALLS.with(|c| c.set(c.get() + 1));
        match self {
            RuleWhat::Programme { source, stream, at, .. } => format!("programme|{source}|{stream}|{at}"),
            RuleWhat::Series { title, .. } => format!("series|{title}"),
            RuleWhat::Team { key, .. } => format!("team|{key}"),
            RuleWhat::Game { source, stream, at, .. } => format!("game|{source}|{stream}|{at}"),
        }
    }

    /// Whether `rules` holds this rule's mark, without formatting it on every draw.
    pub(crate) fn is_set(&self, rules: &std::collections::BTreeSet<String>) -> bool {
        if rules.is_empty() { return false; }
        match self {
            RuleWhat::Series { title, .. } => rules.iter().any(|r| r.strip_prefix("series|") == Some(title.as_str())),
            RuleWhat::Team { key, .. } => rules.iter().any(|r| r.strip_prefix("team|") == Some(key.as_str())),
            RuleWhat::Programme { source, stream, at, .. } | RuleWhat::Game { source, stream, at, .. } => {
                let prefix = if matches!(self, RuleWhat::Programme { .. }) { "programme|" } else { "game|" };
                rules.iter().any(|r| r.strip_prefix(prefix)
                    .and_then(|rest| rest.rsplit_once('|'))
                    .is_some_and(|(head, when)| when.parse::<i64>().ok() == Some(*at) && head.split_once('|') == Some((source.as_str(), stream.as_str()))))
            }
        }
    }

    /// The POST /api/recordings/rule body (routes.rs:545). The actor is never in it.
    pub(crate) fn body(&self) -> Value {
        let (kind, key, title, source, stream, channel, at, end) = match self {
            RuleWhat::Programme { title, source, stream, channel, at, end } => ("programme", format!("{source}|{stream}|{at}"), title.as_str(), source.as_str(), stream.as_str(), channel.as_str(), *at, *end),
            RuleWhat::Series { title, source, stream } => ("series", title.clone(), title.as_str(), source.as_str(), stream.as_str(), "", 0, 0),
            RuleWhat::Team { key, title, source, stream } => ("team", key.clone(), title.as_str(), source.as_str(), stream.as_str(), "", 0, 0),
            RuleWhat::Game { title, source, stream, channel, at, end } => ("programme", format!("{source}|{stream}|{at}"), title.as_str(), source.as_str(), stream.as_str(), channel.as_str(), *at, *end),
        };
        // Core takes only the default padding today; sending it makes the shown pad the one recorded.
        json!({ "kind": kind, "key": key, "title": title, "source": source, "stream": stream, "channel": channel, "at": at, "end": end,
            "pad": pad_body() })
    }
}

/// Splits a live stream key ("playlist|stream") into the source and stream a recording rule names.
pub(crate) fn stream_parts(key: &str) -> (&str, &str) {
    key.split_once('|').unwrap_or(("", key))
}

/// The default pad, in the words the screens show: 2 min early, 5 min late, 30 min late for sport.
pub(crate) const EARLY_MS: i64 = 120_000;
pub(crate) const LATE_MS: i64 = 300_000;
pub(crate) const SPORT_LATE_MS: i64 = 1_800_000;

/// The pad object `POST /api/recordings/rule` accepts (routes.rs:566: only these defaults pass).
pub(crate) fn pad_body() -> Value {
    json!({ "early_ms": EARLY_MS, "late_ms": LATE_MS, "sport_late_ms": SPORT_LATE_MS })
}

pub(crate) fn pad_text(sport: bool) -> &'static str {
    if sport { "Starts 2 min early · Ends 30 min late" } else { "Starts 2 min early · Ends 5 min late" }
}

/// A presented clash card: the job whose clash is asked, the current question and the local warning if Keep was pressed.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Ask {
    pub job: String,
    pub action: String,
    pub title: String,
    pub warning: String,
    pub confirm: &'static str,
    pub to: Option<String>,
}

/// The failure notes these state callbacks write, so a later good answer can clear only its own.
const LOAD_FAILED: &str = "Couldn’t read recordings";
const LOGINS_FAILED: &str = "Couldn’t read streams and logins";

/// One clash round answered here: the round's deadline (`at`) and whether the answer committed to recording, which
/// hides the job's card for good rather than until the next round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Answered { at: i64, commits: bool }

/// All the state the screens read. Core's answers replace the lists; `made_up` keeps a photo sample off the network.
#[derive(Clone, Debug, Default)]
pub(crate) struct Recordings {
    pub upcoming: Vec<JobRow>,
    pub now: Vec<RunRow>,
    pub done: Vec<DoneRow>,
    pub fleet: Fleet,
    pub devices: Vec<DeviceRow>,
    pub server: bool,
    pub logins: Vec<LoginRow>,
    pub tab: Tab,
    /// The job whose row shows its actions.
    pub open: Option<String>,
    /// Settings > Recordings shows the logins and streams instead of its main page.
    pub streams_open: bool,
    /// A warning waiting to be confirmed before Keep, Stop or Remove is sent.
    pub ask: Option<Ask>,
    /// The line under the last action ("Stopped by … on …").
    pub last: BTreeMap<String, String>,
    pub note: Option<String>,
    /// Rules set from this app, marked so their buttons show a badge.
    pub rules: BTreeSet<String>,
    /// The answer came as made-up data for photos; nothing asks core or sends.
    pub made_up: bool,
    pub asked_at: Option<f64>,
    pub logins_at: Option<f64>,
    pub failed: bool,
    pub logins_failed: bool,
    /// The last whole second shown in the clash countdown, so the view rebuilds only when its words change.
    tick: i64,
    /// The clash job whose card was given the remote's focus, so it is focused once, not every redraw.
    focus_clash: Option<String>,
    /// Clash rounds answered here, by job; core's clash_json keeps sending them after an answer.
    answered: BTreeMap<String, Answered>,
    snapshot_req: u64,
    logins_req: u64,
    /// A logins ask is in flight; the first answer changes the loading line.
    logins_asking: bool,
}

impl Recordings {
    /// Takes core's snapshot, keeping the tab, the open row and local notes. An unchanged answer still counts as a
    /// fresh ask, so the poll's pace follows what core last said rather than asking in a loop. True when something the
    /// screens draw changed, so a reply with nothing new can use `live_only` instead of rebuilding the view.
    pub(crate) fn came(&mut self, mut snap: Snapshot, now: f64) -> bool {
        self.asked_at = Some(now);
        let mut changed = std::mem::replace(&mut self.failed, false);
        if self.note.as_deref().is_some_and(|n| n.starts_with(LOAD_FAILED)) { self.note = None; changed = true; }
        if self.fleet == snap.fleet && self.upcoming == snap.upcoming && self.now == snap.now
            && same_done(&self.done, &snap.done) && self.devices == snap.devices && self.server == snap.server { return changed; }
        snap.done.sort_by(newest_first);
        self.fleet = snap.fleet;
        self.upcoming = snap.upcoming;
        self.now = snap.now;
        self.done = snap.done;
        self.devices = snap.devices;
        self.server = snap.server;
        // A series rule already on the account marks its show as recorded after a restart too.
        for j in &self.upcoming {
            if j.kind == "series" && !j.title.is_empty() { self.rules.insert(format!("series|{}", j.title)); }
        }
        self.prune_answered();
        true
    }

    /// Takes core's logins answer with the same rules as [`Self::came`]: true when the screen's data changed.
    pub(crate) fn logins_came(&mut self, rows: Vec<LoginRow>, now: f64) -> bool {
        let mut changed = self.logins_at.is_none();
        changed |= std::mem::replace(&mut self.logins_failed, false);
        self.logins_at = Some(now);
        if self.note.as_deref().is_some_and(|n| n.starts_with(LOGINS_FAILED)) { self.note = None; changed = true; }
        if self.logins != rows { self.logins = rows; changed = true; }
        changed
    }

    /// Hides the answered clash: `keep` hides this round (the next one asks again), a committed answer hides the job's
    /// card while it exists, because core's `clash_json` keeps sending it after both.
    pub(crate) fn answer_clash(&mut self, job: &str, action: &str) {
        if !matches!(action, "keep" | "record" | "stop" | "cancel") { return; }
        let Some(at) = self.now.iter().find(|r| r.job == job).and_then(|r| r.clash.as_ref()).map(|c| c.at) else { return };
        let commits = matches!(action, "record" | "stop" | "cancel");
        self.answered.insert(job.to_string(), Answered { at, commits });
        if let Some(r) = self.now.iter_mut().find(|r| r.job == job) { r.clash = None; }
    }

    /// Forgets answered rounds of jobs that are gone, and of `keep` answers whose next round has come.
    fn prune_answered(&mut self) {
        let (upcoming, now) = (&self.upcoming, &self.now);
        self.answered.retain(|job, a| {
            let live = upcoming.iter().any(|j| j.id == job.as_str()) || now.iter().any(|r| r.job == job.as_str());
            let current = now.iter().any(|r| r.job == job.as_str() && r.clash.as_ref().is_some_and(|c| c.at == a.at));
            live && (a.commits || current)
        });
    }

    /// The job due nearest with a clash, if any is due now and has not been answered.
    pub(crate) fn clash(&self) -> Option<ClashOut<'_>> {
        #[cfg(test)]
        CLASH_CALLS.with(|c| c.set(c.get() + 1));
        let run = self.now.iter().filter(|r| r.clash.as_ref().is_some_and(|c| !self.answered.get(&r.job).is_some_and(|a| a.commits || a.at == c.at)) && !r.job.is_empty()).min_by(|a, b| {
            (a.clash.as_ref().map_or(i64::MAX, |c| c.at), &a.job).cmp(&(b.clash.as_ref().map_or(i64::MAX, |c| c.at), &b.job))
        })?;
        let c = run.clash.as_ref()?;
        let job = self.job_of(&run.job);
        Some(ClashOut {
            job: &run.job,
            title: job.map_or("Recording", |j| j.title.as_str()),
            channel: job.map_or("", |j| j.channel.as_str()),
            at: c.at,
            watchers: &c.watchers,
            device: &run.device,
        })
    }

    pub(crate) fn job_of(&self, id: &str) -> Option<&JobRow> { self.upcoming.iter().find(|j| j.id == id) }

    pub(crate) fn done_of(&self, job: &str) -> Option<&DoneRow> { self.done.iter().find(|d| d.job == job || d.id == job) }

    pub(crate) fn device_name(&self, id: &str) -> String {
        self.devices.iter().find(|d| d.id == id).map_or_else(|| if id.is_empty() { "a device".into() } else { id.to_string() }, |d| if d.name.trim().is_empty() { d.kind.clone() } else { d.name.clone() })
    }

    /// Core's snapshot lists the device it runs on first (routes.rs:435), so this is the one whose files
    /// `/api/recordings/file` serves; files held only by other devices are not playable from here.
    pub(crate) fn here(&self) -> Option<&DeviceRow> { self.devices.first().filter(|d| !d.id.is_empty()) }

    /// Jobs listed under Upcoming: one running now belongs in Now alone.
    pub(crate) fn scheduled(&self) -> impl Iterator<Item = &JobRow> + '_ {
        self.upcoming.iter().filter(|j| !self.now.iter().any(|r| r.job == j.id))
    }

    pub(crate) fn tab_count(&self, tab: Tab) -> usize {
        match tab { Tab::Upcoming => self.scheduled().count(), Tab::Now => self.now.len(), Tab::Done => self.done.len() }
    }

    pub(crate) fn clear_note(&mut self) { self.note = None; }
}

/// Newest finished recording first, with ties in id order.
fn done_order(a: &DoneRow, b: &DoneRow) -> std::cmp::Ordering {
    b.at.cmp(&a.at).then_with(|| a.id.cmp(&b.id))
}

/// Newest first for the Done tab, which sorts only when a snapshot arrives.
fn newest_first(a: &DoneRow, b: &DoneRow) -> std::cmp::Ordering {
    #[cfg(test)]
    DONE_SORTS.with(|c| c.set(c.get() + 1));
    done_order(a, b)
}

/// Whether `other` holds the rows of `sorted` (newest first, unique done ids) in any order, without sorting.
fn same_done(sorted: &[DoneRow], other: &[DoneRow]) -> bool {
    if sorted == other { return true; }
    sorted.len() == other.len() && other.iter().all(|row| {
        sorted.binary_search_by(|s| done_order(s, row)).ok().is_some_and(|i| &sorted[i] == row)
    })
}

/// The countdown to `at` from `now`, in ms, never negative; and its short words ("4:59", "45 s", "Now").
pub(crate) fn countdown(at: i64, now: i64) -> (i64, String) {
    let left = at.saturating_sub(now).max(0);
    let s = left / 1000;
    let text = if left == 0 { "Now".to_string() } else if s < 60 { format!("{s} s") } else { format!("{}:{:02}", s / 60, s % 60) };
    (left, text)
}

/// A stopped or overruled line ("Stopped by Alice on Alice’s phone, 20:14"), with the profile's name when known.
pub(crate) fn stopped_line(verb: &str, by: &Who, profile: Option<&str>, at: i64) -> String {
    let who = profile.filter(|n| !n.trim().is_empty()).map(str::to_string).or_else(|| by.profile.strip_prefix("pr:").map(str::to_string));
    let who = who.filter(|n| !n.is_empty() && n != "main");
    let device = if by.name.trim().is_empty() { "a device" } else { by.name.as_str() };
    let clock = crate::ui::live::when(at).rsplit_once(", ").map_or_else(String::new, |(_, t)| t.to_string());
    match who {
        Some(name) => format!("{verb} by {name} on {device}, {clock}"),
        None => format!("{verb} on {device}, {clock}"),
    }
}

/// What Stop/Keep/Remove warns before it is done: who else sees it and that everyone will see who did it.
pub(crate) fn warning(verb: &str, watchers: &[Who], devices: &[String]) -> String {
    let mut names: Vec<String> = watchers.iter().map(|w| if w.name.trim().is_empty() { "a device".into() } else { w.name.clone() }).collect();
    for d in devices { if !names.iter().any(|n| n == d) { names.push(d.clone()); } }
    let who = if names.is_empty() { "everyone on your account".to_string() } else { names.join(", ") };
    format!("This will {verb} for {who}. Everyone will see who did it.")
}

// ---- State: loading and sending -----------------------------------------------------------------------------------

/// Recording is switched off in this version (core has the same switch, `recordings_routes::ON`): what removes and
/// recovers files isn't proven yet. The tests run with it on.
const ON: bool = cfg!(test);

/// Whether recording screens and their routes exist here: the website's preview has no core to record or send.
pub(crate) fn enabled() -> bool { ON && !crate::ui::settings::preview() }

/// Where the lists are drawn or a clash could take a viewer's stream: the Library, anywhere in Settings (its list's
/// line says what is scheduled), while a clash is held over any page, and while a stream is playing so a clash over
/// any page can be shown. Nothing is asked for on an untouched Home.
pub(crate) fn recordings_wanted(s: &State) -> bool {
    recordings_wanted_with(s, s.rec.clash().is_some())
}

fn recordings_wanted_with(s: &State, held_clash: bool) -> bool {
    enabled() && (s.dest == Dest::Library || s.dest == Dest::Settings || s.play.is_some() || held_clash)
}

impl State {
    /// One ask of `/api/recordings`, keeping only the newest answer (a slow earlier one is dropped).
    pub(crate) fn load_recordings(&mut self) {
        if self.rec.made_up || !enabled() { return; }
        self.rec.snapshot_req += 1;
        let ask = self.rec.snapshot_req;
        self.rec.asked_at = Some(self.clock);
        net::get::<Snapshot>(&self.handle, "/api/recordings", move |s, r, tx| {
            if s.rec.snapshot_req != ask || s.rec.made_up { return; }
            let changed = match r {
                Ok(snap) => s.rec.came(snap, s.clock),
                Err(e) => {
                    let note = format!("{LOAD_FAILED} ({e})");
                    let changed = !s.rec.failed || s.rec.note.as_deref() != Some(note.as_str());
                    s.rec.failed = true;
                    s.rec.note = Some(note);
                    changed
                }
            };
            if !changed { tx.live_only(); }
        });
    }

    /// `GET /api/recordings/logins`, asked only when Settings > Recordings is open.
    pub(crate) fn load_logins(&mut self) {
        if self.rec.made_up || !enabled() { return; }
        self.rec.logins_req += 1;
        let ask = self.rec.logins_req;
        self.rec.logins_asking = true;
        net::get::<Logins>(&self.handle, "/api/recordings/logins", move |s, r, tx| {
            if s.rec.logins_req != ask || s.rec.made_up { return; }
            s.rec.logins_asking = false;
            let changed = match r {
                Ok(v) => s.rec.logins_came(v.logins, s.clock),
                Err(e) => {
                    let note = format!("{LOGINS_FAILED} ({e})");
                    let changed = s.rec.logins_at.is_none() || !s.rec.logins_failed || s.rec.note.as_deref() != Some(note.as_str());
                    s.rec.logins_at = Some(s.clock);
                    s.rec.logins_failed = true;
                    s.rec.note = Some(note);
                    changed
                }
            };
            if !changed { tx.live_only(); }
        });
    }

    /// Asks for the lists the screen in front needs, and keeps the clash countdown ticking only while a clash shows.
    /// True when the countdown's words changed, so the view redraws them.
    pub(crate) fn poll_recordings(&mut self, now: f64, tx: &mut Tx) -> bool {
        let mut redraw = false;
        let clash = self.rec.clash().map(|c| (c.job.to_string(), c.at));
        let held_clash = clash.is_some();
        match &clash {
            Some((job, _)) if self.rec.focus_clash.as_deref() != Some(job.as_str()) => {
                self.rec.focus_clash = Some(job.clone());
                if crate::ui::on_tv() { tx.focus_when_shown("clash-record", true); }
            }
            None => self.rec.focus_clash = None,
            _ => {}
        }
        if let Some((_, at)) = clash {
            let sec = countdown(at, crate::net::wall_ms()).0 / 1000;
            if self.rec.tick != sec { self.rec.tick = sec; redraw = true; }
            tx.wake_after(std::time::Duration::from_millis(250));
        }
        if self.rec.made_up { return redraw; }
        let wanted = recordings_wanted_with(self, held_clash);
        if wanted {
            let every = if self.rec.failed || self.rec.asked_at.is_none() || !self.rec.now.is_empty() || held_clash { 2.0 }
                else if self.play.is_some() { 5.0 } else { 20.0 };
            if self.rec.asked_at.is_none_or(|at| now - at >= every) { self.load_recordings(); }
        }
        if wanted && !self.rec.logins_asking && self.dest == Dest::Settings && self.settings_page == Some(crate::ui::settings::Page::Recordings) {
            let every = if self.rec.logins_failed || self.rec.logins_at.is_none() { 2.0 } else { 20.0 };
            if self.rec.logins_at.is_none_or(|at| now - at >= every) { self.load_logins(); }
        }
        redraw
    }

    /// Sets a recording rule through core; the actor comes from the connection, never the body.
    pub(crate) fn record_rule(&mut self, what: RuleWhat) {
        let mark = what.mark();
        if self.rec.made_up {
            self.rec.rules.insert(mark);
            self.rec.note = Some("Recording set".into());
            return;
        }
        let body = what.body().to_string();
        let label = what.label();
        post_record(&self.handle, "/api/recordings/rule", body, move |s, r, _tx| { s.record_rule_came(&mark, label, r); });
    }

    /// Applies core's answer to a new rule: marks the button, writes its note and fetches the new jobs. True when
    /// something drawn changed.
    pub(crate) fn record_rule_came(&mut self, mark: &str, label: &'static str, r: Result<Value, String>) -> bool {
        match r {
            Ok(v) if v.get("error").is_none() => {
                let fresh = self.rec.rules.insert(mark.to_string());
                let jobs = v["jobs"].as_array().map_or(0, |a| a.len());
                let note = match jobs { 0 => "Nothing in the guide matches that yet".to_string(), 1 => label.replace("Record", "Recording"), n => format!("{n} recordings set") };
                let changed = fresh || self.rec.note.as_deref() != Some(note.as_str());
                self.rec.note = Some(note);
                self.load_recordings();
                changed
            }
            Ok(v) => {
                let note = v["error"].as_str().unwrap_or("Couldn’t set the recording").to_string();
                let changed = self.rec.note.as_deref() != Some(note.as_str());
                self.rec.note = Some(note);
                changed
            }
            Err(e) => {
                let note = format!("Couldn’t set the recording ({e})");
                let changed = self.rec.note.as_deref() != Some(note.as_str());
                self.rec.note = Some(note);
                changed
            }
        }
    }

    /// Sends one recording action (`stop`, `keep`, `record`, `cancel`, `send`, `remove`) for a job. The
    /// actor is core's connection's, never a body field; a warning is the screen's gate, not an authorization.
    pub(crate) fn record_act(&mut self, job: &str, action: &str, to: Option<&str>) {
        let (id, act) = (job.to_string(), action.to_string());
        if self.rec.made_up {
            self.rec.ask = None;
            let verb = match action { "keep" => "Stopped", "cancel" => "Cancelled", "stop" => "Stopped", "remove" => "Removed", "send" => "Sent", _ => "Kept recording" };
            if matches!(action, "stop" | "keep" | "cancel" | "remove") {
                self.rec.last.insert(id.clone(), stopped_line(verb, &Who { device: "me".into(), name: "Living room TV".into(), profile: "main".into() }, Some("Alice"), crate::net::wall_ms()));
            }
            if matches!(action, "keep" | "record" | "stop" | "cancel") {
                if let Some(r) = self.rec.now.iter_mut().find(|r| r.job == job) { r.clash = None; }
            }
            self.rec.note = Some(verb.to_string());
            return;
        }
        let path = format!("/api/recordings/{}/{}", crate::enc(job), crate::enc(action));
        let mut body = json!({});
        if let Some(t) = to { body["to"] = json!(t); }
        let now = crate::net::wall_ms();
        post_record(&self.handle, &path, body.to_string(), move |s, r, _tx| { s.record_act_came(&id, &act, r, now); });
    }

    /// Applies core's answer to one recording action. True when something drawn changed, as the tests check.
    fn record_act_came(&mut self, id: &str, act: &str, r: Result<Value, String>, now: i64) -> bool {
        match r {
            Ok(v) if v.get("error").is_none() => {
                let mut changed = self.rec.ask.take().is_some();
                if matches!(act, "keep" | "record" | "stop" | "cancel") { self.rec.answer_clash(id, act); changed = true; }
                if let Some(w) = v.get("by").and_then(|b| serde_json::from_value::<Who>(b.clone()).ok()) {
                    let profile = self.profiles.iter().find(|p| p.id == w.profile).map(|p| p.name.clone());
                    let verb = match act { "keep" | "stop" | "cancel" => "Stopped", "remove" => "Removed", "send" => "Sent", _ => "Kept recording" };
                    if !matches!(act, "record" | "send") {
                        let line = stopped_line(verb, &w, profile.as_deref(), now);
                        if self.rec.last.get(id) != Some(&line) { self.rec.last.insert(id.to_string(), line); changed = true; }
                    }
                }
                let queued = v["removed"].as_u64().unwrap_or(0);
                let note = match act { "send" => Some("Sent to another device".to_string()), "remove" if queued > 0 => Some("Recording removed".to_string()), _ => None };
                if self.rec.note != note { self.rec.note = note; changed = true; }
                self.load_recordings();
                if act == "remove" { self.load_downloads(); }
                changed
            }
            Ok(v) => {
                let note = v["error"].as_str().unwrap_or("Couldn’t do that").to_string();
                let changed = self.rec.note.as_deref() != Some(note.as_str());
                self.rec.note = Some(note);
                changed
            }
            Err(e) => {
                let note = format!("Couldn’t do that ({e})");
                let changed = self.rec.note.as_deref() != Some(note.as_str());
                self.rec.note = Some(note);
                changed
            }
        }
    }

    /// Opens a warning for an action, unless this action goes straight away (`record`, `send`).
    pub(crate) fn record_ask(&mut self, job: &str, action: &str, title: &str, warning: String, confirm: &'static str, to: Option<String>) {
        self.rec.ask = Some(Ask { job: job.to_string(), action: action.to_string(), title: title.to_string(), warning, confirm, to });
    }

    /// Plays a recording through core's file route: finished, or still growing while the job records.
    pub(crate) fn play_recording(&mut self, job: &str, title: &str, episode: Option<&str>) {
        let title = match episode.filter(|e| !e.is_empty()) { Some(e) => format!("{title} · {e}"), None => title.to_string() };
        self.rec.open = None;
        self.play(crate::Playing { media_key: format!("rec|{job}"), title, ..Default::default() }, vec![]);
    }
}

/// POSTs a recording rule or action. In tests the callback waits in `RECORD_POSTS` for the test to answer on the UI
/// thread, as `find_subs`'s `ask_post` does.
fn post_record(handle: &rune::AppHandle<State>, path: &str, body: String,
    apply: impl FnOnce(&mut State, Result<Value, String>, &mut Tx) + Send + 'static) {
    #[cfg(not(test))]
    net::post_then(handle, path, body, apply);
    #[cfg(test)]
    {
        let _ = handle;
        RECORD_POSTS.with(|q| q.borrow_mut().push(RecordPost { path: path.to_string(), body, apply: Box::new(apply) }));
    }
}

#[cfg(test)]
thread_local! {
    static RECORD_POSTS: std::cell::RefCell<Vec<RecordPost>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(crate) struct RecordPost {
    pub(crate) path: String,
    pub(crate) body: String,
    apply: Box<dyn FnOnce(&mut State, Result<Value, String>, &mut Tx)>,
}

#[cfg(test)]
impl RecordPost {
    pub(crate) fn answer(self, s: &mut State, tx: &mut Tx, result: Result<Value, String>) {
        let apply = self.apply;
        apply(s, result, tx);
    }
}

#[cfg(test)]
pub(crate) fn take_record_posts() -> Vec<RecordPost> { RECORD_POSTS.with(|q| std::mem::take(&mut *q.borrow_mut())) }

/// Made-up data for `JASKTV_START=recordings`, `recordings:clash` and `recordings:streams`. Nothing asks core or
/// opens a stream; every screen's states are drawn, including a stopped line, a partial, a low-disk warning and a clash.
pub(crate) fn sample(s: &mut State, which: &str) {
    let now = crate::net::wall_ms();
    let min = 60_000i64;
    let who = |device: &str, name: &str| json!({ "device": device, "name": name, "profile": "main" });
    let snap = json!({
        "fleet": { "main": "desk", "order": ["desk", "phone", "tv"], "lowBytes": 2_000_000_000u64 },
        "devices": [
            { "id": "desk", "name": "Jask’s PC", "kind": "desktop", "canRecord": true, "place": "Library folder", "free": 84_000_000_000u64, "main": true },
            { "id": "phone", "name": "Alice’s phone", "kind": "phone", "canRecord": true, "place": "Recordings folder", "free": 12_000_000_000u64, "main": false },
            { "id": "tv", "name": "Living room TV", "kind": "tv", "canRecord": false, "place": "No folder chosen", "free": 0u64, "main": false },
        ],
        "upcoming": [
            { "id": "job-clash", "rule": "r1", "title": "Blue Planet II", "episode": "S1 E2", "kind": "series", "source": "p1", "channel": "BBC One", "at": now + 8 * min, "end": now + 68 * min, "from": now + 6 * min, "until": now + 73 * min, "by": who("desk", "Jask’s PC"), "state": "planned", "main": true, "to": null, "sport": false, "archive": true },
            { "id": "job-2", "rule": "r2", "title": "Match of the Day", "episode": null, "kind": "programme", "source": "p1", "channel": "BBC One", "at": now + 180 * min, "end": now + 260 * min, "from": now + 178 * min, "until": now + 290 * min, "by": who("phone", "Alice’s phone"), "state": "planned", "main": false, "to": "phone", "sport": true, "archive": false },
            { "id": "job-now", "rule": "r3", "title": "The Repair Shop", "episode": null, "kind": "programme", "source": "p1", "channel": "BBC One", "at": now - 12 * min, "end": now + 48 * min, "from": now - 14 * min, "until": now + 53 * min, "by": who("desk", "Jask’s PC"), "state": "recording", "main": true, "to": null, "sport": false, "archive": false },
        ],
        "now": [
            { "job": "job-now", "state": "recording", "device": "desk", "parts": [{ "index": 1, "device": "desk", "bytes": 640_000_000u64, "state": "going", "started": now - 12 * min, "ended": 0, "why": null }], "bytes": 640_000_000u64, "percent": 35, "clash": null, "why": null },
        ],
        "done": [
            { "id": "done-1", "job": "done-1", "title": "The Repair Shop", "episode": null, "at": now - 2 * min, "end": now - min, "device": "desk", "state": "whole", "why": "stopped", "bytes": 1_800_000_000u64, "by": { "device": "phone", "name": "Alice’s phone", "profile": "pr:Alice" }, "parts": [{ "index": 1, "device": "desk", "bytes": 1_800_000_000u64, "state": "whole", "started": now - 2 * min, "ended": now - min, "why": "stopped" }] },
            { "id": "done-2", "job": "done-2", "title": "Grand Designs", "episode": null, "at": now - 3 * 60 * min, "end": now - 2 * 60 * min, "device": "phone", "state": "part", "why": "disk", "bytes": 410_000_000u64, "by": who("phone", "Alice’s phone"), "parts": [{ "index": 1, "device": "phone", "bytes": 410_000_000u64, "state": "part", "started": now - 3 * 60 * min, "ended": now - 2 * 60 * min, "why": "disk" }] },
        ],
        "server": false,
    });
    if let Ok(snap) = serde_json::from_value::<Snapshot>(snap) {
        s.rec.came(snap, s.clock);
    }
    let logins = json!({ "logins": [
        { "playlist": "p1", "name": "Home Xtream", "allowed": 1, "counted": 1, "fresh": true,
          "uses": [{ "device": "tv", "name": "Living room TV", "profile": "main", "kind": "play", "title": "Dune: Part Two", "live": false, "job": null }],
          "due": [{ "job": "job-clash", "at": now + 6 * min, "title": "Blue Planet II", "device": "desk" }] },
        { "playlist": "p2", "name": "Sport Xtream", "allowed": 2, "counted": 0, "fresh": false,
          "uses": [],
          "due": [{ "job": "job-2", "at": now + 178 * min, "title": "Match of the Day", "device": "phone" }] },
    ] });
    if let Ok(v) = serde_json::from_value::<Logins>(logins) { s.rec.logins = v.logins; }
    s.rec.made_up = true;
    s.rec.rules.insert("series|Blue Planet II".into());
    match which {
        "streams" => { s.dest = Dest::Settings; s.settings_page = Some(crate::ui::settings::Page::Recordings); s.rec.streams_open = true; }
        "clash" => {
            s.dest = Dest::Library;
            s.rec.now = vec![RunRow {
                job: "job-clash".into(), state: "recording".into(), device: "desk".into(), percent: 12, bytes: 90_000_000,
                parts: vec![], why: None,
                clash: Some(Clash { at: now + 4 * min, watchers: vec![Who { device: "tv".into(), name: "Living room TV".into(), profile: "main".into() }, Who { device: "phone".into(), name: "Alice’s phone".into(), profile: "main".into() }] }),
            }];
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|none|1".into(), ..Default::default() }, vec![]);
        }
        _ => { s.dest = Dest::Library; s.library.get_or_insert_with(Default::default); s.rec.tab = Tab::Upcoming; }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap_json() -> Value {
        json!({
            "fleet": { "main": "d1", "order": ["d1", "d2"], "lowBytes": 5000 },
            "upcoming": [{ "id": "j1", "rule": "r1", "title": "Blue Planet", "episode": "S1 E2", "kind": "series", "source": "p", "channel": "BBC One", "at": 100, "end": 200, "from": 98, "until": 205, "by": { "device": "d1", "name": "PC", "profile": "main" }, "state": "planned", "main": true, "to": null, "sport": false, "archive": true }],
            "now": [{ "job": "j1", "state": "recording", "device": "d1", "parts": [{ "index": 1, "device": "d1", "bytes": 9, "state": "going", "started": 100, "ended": 0, "why": null }], "bytes": 9, "percent": 40, "clash": { "at": 150, "watchers": [{ "device": "tv", "name": "TV", "profile": "main" }] }, "why": null }],
            "done": [{ "id": "j0", "job": "j0", "title": "Grand Designs", "episode": null, "at": 1, "end": 2, "device": "d2", "state": "part", "why": "disk", "bytes": 7, "by": { "device": "d2", "name": "Phone", "profile": "main" }, "parts": [] }],
            "devices": [{ "id": "d1", "name": "PC", "kind": "desktop", "canRecord": true, "place": "Library folder", "free": 1234, "main": true }],
            "server": true,
        })
    }

    fn logins_json() -> Value {
        json!({ "logins": [{ "playlist": "p1", "name": "Home", "allowed": 1, "counted": 2, "fresh": true,
            "uses": [{ "device": "tv", "name": "TV", "profile": "main", "kind": "play", "title": "Dune", "live": false, "job": null }],
            "due": [{ "job": "j1", "at": 150, "title": "Blue Planet", "device": "d1" }] }] })
    }

    #[test]
    fn a_snapshot_and_logins_parse_into_every_state_the_screens_draw() {
        let snap: Snapshot = serde_json::from_value(snap_json()).unwrap();
        assert_eq!(snap.fleet, Fleet { main: "d1".into(), order: vec!["d1".into(), "d2".into()], low_bytes: 5000 });
        assert_eq!(snap.upcoming[0].episode.as_deref(), Some("S1 E2"));
        assert!(snap.upcoming[0].archive && snap.upcoming[0].main && snap.upcoming[0].by.name == "PC");
        assert_eq!(snap.now[0].clash.as_ref().unwrap().watchers[0].name, "TV");
        assert_eq!(snap.done[0].state, "part");
        assert_eq!(snap.done[0].why.as_deref(), Some("disk"));
        assert_eq!(snap.devices[0].place, "Library folder");
        assert!(snap.server && snap.devices[0].can_record);
        let l: Logins = serde_json::from_value(logins_json()).unwrap();
        assert_eq!(l.logins[0].allowed, 1);
        assert_eq!(l.logins[0].counted, Some(2));
        assert_eq!(l.logins[0].uses[0].kind, "play");
        assert_eq!(l.logins[0].due[0].device, "d1");
        // A login that has not been counted parses with no count rather than failing the whole view.
        let l: Logins = serde_json::from_value(json!({ "logins": [{ "playlist": "p", "name": "N", "allowed": 1, "counted": null, "fresh": false, "uses": [], "due": [] }] })).unwrap();
        assert_eq!(l.logins[0].counted, None);
        let empty: Snapshot = serde_json::from_value(json!({})).unwrap();
        assert!(empty.upcoming.is_empty() && empty.fleet.low() == 2_000_000_000);
    }

    #[test]
    fn the_clash_is_the_due_one_nearest_in_time_and_its_countdown_never_goes_negative() {
        let snap: Snapshot = serde_json::from_value(snap_json()).unwrap();
        let mut rec = Recordings::default();
        rec.came(snap, 3.0);
        let c = rec.clash().expect("a clash");
        assert_eq!((c.job, c.title, c.at, c.watchers.len(), c.device), ("j1", "Blue Planet", 150, 1, "d1"));
        assert_eq!(rec.device_name("d1"), "PC");
        assert_eq!(countdown(150_000, 100_000), (50_000, "50 s".into()));
        assert_eq!(countdown(400_000, 150_000), (250_000, "4:10".into()));
        assert_eq!(countdown(100_000, 500_000), (0, "Now".into()));
        let mut later: Snapshot = serde_json::from_value(snap_json()).unwrap();
        later.now.push(RunRow { job: "j2".into(), state: "recording".into(), device: "d2".into(), clash: Some(Clash { at: 120, watchers: vec![] }), ..Default::default() });
        rec.came(later, 4.0);
        assert_eq!(rec.clash().unwrap().job, "j2", "the earlier clash is the one asked");
        assert!(rec.done_of("j0").is_some() && rec.job_of("j1").is_some());
    }

    #[test]
    fn the_same_snapshot_again_changes_nothing_and_a_kept_tab_stays() {
        let mut rec = Recordings::default();
        rec.tab = Tab::Done;
        rec.came(serde_json::from_value(snap_json()).unwrap(), 1.0);
        rec.open = Some("j1".into());
        let again = serde_json::from_value(snap_json()).unwrap();
        rec.came(again, 2.0);
        assert_eq!((rec.tab, rec.open.as_deref(), rec.asked_at), (Tab::Done, Some("j1"), Some(2.0)), "an unchanged answer still counts as a fresh ask");
        assert_eq!(rec.tab_count(Tab::Upcoming), 0, "a job recording now is listed under Now alone");
        assert_eq!(rec.tab_count(Tab::Now), 1);
        assert_eq!(rec.tab_count(Tab::Done), 1);
        assert!(rec.scheduled().next().is_none());
        assert_eq!([Tab::Upcoming.empty(), Tab::Now.empty(), Tab::Done.empty()], ["Nothing scheduled", "Nothing recording", "Nothing recorded"]);
    }

    /// The 5 s poll while playing often brings the same snapshot; comparing it must not copy every list on the UI thread.
    #[test]
    fn an_unchanged_snapshot_on_the_poll_path_copies_no_rows() {
        let parse = |v: &Value| -> Snapshot { serde_json::from_value(v.clone()).unwrap() };
        let mut rec = Recordings::default();
        let mut v = snap_json();
        rec.came(parse(&v), 1.0);
        FLEET_CLONES.with(|c| c.set(0));
        ROW_CLONES.with(|c| c.set(0));
        assert!(!rec.came(parse(&v), 2.0), "an unchanged snapshot changes nothing");
        assert_eq!(FLEET_CLONES.with(|c| c.get()), 0, "an unchanged snapshot copied its rows");
        assert_eq!(ROW_CLONES.with(|c| c.get()), 0, "an unchanged snapshot copied its row lists");
        // Each change below differs from what rec holds in one field only, so dropping that field's comparison fails.
        v["upcoming"][0]["title"] = serde_json::json!("Blue Planet II");
        assert!(rec.came(parse(&v), 3.0), "an upcoming change is missed");
        assert_eq!(rec.upcoming[0].title, "Blue Planet II");
        assert_eq!(FLEET_CLONES.with(|c| c.get()), 0, "a changed snapshot is moved, not copied");
        assert_eq!(ROW_CLONES.with(|c| c.get()), 0, "a changed snapshot moved its row lists");
        v["done"][0]["state"] = serde_json::json!("whole");
        assert!(rec.came(parse(&v), 4.0), "a done change is missed");
        assert_eq!(rec.done[0].state, "whole");
        assert_eq!(rec.upcoming[0].title, "Blue Planet II");
        assert_eq!(FLEET_CLONES.with(|c| c.get()), 0, "a changed snapshot is moved, not copied");
        assert_eq!(ROW_CLONES.with(|c| c.get()), 0, "a changed snapshot moved its row lists");
        v["fleet"]["lowBytes"] = serde_json::json!(9000);
        assert!(rec.came(parse(&v), 5.0), "a fleet change is missed");
        assert_eq!(rec.fleet.low_bytes, 9000);
        assert_eq!(rec.done[0].state, "whole");
        assert_eq!(FLEET_CLONES.with(|c| c.get()), 0, "a changed snapshot is moved, not copied");
        assert_eq!(ROW_CLONES.with(|c| c.get()), 0, "a changed snapshot moved its row lists");
        v["now"][0]["percent"] = serde_json::json!(55);
        assert!(rec.came(parse(&v), 6.0), "a now change is missed");
        assert_eq!(rec.now[0].percent, 55);
        assert_eq!(rec.fleet.low_bytes, 9000);
        assert_eq!(FLEET_CLONES.with(|c| c.get()), 0, "a changed snapshot is moved, not copied");
        assert_eq!(ROW_CLONES.with(|c| c.get()), 0, "a changed snapshot moved its row lists");
        v["devices"][0]["name"] = serde_json::json!("PC 2");
        assert!(rec.came(parse(&v), 7.0), "a devices change is missed");
        assert_eq!(rec.devices[0].name, "PC 2");
        assert_eq!(rec.now[0].percent, 55);
        assert_eq!(FLEET_CLONES.with(|c| c.get()), 0, "a changed snapshot is moved, not copied");
        assert_eq!(ROW_CLONES.with(|c| c.get()), 0, "a changed snapshot moved its row lists");
        v["server"] = serde_json::json!(false);
        assert!(rec.came(parse(&v), 8.0), "a server change is missed");
        assert!(!rec.server);
        assert_eq!(rec.devices[0].name, "PC 2");
        assert_eq!(FLEET_CLONES.with(|c| c.get()), 0, "a changed snapshot is moved, not copied");
        assert_eq!(ROW_CLONES.with(|c| c.get()), 0, "a changed snapshot moved its row lists");
    }

    #[test]
    fn a_rule_body_sends_the_default_pad_and_never_an_actor() {
        let series = RuleWhat::Series { title: "Blue Planet II".into(), source: "p1".into(), stream: "s1".into() };
        assert_eq!(series.label(), "Record new episodes");
        let b = series.body();
        assert_eq!((b["kind"].as_str(), b["key"].as_str(), b["title"].as_str()), (Some("series"), Some("Blue Planet II"), Some("Blue Planet II")));
        assert_eq!(b["pad"], json!({ "early_ms": 120_000, "late_ms": 300_000, "sport_late_ms": 1_800_000 }));
        assert!(b.get("by").is_none() && b.get("actor").is_none(), "the actor comes from the connection");
        let game = RuleWhat::Game { title: "Arsenal v Chelsea".into(), source: "p".into(), stream: "s".into(), channel: "Sky".into(), at: 10, end: 20 };
        assert_eq!((game.label(), game.body()["kind"].as_str(), game.body()["at"].as_i64()), ("Record", Some("programme"), Some(10)));
        let team = RuleWhat::Team { key: "arsenal".into(), title: "Arsenal".into(), source: String::new(), stream: String::new() };
        assert_eq!((team.label(), team.body()["kind"].as_str(), team.body()["key"].as_str()), ("Record every game", Some("team"), Some("arsenal")));
        assert_eq!(series.mark(), "series|Blue Planet II");
        assert_eq!(pad_text(false), "Starts 2 min early · Ends 5 min late");
        assert_eq!(pad_text(true), "Starts 2 min early · Ends 30 min late");
    }

    #[test]
    fn checking_a_rule_is_set_matches_its_mark_without_formatting_it() {
        let series = RuleWhat::Series { title: "Blue Planet II".into(), source: String::new(), stream: String::new() };
        let programme = RuleWhat::Programme { title: "News".into(), source: "p".into(), stream: "s".into(), channel: "BBC One".into(), at: 100, end: 200 };
        let game = RuleWhat::Game { title: "Arsenal v Chelsea".into(), source: "p".into(), stream: "s".into(), channel: "Sky".into(), at: 100, end: 200 };
        let team = RuleWhat::Team { key: "arsenal".into(), title: "Arsenal".into(), source: String::new(), stream: String::new() };
        for what in [&series, &programme, &game, &team] {
            let mut rules = std::collections::BTreeSet::new();
            assert!(!what.is_set(&rules));
            let mark = what.mark();
            rules.insert(mark.clone());
            assert!(what.is_set(&rules), "is_set missed {mark}");
        }
        let mut rules = std::collections::BTreeSet::new();
        for what in [&series, &programme, &game, &team] { rules.insert(what.mark()); }
        let series_only: std::collections::BTreeSet<String> = [series.mark()].into_iter().collect();
        let later = RuleWhat::Programme { title: "News".into(), source: "p".into(), stream: "s".into(), channel: "BBC One".into(), at: 101, end: 201 };
        let other_source = RuleWhat::Programme { title: "News".into(), source: "p2".into(), stream: "s".into(), channel: "BBC One".into(), at: 100, end: 200 };
        let other_stream = RuleWhat::Programme { title: "News".into(), source: "p".into(), stream: "s2".into(), channel: "BBC One".into(), at: 100, end: 200 };
        let later_game = RuleWhat::Game { title: "Arsenal v Chelsea".into(), source: "p".into(), stream: "s".into(), channel: "Sky".into(), at: 101, end: 201 };
        let other_source_game = RuleWhat::Game { title: "Arsenal v Chelsea".into(), source: "p2".into(), stream: "s".into(), channel: "Sky".into(), at: 100, end: 200 };
        let other_stream_game = RuleWhat::Game { title: "Arsenal v Chelsea".into(), source: "p".into(), stream: "s2".into(), channel: "Sky".into(), at: 100, end: 200 };
        let series_as_programme = RuleWhat::Programme { title: "Blue Planet II".into(), source: String::new(), stream: String::new(), channel: String::new(), at: 0, end: 0 };
        clear_mark_calls();
        for what in [&series, &programme, &game, &team] { assert!(what.is_set(&rules)); }
        assert!(!later.is_set(&rules), "a rule set for another airing matched a programme");
        assert!(!other_source.is_set(&rules), "a rule on another source matched a programme");
        assert!(!other_stream.is_set(&rules), "a rule on another stream matched a programme");
        assert!(!later_game.is_set(&rules), "a rule set for another airing matched a game");
        assert!(!other_source_game.is_set(&rules), "a rule on another source matched a game");
        assert!(!other_stream_game.is_set(&rules), "a rule on another stream matched a game");
        assert!(!series_as_programme.is_set(&series_only), "a series mark satisfied a programme question");
        assert_eq!(mark_calls(), 0, "checking rules formatted marks");
    }

    #[test]
    fn a_good_answer_clears_the_failed_note_and_tells_the_screen_only_when_something_changed() {
        let mut rec = Recordings::default();
        rec.failed = true;
        rec.note = Some(format!("{LOAD_FAILED} (offline)"));
        let snap: Snapshot = serde_json::from_value(snap_json()).unwrap();
        assert!(rec.came(snap.clone(), 1.0), "a first answer changes the screen");
        assert!(!rec.failed && rec.note.is_none(), "the failure note goes when an answer arrives");
        assert!(!rec.came(snap.clone(), 2.0), "the same answer changes nothing to redraw");
        let mut different = snap;
        different.server = false;
        assert!(rec.came(different, 3.0), "a changed list redraws");
        let mut rec = Recordings::default();
        rec.logins_failed = true;
        rec.note = Some(format!("{LOGINS_FAILED} (offline)"));
        let rows: Logins = serde_json::from_value(logins_json()).unwrap();
        assert!(rec.logins_came(rows.logins.clone(), 1.0));
        assert!(!rec.logins_failed && rec.note.is_none());
        assert!(!rec.logins_came(rows.logins, 2.0));
    }

    #[test]
    fn an_answered_clash_is_hidden_even_when_core_sends_it_again_and_the_next_round_asks() {
        let snap: Snapshot = serde_json::from_value(snap_json()).unwrap();
        let mut rec = Recordings::default();
        rec.came(snap.clone(), 1.0);
        assert_eq!(rec.clash().unwrap().job, "j1");
        rec.answer_clash("j1", "record");
        assert!(rec.clash().is_none(), "a committed answer hides the card at once");
        rec.came(snap.clone(), 2.0);
        assert!(rec.clash().is_none(), "core keeps sending the clash; it stays hidden");
        let mut next = snap.clone();
        next.now[0].clash.as_mut().unwrap().at = 180;
        rec.came(next, 3.0);
        assert!(rec.clash().is_none(), "a committed recording is not asked again");
        let mut rec = Recordings::default();
        rec.came(snap.clone(), 1.0);
        rec.answer_clash("j1", "keep");
        assert!(rec.clash().is_none());
        rec.came(snap.clone(), 2.0);
        assert!(rec.clash().is_none());
        let mut next = snap;
        next.now[0].clash.as_mut().unwrap().at = 180;
        rec.came(next, 3.0);
        assert_eq!(rec.clash().unwrap().at, 180, "the next round asks again");
    }

    #[test]
    fn answering_a_clash_through_the_action_reply_hides_the_card_and_redraws() {
        use rune::{App, AppSpec};
        let app = App::new(AppSpec::without_init("t", (800.0, 600.0), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.rec.made_up = true;
        s.rec.came(serde_json::from_value(snap_json()).unwrap(), 1.0);
        assert_eq!(s.rec.clash().unwrap().job, "j1");
        let before = snap_json();
        let ok = serde_json::json!({ "by": before["now"][0]["clash"]["watchers"][0] });
        assert!(s.record_act_came("j1", "record", Ok(ok), 1_000), "answering redraws and hides the card");
        assert!(s.rec.clash().is_none());
        assert!(s.rec.last.is_empty(), "recording is not a stop line");
        s.rec.came(serde_json::from_value(snap_json()).unwrap(), 2.0);
        assert!(s.rec.clash().is_none(), "a later snapshot with the same clash stays hidden");
        let same = serde_json::json!({ "by": { "device": "d", "name": "N", "profile": "main" } });
        let mut s2 = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s2.rec.made_up = true;
        s2.rec.came(serde_json::from_value(snap_json()).unwrap(), 1.0);
        assert!(s2.record_act_came("j1", "stop", Ok(same), 2_000));
        assert!(s2.rec.last.get("j1").is_some_and(|l| l.starts_with("Stopped on N")));
    }

    #[test]
    fn a_rule_reply_with_no_matches_or_an_error_puts_up_a_note_to_redraw() {
        use rune::{App, AppSpec};
        let app = App::new(AppSpec::without_init("t", (800.0, 600.0), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.rec.made_up = true;
        assert!(s.record_rule_came("series|Blue Planet", "Record new episodes", Ok(serde_json::json!({ "jobs": [] }))), "nothing matched is news to the title page");
        assert_eq!(s.rec.note.as_deref(), Some("Nothing in the guide matches that yet"));
        assert!(s.rec.rules.contains("series|Blue Planet"));
        assert!(s.record_rule_came("series|Other", "Record new episodes", Ok(serde_json::json!({ "error": "the stream is gone" }))), "a refusal puts up its note");
        assert_eq!(s.rec.note.as_deref(), Some("the stream is gone"));
    }

    #[test]
    fn recordings_are_asked_for_where_a_clash_or_a_schedule_can_be_seen() {
        use rune::{App, AppSpec};
        let app = App::new(AppSpec::without_init("t", (800.0, 600.0), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        assert!(!recordings_wanted(&s), "untouched Home asks for nothing");
        s.dest = Dest::Settings;
        assert!(recordings_wanted(&s), "Settings' Recordings line needs the lists");
        s.dest = Dest::Home;
        s.account = Some(crate::Account { account: "signed_in".into(), ..Default::default() });
        s.play(crate::Playing { title: "Film".into(), media_key: "movie|none|1".into(), ..Default::default() }, vec![]);
        assert!(recordings_wanted(&s), "a player on a signed-in account watches for a clash");
        s.play = None;
        let mut rec = Recordings::default();
        rec.came(serde_json::from_value(snap_json()).unwrap(), 1.0);
        s.rec = rec;
        s.account = None;
        assert!(recordings_wanted(&s), "a held clash keeps its poll over any page");
    }

    #[test]
    fn a_poll_scans_the_clash_list_once() {
        use rune::{App, AppSpec};
        let app = App::new(AppSpec::without_init("t", (800.0, 600.0), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.rec.came(serde_json::from_value(snap_json()).unwrap(), 1.0);
        s.rec.made_up = false;
        s.rec.asked_at = Some(1e9);
        s.dest = Dest::Home;
        s.play = None;
        clear_clash_calls();
        let mut tx = Tx::default();
        s.poll_recordings(1.0, &mut tx);
        assert_eq!(clash_calls(), 1, "one poll read the clash list more than once");
    }

    #[test]
    fn done_rows_sort_once_when_the_snapshot_arrives() {
        let mut rec = Recordings::default();
        let mut snap: Snapshot = serde_json::from_value(snap_json()).unwrap();
        snap.done = (0..70).map(|i| DoneRow { id: format!("d{i:02}"), job: format!("d{i:02}"), title: format!("Show {i}"), at: i * 1000, ..Default::default() }).collect();
        snap.done[69].at = 10_000_000;
        snap.done[68].at = 9_000_000;
        snap.done.swap(0, 1); // d01 arrives before d00, so only the tie-breaker puts d00 first
        snap.done[0].at = 8_000_000;
        snap.done[1].at = 8_000_000;
        clear_done_sorts();
        assert!(rec.came(snap.clone(), 1.0));
        assert!(done_sorts() > 0, "sorting the snapshot's done rows is the work");
        let order: Vec<&str> = rec.done.iter().take(4).map(|d| d.id.as_str()).collect();
        assert_eq!(order, ["d69", "d68", "d00", "d01"], "newest first, ties by id");
        clear_done_sorts();
        let _: Vec<&str> = rec.done.iter().take(60).map(|d| d.id.as_str()).collect();
        assert_eq!(done_sorts(), 0, "reading the done rows does not sort them again");
        assert!(!rec.came(snap, 2.0), "an unchanged multi-row snapshot redraws nothing");
        assert_eq!(done_sorts(), 0, "an unchanged snapshot is not sorted again");
        let order: Vec<&str> = rec.done.iter().take(4).map(|d| d.id.as_str()).collect();
        assert_eq!(order, ["d69", "d68", "d00", "d01"], "done stays newest first");
    }

    #[test]
    fn an_unsorted_done_snapshot_counts_as_unchanged_after_its_first_sort() {
        let mut rec = Recordings::default();
        let mut v = snap_json();
        v["done"] = json!([
            { "id": "d00", "job": "d00", "title": "Older", "at": 1000, "state": "whole" },
            { "id": "d01", "job": "d01", "title": "Newer", "at": 2000, "state": "whole" },
        ]);
        let parse = |v: &Value| -> Snapshot { serde_json::from_value(v.clone()).unwrap() };
        clear_done_sorts();
        assert!(rec.came(parse(&v), 1.0));
        assert!(done_sorts() > 0, "the first snapshot sorts its done rows");
        assert_eq!(rec.done.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["d01", "d00"], "newest first");
        clear_done_sorts();
        assert!(!rec.came(parse(&v), 2.0), "core's id order is not a change");
        assert_eq!(done_sorts(), 0, "an unchanged snapshot is not sorted again");
        assert_eq!(rec.done.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["d01", "d00"], "done stays newest first");
    }

    #[test]
    fn a_stopped_line_names_the_person_the_device_and_the_time() {
        let by = Who { device: "d".into(), name: "Alice’s phone".into(), profile: "p1".into() };
        let line = stopped_line("Stopped", &by, Some("Alice"), 0);
        assert!(line.starts_with("Stopped by Alice on Alice’s phone, "), "{line}");
        assert!(line.ends_with("pm") || line.ends_with("am"), "12-hour clock from the guide's local time: {line}");
        let line = stopped_line("Removed", &Who { device: "d".into(), name: String::new(), profile: "main".into() }, None, 0);
        assert!(line.starts_with("Removed on a device, "), "an unnamed device and main profile: {line}");
        let w = warning("stop recording", &[Who { name: "Living room TV".into(), ..Default::default() }], &["Alice’s phone".into()]);
        assert!(w.contains("Living room TV") && w.contains("Alice’s phone") && w.contains("Everyone will see who did it"), "{w}");
        let w = warning("stop recording", &[], &[]);
        assert!(w.contains("everyone on your account"), "{w}");
    }
}
