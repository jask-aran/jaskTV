//! Recording's coordinator: one job at a time on one device, its heartbeat and takeover, the clash question
//! before a stream is taken, follow-the-growing-file for a viewer, disk and replay rules.
//!
//! Everything that needs a clock, a network, a disk or a capture thread is an input or an act of [`Coordinator::step`],
//! which is a pure state machine. The thread below starts only when the account already has a rule or a job; it reads
//! `rec` records, drives [`super::capture`] and writes the acts back. No timer, thread or request runs before.

use super::capture::{self, Capture};
use super::plan;
use super::{Airing, Clash, Device, Done, Job, Recorder, Rule, State as JobState, Who};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

const MIN: i64 = 60_000;
/// Heartbeat at most once a minute; silent for 90 s means the next device may take over.
const HEARTBEAT: i64 = MIN;
const STALE: i64 = 90_000;
const SOON: i64 = 5 * MIN;
const NOW: i64 = MIN;
/// The low-disk warning threshold when the account has none.
const LOW_BYTES: u64 = 2_000_000_000;
/// A phone or TV with less room than this is not offered a job, as in plan.rs.
const ROOM: u64 = 8_000_000_000;
/// How long a replay may still be fetched after the programme ended, when its archive days are unknown.
const REPLAY_DAYS: i64 = 7 * 24 * 60 * MIN;
/// A replay that keeps being refused gives up after this many tries, each waiting longer than the last.
const REPLAY_TRIES: u32 = 5;
const REPLAY_BACKOFF: i64 = MIN;

/// The account's `rec|fleet`: which device is main, the fallback order, and the low-disk threshold.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Fleet {
    pub main: String,
    pub order: Vec<String>,
    pub low_bytes: u64,
}

impl Default for Fleet {
    fn default() -> Self {
        Fleet { main: String::new(), order: Vec::new(), low_bytes: LOW_BYTES }
    }
}

impl Fleet {
    fn low(&self) -> u64 { if self.low_bytes == 0 { LOW_BYTES } else { self.low_bytes } }
}

/// One file of a job, listed in the order parts were made. Two parts are two files and both are kept.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Part {
    pub job: String,
    pub index: u32,
    pub device: String,
    pub epoch: u64,
    /// Opaque id of the folder that holds this part, so a later folder change does not move its file.
    #[serde(default)]
    pub root: String,
    /// Relative name in the destination, never a whole path.
    pub file: String,
    pub bytes: u64,
    pub started: i64,
    pub ended: i64,
    pub state: PartState,
    pub why: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PartState {
    #[default]
    Going,
    Whole,
    Part,
}

/// The recorder that holds a job and its epoch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Lease {
    pub job: String,
    pub holder: String,
    pub epoch: u64,
    pub until: Option<i64>,
}

/// What became of a job, with all its files in order. This is what `rec|done|<job>` holds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Finished {
    pub job: String,
    pub title: String,
    pub episode: Option<String>,
    pub at: i64,
    pub end: i64,
    pub device: String,
    pub state: JobState,
    pub why: Option<String>,
    pub by: Who,
    pub parts: Vec<Part>,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    #[default]
    Planned,
    Waiting,
    Recording,
    Replay,
    Done,
}

/// The live state of one job on this device, including what is known of other devices' parts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Run {
    pub job: String,
    pub at: i64,
    pub end: i64,
    pub status: Status,
    pub parts: Vec<Part>,
    pub bytes: u64,
    pub why: Option<String>,
    pub by: Option<Who>,
    /// Local capture epoch while a capture on this device is running or stopping.
    pub capture_epoch: Option<u64>,
    /// When this device last wrote a heartbeat (its own clock, ms).
    pub beat: i64,
    /// When this device last received a lease or heartbeat for this job (its own clock, ms).
    pub seen: i64,
    pub asked_soon: Vec<String>,
    pub asked_now: Vec<String>,
    /// Per viewer, when their clash question has had its response time and a stop may be issued.
    #[serde(default)]
    pub ask_deadline: BTreeMap<String, i64>,
    pub choice: Option<Answer>,
    pub choice_by: Option<Who>,
    pub choice_at: i64,
    pub released: Vec<String>,
    pub followed: Vec<String>,
    pub warned: bool,
    pub replay: bool,
    pub stop_at: i64,
    pub stopped: bool,
    /// An overrule arrived while the old capture was still stopping; start a new part when it has ended.
    pub pending_restart: bool,
    /// Replays waiting to try again, and how many refusals they have had in a row.
    #[serde(default)]
    pub replay_at: i64,
    #[serde(default)]
    pub replay_tries: u32,
    /// Devices told to release whose stop has not been confirmed yet, and failed ones' next try.
    #[serde(default)]
    pub releasing: BTreeSet<String>,
    #[serde(default)]
    pub retry_release: BTreeMap<String, i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Answer {
    Keep,
    Record,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Control {
    Stop,
    /// Overrule the previous stop or keep watching: the latest action wins.
    Overrule,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopWhy {
    Window,
    Stopped,
    Overruled,
    Disk,
    Removed,
}

/// A device that has the login open for playback or preview.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Viewer {
    pub who: Who,
    /// Empty when the device's row didn't say which channel; such a viewer always conflicts.
    pub source: String,
    pub stream: String,
    /// The exact playing key the device holds, as `/api/logins/stop` needs it; empty for an older row.
    #[serde(default)]
    pub key: String,
}

/// How a capture ended, without any address or path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    Done,
    /// A clean end with the duration of the HLS parts written, in milliseconds.
    DoneWithDuration(i64),
    Asked,
    Incomplete,
    Full,
    Lost,
    Refused,
    /// The provider refused for good before anything was recorded (a bad login or a gone item).
    Denied,
}

/// A clash question put to this device; the app shows it and answers with [`Input::Answer`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AskNote {
    pub job: String,
    pub title: String,
    pub round: String,
    pub at: i64,
}

/// Everything the machine may hear. Times are this device's own milliseconds; another device's `at` is never
/// used for a deadline.
#[derive(Clone, Debug)]
pub enum Input {
    Rules { rules: Vec<Rule>, airings: Vec<Airing>, done: Vec<Done> },
    Jobs(Vec<Job>),
    Fleet(Fleet),
    Devices(Vec<Recorder>),
    /// Source (playlist id) to provider login key (`provider::source_key`).
    Logins(Vec<(String, String)>),
    Use { login: String, allowed: usize, viewers: Vec<Viewer>, in_use: usize, counted: Option<usize> },
    Watch { device: String, source: String, stream: String },
    Ask { job: String, title: String, round: Clash, at: i64 },
    Answer { job: String, device: String, choice: Answer, by: Who },
    Follow { job: String, device: String },
    Control { job: String, action: Control, by: Who },
    Heartbeat { lease: Lease, at: i64, parts: Vec<Part>, bytes: u64 },
    Lease(Lease),
    Part(Part),
    Done(Finished),
    Progress { job: String, epoch: u64, bytes: u64 },
    Ended { job: String, device: String, epoch: u64, root: String, ending: Ending, files: Vec<(String, u64)>, bytes: u64, why: Option<String> },
    Disk { free: Option<u64> },
    Recovered { job: String, device: String, lease: Option<Lease>, parts: Vec<Part> },
    /// A release this device started finished: `ok` only when the other side positively confirmed it.
    Released { job: String, device: String, key: String, ok: bool },
    /// The authoritative login accounting refused to reserve a stream for this capture.
    CaptureRefused { job: String, epoch: u64 },
    /// A replay's saved retry state, from `rec|retry|<job>`.
    Retry { job: String, tries: u32, at: i64 },
    /// A stale record (an old ask or follow for a finished job) to remove from the account.
    Purge { key: String },
    Wake,
}

/// What the coordinator asks the runner to do. No act contains a URL, login or local path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    Save { key: String, value: Value },
    Claim { lease: Lease, until: i64 },
    Heartbeat { lease: Lease, at: i64, parts: Vec<Part>, bytes: u64 },
    Start { job: Job, device: String, epoch: u64, replay: bool },
    Stop { job: String, epoch: u64, why: StopWhy },
    Ask { job: String, to: Vec<String>, round: Clash, title: String, at: i64 },
    Release { job: String, device: String, key: String, by: Who },
    Follow { job: String, device: String },
    Warn { job: String, free: u64, low: u64 },
    Part(Part),
    Done(Finished),
    Control { job: String, action: Control, holder: Option<String>, by: Who },
    Unmark { job: String },
    /// Let go the login capacity reserved for this capture when it really closed.
    Free { job: String, epoch: u64 },
    Remove { key: String },
}

/// One who stopped, kept or overruled a job, kept in the history line.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct History {
    pub job: String,
    pub at: i64,
    pub action: String,
    pub by: Who,
}

struct LoginState {
    allowed: usize,
    viewers: Vec<Viewer>,
    /// Other devices' rows, reservations and streams still counted by the provider, plus provider count.
    in_use: usize,
    counted: Option<usize>,
    /// Whether this login's table has arrived since startup and since its last confirmed release.
    loaded: bool,
}

impl Default for LoginState {
    fn default() -> Self {
        LoginState { allowed: 1, viewers: Vec::new(), in_use: 0, counted: None, loaded: false }
    }
}

/// The pure coordinator. One per device; `me` is its device id.
pub struct Coordinator {
    me: String,
    fleet: Fleet,
    devices: Vec<Recorder>,
    rules: Vec<Rule>,
    airings: Vec<Airing>,
    plan_done: Vec<Done>,
    explicit_jobs: BTreeMap<String, Job>,
    jobs: BTreeMap<String, Job>,
    /// Every job seen for this coordinator, so an overrule still finds one the planner has just cancelled.
    known_jobs: BTreeMap<String, Job>,
    asks: BTreeMap<String, AskNote>,
    following: Vec<String>,
    runs: BTreeMap<String, Run>,
    leases: BTreeMap<String, Lease>,
    max_epoch: BTreeMap<String, u64>,
    logins: BTreeMap<String, LoginState>,
    sources: BTreeMap<String, String>,
    /// Internal planner blocks from a stop (Whole so the same episode isn't tried again) and misses (Part/Missed
    /// so the planner may choose a later airing).
    internal_done: Vec<Done>,
    finished: BTreeMap<String, Finished>,
    /// Jobs kept planned despite an old done record: a queued replay or an overrule until the new run finishes.
    pinned: BTreeMap<String, Job>,
    /// Old done records ignored until the overruled or replayed run produces its own result.
    ignore_done: BTreeSet<String>,
    history: Vec<History>,
    disk_free: Option<u64>,
    /// Last accepted heartbeat and lease identity for each job, so a replayed snapshot does not refresh liveness.
    beats: BTreeMap<String, (String, u64, i64, u64)>,
    leases_seen: BTreeMap<String, (String, u64, Option<i64>)>,
}

impl Coordinator {
    pub fn new(me: &str) -> Self {
        Coordinator {
            me: me.to_string(),
            fleet: Fleet::default(),
            devices: Vec::new(),
            rules: Vec::new(),
            airings: Vec::new(),
            plan_done: Vec::new(),
            explicit_jobs: BTreeMap::new(),
            jobs: BTreeMap::new(),
            known_jobs: BTreeMap::new(),
            asks: BTreeMap::new(),
            following: Vec::new(),
            runs: BTreeMap::new(),
            leases: BTreeMap::new(),
            max_epoch: BTreeMap::new(),
            logins: BTreeMap::new(),
            sources: BTreeMap::new(),
            internal_done: Vec::new(),
            finished: BTreeMap::new(),
            pinned: BTreeMap::new(),
            ignore_done: BTreeSet::new(),
            history: Vec::new(),
            disk_free: None,
            beats: BTreeMap::new(),
            leases_seen: BTreeMap::new(),
        }
    }

    pub fn run(&self, job: &str) -> Option<&Run> { self.runs.get(job) }
    pub fn runs(&self) -> &BTreeMap<String, Run> { &self.runs }
    pub fn finished(&self) -> &BTreeMap<String, Finished> { &self.finished }
    pub fn history(&self) -> &[History] { &self.history }
    pub fn asks(&self) -> &BTreeMap<String, AskNote> { &self.asks }
    pub fn following(&self) -> &[String] { &self.following }
    /// Whether a confirmed release left a login's occupancy stale, so the runner should read it before starting.
    pub fn needs_use(&self) -> bool {
        self.logins.values().any(|l| !l.loaded)
    }

    pub fn has_work(&self) -> bool {
        !self.rules.is_empty() || !self.explicit_jobs.is_empty() || !self.jobs.is_empty()
            || self.runs.values().any(|r| r.capture_epoch.is_some() || r.status == Status::Replay)
    }

    /// Whether a job is near enough that the provider's login table is worth asking.
    pub fn near_stream(&self, now: i64) -> bool {
        self.jobs.iter().any(|(id, j)| {
            let Some(run) = self.runs.get(id) else { return true };
            if run.status == Status::Done {
                return false;
            }
            if run.status == Status::Replay && run.replay {
                return now <= j.end.saturating_add(REPLAY_DAYS);
            }
            now >= j.from.saturating_sub(SOON) && now <= j.until.saturating_add(SOON)
        })
    }

    /// The one wake point the runner needs: the nearest time an act may be due, or None when nothing is timed.
    pub fn next_wake(&self, now: i64) -> Option<i64> {
        let mut next: Option<i64> = None;
        let mut at = |t: i64| {
            if t > now {
                next = Some(next.map_or(t, |n| n.min(t)));
            }
        };
        for (id, run) in &self.runs {
            let Some(job) = self.jobs.get(id) else { continue };
            if run.status == Status::Done {
                continue;
            }
            if run.status == Status::Replay {
                if !run.replay {
                    continue;
                }
                if run.replay_at > now {
                    at(run.replay_at);
                } else {
                    at(job.end);
                    // A replay waiting on a login after the programme is rechecked every minute until its archive expires.
                    if now >= job.end {
                        at(now.saturating_add(MIN));
                    }
                }
                at(job.end.saturating_add(REPLAY_DAYS));
                continue;
            }
            if run.capture_epoch.is_some() || self.leases.get(id).is_some_and(|l| l.holder == self.me) {
                if run.beat > 0 {
                    at(run.beat.saturating_add(HEARTBEAT));
                }
                if run.stop_at > 0 {
                    at(run.stop_at);
                }
            }
            // Another holder's silence is judged locally; check again STALE after its last word.
            if run.seen > 0 {
                at(run.seen.saturating_add(STALE));
            }
            at(job.from.saturating_sub(SOON));
            at(job.from.saturating_sub(NOW));
            at(job.from);
            at(job.from.saturating_add(STALE));
            at(job.until);
        }
        next
    }

    pub fn step(&mut self, now: i64, inputs: &[Input]) -> Vec<Act> {
        let mut acts = Vec::new();
        self.apply(now, inputs, &mut acts);
        self.advance(now, &mut acts);
        acts
    }

    /// Applies what the machine heard without advancing time, so the runner can load login occupancy before a due job starts.
    pub fn apply(&mut self, now: i64, inputs: &[Input], acts: &mut Vec<Act>) {
        for input in inputs {
            match input {
                Input::Rules { rules, airings, done } => {
                    self.rules = rules.clone();
                    self.airings = airings.clone();
                    self.plan_done = done.clone();
                    self.recompute(now);
                }
                Input::Jobs(jobs) => {
                    self.explicit_jobs = jobs.iter().map(|j| (j.id.clone(), j.clone())).collect();
                    self.recompute(now);
                }
                Input::Fleet(f) => {
                    self.fleet = f.clone();
                }
                Input::Devices(d) => {
                    self.devices = d.clone();
                }
                Input::Logins(map) => {
                    for (source, login) in map {
                        self.sources.insert(source.clone(), login.clone());
                    }
                }
                Input::Use { login, allowed, viewers, in_use, counted } => {
                    self.logins.insert(login.clone(), LoginState { allowed: (*allowed).max(1), viewers: viewers.clone(), in_use: *in_use, counted: *counted, loaded: true });
                }
                Input::Ask { job, title, round, at } => {
                    let active = self.jobs.contains_key(job)
                        && self.runs.get(job).is_none_or(|r| r.status != Status::Done && !(r.status == Status::Replay && r.replay));
                    if active {
                        let round = match *round {
                            Clash::Soon => "soon",
                            Clash::Now => "now",
                        };
                        self.asks.insert(job.clone(), AskNote { job: job.clone(), title: title.clone(), round: round.into(), at: *at });
                    } else {
                        self.asks.remove(job);
                        acts.push(Act::Remove { key: format!("ask|{job}|{}", self.me) });
                    }
                }
                Input::Follow { job, device } => {
                    let active = self.jobs.contains_key(job)
                        && self.runs.get(job).is_some_and(|r| r.capture_epoch.is_some() && r.status == Status::Recording);
                    if active {
                        if !self.following.iter().any(|x| x == job) {
                            self.following.push(job.clone());
                        }
                    } else {
                        self.following.retain(|x| x != job);
                        acts.push(Act::Remove { key: format!("follow|{job}|{}", device) });
                    }
                }
                Input::Watch { .. } => {
                    // Playback handoff to the growing file is not wired yet, so a same-channel watcher stays a blocker
                    // and is asked and released like any other before the recording opens its provider stream.
                }
                Input::Answer { job, device, choice, by } => {
                    self.on_answer(now, job, device, *choice, by, acts);
                }
                Input::Control { job, action, by } => {
                    self.on_control(now, job, *action, by, acts);
                }
                Input::Heartbeat { lease, at, parts, bytes } => {
                    self.on_lease(now, lease, Some((at, parts, *bytes)), acts);
                }
                Input::Lease(lease) => {
                    self.on_lease(now, lease, None, acts);
                }
                Input::Part(part) => {
                    if let Some(run) = self.runs.get_mut(&part.job) {
                        push_part(&mut run.parts, part.clone());
                        run.bytes = run.parts.iter().map(|p| p.bytes).sum();
                    }
                    if let Some(fin) = self.finished.get_mut(&part.job) {
                        let before = fin.parts.len();
                        push_part(&mut fin.parts, part.clone());
                        if fin.parts.len() != before {
                            fin.bytes = fin.parts.iter().map(|p| p.bytes).sum::<u64>().max(fin.bytes);
                            acts.push(Act::Done(fin.clone()));
                        }
                    }
                }
                Input::Done(done) => {
                    self.on_done(now, done, acts);
                }
                Input::Progress { job, epoch, bytes } => {
                    if let Some(run) = self.runs.get_mut(job) {
                        if run.capture_epoch == Some(*epoch) {
                            if let Some(p) = run.parts.iter_mut().find(|p| p.state == PartState::Going && p.epoch == *epoch && p.device == self.me) {
                                p.bytes = *bytes;
                            }
                            run.bytes = run.parts.iter().map(|p| p.bytes).sum();
                        }
                    }
                }
                Input::Ended { job, device, epoch, root, ending, files, bytes, why } => {
                    self.on_ended(now, job, device, *epoch, root, *ending, files, *bytes, why.as_deref(), acts);
                }
                Input::Disk { free } => {
                    self.disk_free = *free;
                }
                Input::Recovered { job, device, lease, parts } => {
                    let known = self.jobs.get(job).cloned().or_else(|| self.known_jobs.get(job).cloned());
                    let window = known.as_ref().is_some_and(|j| now >= j.from && now < j.until);
                    if !window {
                        // Past its window or no longer planned: keep what was written as a finished part and clear the marker.
                        let existing = self.finished.get(job).cloned();
                        let mut f = if let Some(old) = existing.clone() {
                            old
                        } else {
                            let j = known.clone().unwrap_or_default();
                            let state = if parts.is_empty() { JobState::Missed } else { JobState::Part };
                            Finished {
                                job: job.clone(),
                                title: j.title.clone(),
                                episode: j.episode.clone(),
                                at: j.at,
                                end: j.end,
                                device: device.clone(),
                                state,
                                why: Some("restart".into()),
                                by: self.rule_by(&j),
                                ..Default::default()
                            }
                        };
                        for p in parts {
                            push_part(&mut f.parts, p.clone());
                        }
                        f.bytes = f.parts.iter().map(|p| p.bytes).sum();
                        if existing.is_none() {
                            f.state = if f.parts.is_empty() { JobState::Missed } else { JobState::Part };
                            f.why = Some("restart".into());
                        } else if existing.as_ref().is_some_and(|e| e.state == JobState::Missed) && !f.parts.is_empty() {
                            f.state = JobState::Part;
                            f.why = Some("restart".into());
                        }
                        if let Some(run) = self.runs.get_mut(job) {
                            for p in parts {
                                push_part(&mut run.parts, p.clone());
                            }
                            run.bytes = run.parts.iter().map(|p| p.bytes).sum();
                            run.status = Status::Done;
                            run.capture_epoch = None;
                            run.why = f.why.clone();
                            run.by = Some(f.by.clone());
                        }
                        self.finished.insert(job.clone(), f.clone());
                        if !f.parts.is_empty() || known.is_some() {
                            acts.push(Act::Done(f));
                        }
                        acts.push(Act::Unmark { job: job.clone() });
                        continue;
                    }
                    let mut r = self.runs.remove(job).unwrap_or_default();
                    r.job = job.clone();
                    for p in parts {
                        push_part(&mut r.parts, p.clone());
                    }
                    r.bytes = r.parts.iter().map(|p| p.bytes).sum();
                    let mine_lease = lease.as_ref().filter(|l| l.holder == self.me).cloned();
                    if let Some(l) = lease {
                        self.runs.insert(job.clone(), r);
                        self.on_lease(now, l, None, acts);
                    } else {
                        self.runs.insert(job.clone(), r);
                    }
                    if device == &self.me && !self.runs.get(job).is_some_and(|r| r.capture_epoch.is_some()) {
                        if let Some(old) = mine_lease {
                            // A restarted capture claims a fresh epoch and starts a new part, keeping the old one.
                            let epoch = self.next_epoch(job);
                            let l = Lease { job: job.clone(), holder: self.me.clone(), epoch, until: old.until };
                            self.leases.insert(job.clone(), l.clone());
                            if let Some(run) = self.runs.get_mut(job) {
                                run.status = Status::Planned;
                                run.stopped = false;
                                run.beat = now;
                                run.seen = now;
                                run.capture_epoch = None;
                            }
                            acts.push(Act::Claim { lease: l.clone(), until: old.until.unwrap_or(0) });
                            let parts = self.runs.get(job).map(|r| r.parts.clone()).unwrap_or_default();
                            acts.push(Act::Heartbeat { lease: l, at: now, parts, bytes: 0 });
                        } else if let Some(run) = self.runs.get_mut(job) {
                            run.status = Status::Planned;
                            run.stopped = false;
                        }
                    }
                }
                Input::Released { job, device, key: _, ok } => {
                    if let Some(run) = self.runs.get_mut(job) {
                        run.releasing.remove(device);
                        if *ok {
                            if !run.released.iter().any(|d| d == device) {
                                run.released.push(device.clone());
                            }
                            run.retry_release.remove(device);
                        } else {
                            run.retry_release.insert(device.clone(), now.saturating_add(30_000));
                        }
                    }
                    if *ok {
                        if let Some(login) = self.jobs.get(job).or_else(|| self.known_jobs.get(job)).map(|j| self.login_of(j)) {
                            if let Some(state) = self.logins.get_mut(&login) {
                                state.loaded = false;
                            }
                        }
                    }
                }
                Input::CaptureRefused { job, epoch } => {
                    if let Some(run) = self.runs.get_mut(job) {
                        if run.capture_epoch == Some(*epoch) {
                            run.capture_epoch = None;
                            run.status = Status::Waiting;
                            run.stopped = false;
                            run.why = Some("stream".into());
                            run.parts.retain(|p| !(p.device == self.me && p.epoch == *epoch && p.state == PartState::Going));
                        }
                    }
                    if let Some(login) = self.jobs.get(job).or_else(|| self.known_jobs.get(job)).map(|j| self.login_of(j)) {
                        if let Some(state) = self.logins.get_mut(&login) {
                            state.loaded = false;
                        }
                    }
                }
                Input::Retry { job, tries, at } => {
                    if let Some(run) = self.runs.get_mut(job) {
                        run.replay_tries = *tries;
                        run.replay_at = *at;
                    }
                }
                Input::Purge { key } => {
                    acts.push(Act::Remove { key: key.clone() });
                }
                Input::Wake => {}
            }
        }
        self.stop_dropped(acts);
    }

    fn recompute(&mut self, now: i64) {
        let mut all_done = self.plan_done.clone();
        all_done.extend(self.internal_done.iter().cloned());
        all_done.retain(|d| !self.ignore_done.contains(&d.job));
        let planned = if self.rules.is_empty() { Vec::new() } else { plan::jobs(&self.rules, &self.airings, &all_done, now) };
        let mut jobs: BTreeMap<String, Job> = BTreeMap::new();
        for j in planned {
            jobs.insert(j.id.clone(), j);
        }
        for (id, j) in &self.explicit_jobs {
            jobs.entry(id.clone()).or_insert_with(|| j.clone());
        }
        for (id, j) in &self.pinned {
            jobs.entry(id.clone()).or_insert_with(|| j.clone());
        }
        for (id, j) in &jobs {
            self.known_jobs.insert(id.clone(), j.clone());
        }
        self.jobs = jobs;
        let prepared: Vec<(String, Job)> = self.jobs.iter().map(|(k, j)| (k.clone(), j.clone())).collect();
        for (id, job) in prepared {
            match self.runs.get_mut(&id) {
                None => {
                    self.runs.insert(id.clone(), Run { job: id, at: job.at, end: job.end, ..Default::default() });
                }
                Some(run) => {
                    if run.job.is_empty() {
                        run.job = id.clone();
                        run.at = job.at;
                        run.end = job.end;
                    } else if run.at != job.at || run.end != job.end {
                        if run.capture_epoch.is_none() && !matches!(run.status, Status::Recording) {
                            let parts = std::mem::take(&mut run.parts);
                            let replay = matches!(run.status, Status::Replay);
                            *run = Run { job: id.clone(), at: job.at, end: job.end, parts, replay, status: if replay { Status::Replay } else { Status::Planned }, ..Default::default() };
                        } else {
                            run.at = job.at;
                            run.end = job.end;
                        }
                    }
                    if run.capture_epoch.is_some() && !run.replay && run.stop_at != job.until {
                        run.stop_at = job.until;
                    }
                }
            }
        }
    }

    fn login_of(&self, job: &Job) -> String {
        self.sources.get(&job.source).cloned().unwrap_or_else(|| job.source.clone())
    }

    fn uses_stream(job: &Job) -> bool {
        !job.source.is_empty() && !job.stream.is_empty()
            && !job.source.starts_with("own:")
            && !job.source.starts_with("tor|")
            && !job.source.starts_with("add|")
            && !job.source.starts_with("jf-")
            && !job.source.starts_with("jellyfin")
            && !job.stream.starts_with("tor|")
            && !job.stream.starts_with("add|")
            && !job.stream.starts_with("own:")
    }

    fn can_take(&self, id: &str) -> bool {
        match self.devices.iter().find(|d| d.id == id) {
            None => true,
            Some(d) => d.able && !(d.kind == Device::Tv && !d.folder) && !(matches!(d.kind, Device::Phone | Device::Tv) && d.free < ROOM),
        }
    }

    /// The fallback order: named device first, then main, then the fleet's order, then the rest in plan::turn order.
    fn candidates(&self, job: &Job) -> Vec<String> {
        let mut order: Vec<String> = Vec::new();
        let mut add = |id: &str| {
            if !id.is_empty() && !order.iter().any(|x| x == id) && self.can_take(id) {
                order.push(id.to_string());
            }
        };
        if let Some(to) = job.to.as_deref() {
            add(to);
        }
        let main_id = if !self.fleet.main.is_empty() {
            Some(self.fleet.main.clone())
        } else {
            self.devices.iter().find(|d| d.main).map(|d| d.id.clone())
        };
        if let Some(id) = main_id {
            add(&id);
        }
        for id in &self.fleet.order {
            add(id);
        }
        let adjusted: Vec<Recorder> = self.devices.iter().map(|d| Recorder { main: d.main || d.id == self.fleet.main, ..d.clone() }).collect();
        for id in plan::turn(&adjusted, job) {
            add(&id);
        }
        order
    }

    /// Equal-epoch tie break: the shared fleet's main and order, then the device id, the same on every device.
    fn holder_wins(&self, _job: &Job, a: &str, b: &str) -> bool {
        if a == b {
            return true;
        }
        let pos = |id: &str| -> usize {
            if !self.fleet.main.is_empty() && id == self.fleet.main {
                0
            } else {
                self.fleet.order.iter().position(|x| x == id).map(|i| i + 1).unwrap_or(usize::MAX)
            }
        };
        match pos(a).cmp(&pos(b)) {
            std::cmp::Ordering::Less => true,
            std::cmp::Ordering::Greater => false,
            std::cmp::Ordering::Equal => a < b,
        }
    }

    fn rule_by(&self, job: &Job) -> Who {
        self.rules.iter().find(|r| r.id == job.rule).map(|r| r.by.clone()).unwrap_or_default()
    }

    fn blockers_with(&self, job: &Job, released: &[String]) -> Vec<Viewer> {
        let login = self.login_of(job);
        let Some(state) = self.logins.get(&login) else { return Vec::new() };
        // No growing-file handoff exists yet, so a viewer on the recorded channel is a blocker like any other:
        // asked and released before the recorder opens its stream, never a second upstream with its own.
        state
            .viewers
            .iter()
            .filter(|v| !released.contains(&v.who.device))
            .cloned()
            .collect()
    }

    fn conflict_with(&self, job: &Job, released: &[String]) -> bool {
        if !Self::uses_stream(job) {
            return false;
        }
        let blockers = self.blockers_with(job, released);
        let login = self.login_of(job);
        let allowed = self.logins.get(&login).map_or(1, |l| l.allowed.max(1));
        self.occupied_on(&login, &job.id) >= allowed || (!blockers.is_empty() && blockers.len() + self.recordings_on(&login, &job.id) >= allowed)
    }

    /// Local and remote recordings holding a stream on `login`, other than `except`.
    fn recordings_on(&self, login: &str, except: &str) -> usize {
        let mut jobs: BTreeSet<String> = BTreeSet::new();
        for (id, r) in &self.runs {
            if id.as_str() != except && r.capture_epoch.is_some() && r.status != Status::Done
                && self.jobs.get(id).is_some_and(|j| self.login_of(j) == login) {
                jobs.insert(id.clone());
            }
        }
        for (id, lease) in &self.leases {
            if id.as_str() == except || lease.holder.is_empty() || lease.holder == self.me { continue; }
            if self.jobs.get(id).is_some_and(|j| self.login_of(j) == login)
                && !self.runs.get(id).is_some_and(|r| r.status == Status::Done) {
                jobs.insert(id.clone());
            }
        }
        jobs.len()
    }

    /// Streams in use on `login`: this core's recordings, other devices' rows, reservations, streams still being released
    /// by the provider, and the provider's fresh count, whichever is larger.
    fn occupied_on(&self, login: &str, except: &str) -> usize {
        let recordings = self.recordings_on(login, except);
        match self.logins.get(login) {
            None => recordings,
            Some(l) => (l.in_use.max(l.viewers.len()) + recordings).max(l.counted.unwrap_or(0)),
        }
    }

    /// Whether this device may open a paid capture on `login` now: fresh occupancy loaded, no unreleased blocker, room.
    fn can_open(&self, job: &Job, released: &[String]) -> bool {
        if !Self::uses_stream(job) {
            return true;
        }
        let login = self.login_of(job);
        let Some(l) = self.logins.get(&login) else { return false };
        if !l.loaded {
            return false;
        }
        let allowed = l.allowed.max(1);
        self.blockers_with(job, released).is_empty() && self.occupied_on(&login, &job.id) < allowed
    }

    fn ask_targets_with(&self, job: &Job, released: &[String]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for v in self.blockers_with(job, released) {
            if !v.who.device.is_empty() && !out.contains(&v.who.device) {
                out.push(v.who.device.clone());
            }
        }
        out
    }

    /// Tells each still-blocking device to let go of the key it really plays. A device counts as released only when
    /// its stop has been positively confirmed, and the login occupancy is re-read before opening a stream.
    fn release_blockers(&mut self, now: i64, job: &Job, by: &Who, answered: Option<&str>, acts: &mut Vec<Act>) {
        let already = self.runs.get(&job.id).map(|r| r.released.clone()).unwrap_or_default();
        let blockers = self.blockers_with(job, &already);
        let Some(run) = self.runs.get_mut(&job.id) else { return };
        for v in blockers {
            let d = &v.who.device;
            if d.is_empty() || run.released.contains(d) || run.releasing.contains(d) {
                continue;
            }
            if answered != Some(d.as_str()) {
                let due = *run.ask_deadline.entry(d.clone()).or_insert_with(|| now.saturating_add(NOW));
                if now < due {
                    continue;
                }
            }
            if run.retry_release.get(d).is_some_and(|at| now < *at) {
                continue;
            }
            let key = if !v.key.is_empty() {
                v.key.clone()
            } else if !v.source.is_empty() && !v.stream.is_empty() {
                format!("live|{}|{}", v.source, v.stream)
            } else {
                stream_key(job)
            };
            run.releasing.insert(d.clone());
            run.retry_release.remove(d);
            acts.push(Act::Release { job: job.id.clone(), device: d.clone(), key, by: by.clone() });
        }
    }

    fn save_act(now: i64, me: &str, job: &str, action: &str, by: &Who, acts: &mut Vec<Act>) {
        let value = json!({ "job": job, "action": action, "by": by, "at": now, "origin": me });
        acts.push(Act::Save { key: format!("act|{now}-{job}-{action}"), value });
    }

    /// Removes this device's stale ask from the account when the question is answered or no longer applies.
    fn drop_ask_record(&mut self, job: &str, device: &str, acts: &mut Vec<Act>) {
        let mut targets: Vec<String> = Vec::new();
        if self.asks.remove(job).is_some() {
            targets.push(self.me.clone());
        }
        let listed = !device.is_empty()
            && self.runs.get(job).is_some_and(|r| r.asked_soon.contains(&device.to_string()) || r.asked_now.contains(&device.to_string()));
        if !device.is_empty() && (listed || device == self.me) {
            targets.push(device.to_string());
        }
        targets.sort();
        targets.dedup();
        for d in targets {
            if !d.is_empty() {
                acts.push(Act::Remove { key: format!("ask|{job}|{d}") });
            }
        }
    }

    /// Clears every ask card and record for a job that has started, ended or been cancelled.
    fn remove_asks(&mut self, job: &str, mut extra: Vec<String>, acts: &mut Vec<Act>) {
        let mut targets: Vec<String> = Vec::new();
        if self.asks.remove(job).is_some() {
            targets.push(self.me.clone());
        }
        if let Some(run) = self.runs.get_mut(job) {
            targets.extend(run.asked_soon.drain(..));
            targets.extend(run.asked_now.drain(..));
        }
        targets.extend(extra.drain(..));
        targets.sort();
        targets.dedup();
        for d in targets {
            if !d.is_empty() {
                acts.push(Act::Remove { key: format!("ask|{job}|{d}") });
            }
        }
    }

    fn on_answer(&mut self, now: i64, job_id: &str, device: &str, choice: Answer, by: &Who, acts: &mut Vec<Act>) {
        let Some(job) = self.jobs.get(job_id).cloned() else {
            self.drop_ask_record(job_id, device, acts);
            return;
        };
        let mut fixed = by.clone();
        if fixed.device.is_empty() && !device.is_empty() {
            fixed.device = device.to_string();
        }
        let now_round = now >= job.from.saturating_sub(NOW);
        let eligible = match self.runs.get_mut(job_id) {
            None => false,
            Some(run) if run.status == Status::Done || run.capture_epoch.is_some() => false,
            Some(run) => {
                run.choice = Some(choice);
                run.choice_by = Some(fixed.clone());
                run.choice_at = now;
                true
            }
        };
        if !eligible {
            self.drop_ask_record(job_id, &fixed.device, acts);
            return;
        }
        if !now_round {
            self.drop_ask_record(job_id, &fixed.device, acts);
            return;
        }
        match choice {
            Answer::Keep => {
                Self::save_act(now, &self.me, job_id, "keep", &fixed, acts);
                self.cancel_airing(now, &job, fixed, "kept watching", true, false, acts);
            }
            Answer::Record => {
                Self::save_act(now, &self.me, job_id, "record", &fixed, acts);
                self.drop_ask_record(job_id, &fixed.device, acts);
                self.release_blockers(now, &job, &fixed, Some(fixed.device.as_str()), acts);
            }
        }
    }

    /// Cancel this airing. `try_next`: the planner looks for another airing, else a replay is queued if the channel
    /// archives it. `hard`: a stop also blocks later airings of the same episode (a series keeps other episodes).
    fn cancel_airing(&mut self, now: i64, job: &Job, by: Who, why: &str, try_next: bool, hard: bool, acts: &mut Vec<Act>) {
        self.known_jobs.insert(job.id.clone(), job.clone());
        if let Some(run) = self.runs.get_mut(&job.id) {
            run.status = Status::Done;
            run.why = Some(why.to_string());
            run.by = Some(by.clone());
            run.replay = false;
        }
        let done_state = if hard { JobState::Whole } else { JobState::Missed };
        self.internal_done.push(Done {
            job: job.id.clone(),
            title: job.title.clone(),
            episode: job.episode.clone(),
            at: job.at,
            end: job.end,
            state: done_state,
            why: Some(why.to_string()),
            by: by.clone(),
            ..Default::default()
        });
        let before = self.jobs.get(&job.id).map(|j| (j.at, j.from));
        self.recompute(now);
        let next_airing = self.jobs.get(&job.id).is_some_and(|j| before.is_none_or(|(at, from)| j.at != at || j.from != from));
        if try_next && !hard && job.archive && !next_airing {
            // Queue the replay without writing a done record that would hide and unschedule the pending job.
            self.internal_done.retain(|d| !(d.job == job.id && d.at == job.at));
            self.pinned.insert(job.id.clone(), job.clone());
            self.ignore_done.insert(job.id.clone());
            self.recompute(now);
            let mut run = self.runs.remove(&job.id).unwrap_or_default();
            run.job = job.id.clone();
            run.at = job.at;
            run.end = job.end;
            run.status = Status::Replay;
            run.replay = true;
            run.replay_at = job.end;
            run.replay_tries = 0;
            run.stopped = false;
            run.why = Some(why.to_string());
            run.by = Some(by);
            run.choice = None;
            run.capture_epoch = None;
            run.beat = 0;
            self.runs.insert(job.id.clone(), run);
            self.remove_asks(&job.id, Vec::new(), acts);
            return;
        }
        let missed = self.runs.get(&job.id).map(|r| r.parts.clone()).unwrap_or_default();
        let finished = Finished {
            job: job.id.clone(),
            title: job.title.clone(),
            episode: job.episode.clone(),
            at: job.at,
            end: job.end,
            device: self.me.clone(),
            state: if missed.is_empty() { JobState::Missed } else { JobState::Part },
            why: Some(why.to_string()),
            by: by.clone(),
            parts: missed.clone(),
            bytes: missed.iter().map(|p| p.bytes).sum(),
        };
        self.finished.insert(job.id.clone(), finished.clone());
        acts.push(Act::Done(finished));
        self.pinned.remove(&job.id);
        self.ignore_done.remove(&job.id);
        self.remove_asks(&job.id, Vec::new(), acts);
        self.following.retain(|x| x != &job.id);
    }

    fn on_control(&mut self, now: i64, job_id: &str, action: Control, by: &Who, acts: &mut Vec<Act>) {
        let Some(job) = self.jobs.get(job_id).cloned().or_else(|| self.known_jobs.get(job_id).cloned()) else { return };
        self.history.push(History { job: job_id.to_string(), at: now, action: format!("{action:?}").to_lowercase(), by: by.clone() });
        Self::save_act(now, &self.me, job_id, &format!("{action:?}").to_lowercase(), by, acts);
        let holder = self.leases.get(job_id).map(|l| l.holder.clone());
        acts.push(Act::Control { job: job_id.to_string(), action, holder, by: by.clone() });
        match action {
            Control::Stop => {
                if let Some(run) = self.runs.get_mut(job_id) {
                    run.by = Some(by.clone());
                    run.why = Some("stopped".into());
                    run.stopped = true;
                    run.choice = Some(Answer::Keep);
                    if let Some(epoch) = run.capture_epoch {
                        acts.push(Act::Stop { job: job_id.to_string(), epoch, why: StopWhy::Stopped });
                        return;
                    }
                    if run.replay || run.replay_tries > 0 {
                        run.replay = false;
                        run.replay_tries = 0;
                        acts.push(Act::Remove { key: format!("retry|{job_id}") });
                    }
                }
                self.cancel_airing(now, &job, by.clone(), "stopped", false, true, acts);
            }
            Control::Overrule => {
                self.internal_done.retain(|d| d.job != job_id);
                self.plan_done.retain(|d| d.job != job_id);
                let was_replay = self.runs.get(job_id).is_some_and(|r| r.replay);
                let stopping = self.runs.get(job_id).is_some_and(|r| r.capture_epoch.is_some());
                let needs_claim = self.runs.get(job_id).is_some_and(|r| r.capture_epoch.is_none());
                if let Some(run) = self.runs.get_mut(job_id) {
                    run.status = if was_replay { Status::Replay } else { Status::Planned };
                    run.replay = was_replay;
                    run.stopped = false;
                    run.why = None;
                    run.by = None;
                    run.choice = Some(Answer::Record);
                    run.choice_by = Some(by.clone());
                    run.choice_at = now;
                    run.released.clear();
                    run.releasing.clear();
                    run.retry_release.clear();
                    if stopping {
                        run.pending_restart = true;
                    }
                }
                self.ignore_done.insert(job_id.to_string());
                self.finished.remove(job_id);
                if now < job.until || was_replay {
                    self.pinned.insert(job_id.to_string(), job.clone());
                    self.known_jobs.insert(job_id.to_string(), job.clone());
                }
                // Clear the old done record so it cannot hide the restarted job or come back as a finished miss.
                acts.push(Act::Remove { key: format!("done|{job_id}") });
                self.recompute(now);
                if needs_claim && !was_replay && now >= job.from && now < job.until {
                    let epoch = self.next_epoch(job_id);
                    let lease = Lease { job: job_id.to_string(), holder: self.me.clone(), epoch, until: Some(job.until) };
                    self.leases.insert(job_id.to_string(), lease.clone());
                    if let Some(run) = self.runs.get_mut(job_id) {
                        run.at = job.at;
                        run.end = job.end;
                        run.beat = now;
                        run.seen = now;
                        run.status = Status::Planned;
                    }
                    acts.push(Act::Claim { lease: lease.clone(), until: job.until });
                    let parts = self.runs.get(job_id).map(|r| r.parts.clone()).unwrap_or_default();
                    acts.push(Act::Heartbeat { lease, at: now, parts, bytes: 0 });
                }
                let by = by.clone();
                self.release_blockers(now, &job, &by, None, acts);
            }
        }
    }

    fn on_lease(&mut self, now: i64, lease: &Lease, extra: Option<(&i64, &Vec<Part>, u64)>, acts: &mut Vec<Act>) {
        if lease.job.is_empty() || lease.holder.is_empty() {
            return;
        }
        let job = self.jobs.get(&lease.job).cloned();
        let mut accept = true;
        let mut cur_holder = String::new();
        if let Some(cur) = self.leases.get(&lease.job) {
            cur_holder = cur.holder.clone();
            if lease.epoch < cur.epoch {
                accept = false;
            } else if lease.epoch == cur.epoch && lease.holder != cur.holder {
                let wins = job.as_ref().map_or(lease.holder < cur.holder, |j| self.holder_wins(j, &lease.holder, &cur.holder));
                accept = wins;
            }
        }
        if accept {
            self.leases.insert(lease.job.clone(), lease.clone());
            let max = self.max_epoch.entry(lease.job.clone()).or_insert(0);
            *max = (*max).max(lease.epoch);
        }
        // Only a changed heartbeat or lease from the holder counts as life: a snapshot replayed because some other
        // record changed must not keep a dead recorder looking alive.
        let fresh = match extra {
            Some((at, _, bytes)) => {
                let key = (lease.holder.clone(), lease.epoch, *at, bytes);
                let new = self.beats.get(&lease.job) != Some(&key)
                    && self.beats.get(&lease.job).is_none_or(|(h, e, a, b)| h != &lease.holder || *e != lease.epoch || *a < *at || (*a == *at && *b != bytes));
                if accept && new {
                    self.beats.insert(lease.job.clone(), key);
                }
                new
            }
            None => {
                let key = (lease.holder.clone(), lease.epoch, lease.until);
                let new = self.leases_seen.get(&lease.job) != Some(&key);
                if accept && new {
                    self.leases_seen.insert(lease.job.clone(), key);
                }
                new
            }
        };
        let local_epoch = self.runs.get(&lease.job).and_then(|r| r.capture_epoch);
        {
            let run = self.runs.entry(lease.job.clone()).or_default();
            if run.job.is_empty() {
                run.job = lease.job.clone();
            }
            if accept {
                if fresh {
                    run.seen = now;
                }
                if let Some((_, parts, bytes)) = extra {
                    for p in parts {
                        push_part(&mut run.parts, p.clone());
                    }
                    if run.capture_epoch.is_none() {
                        run.bytes = run.parts.iter().map(|p| p.bytes).sum::<u64>().max(bytes);
                    }
                }
            }
        }
        if !accept {
            return;
        }
        let win = self.leases.get(&lease.job).cloned().unwrap_or_else(|| lease.clone());
        if win.holder != self.me {
            if let Some(epoch) = local_epoch {
                let higher = win.epoch > epoch
                    || (win.epoch == epoch
                        && job.as_ref().is_some_and(|j| self.holder_wins(j, &win.holder, &self.me)));
                if higher {
                    if let Some(run) = self.runs.get_mut(&lease.job) {
                        run.status = Status::Recording;
                        run.why = Some("taken over".into());
                        if !run.stopped {
                            run.stopped = true;
                            acts.push(Act::Stop { job: lease.job.clone(), epoch, why: StopWhy::Overruled });
                        }
                    }
                }
            } else if let Some(run) = self.runs.get_mut(&lease.job) {
                if matches!(run.status, Status::Planned | Status::Waiting) {
                    run.status = Status::Recording;
                }
            }
        } else if !cur_holder.is_empty() && cur_holder != self.me {
            if let Some(run) = self.runs.get_mut(&lease.job) {
                if run.capture_epoch.is_none() && run.status == Status::Recording {
                    run.status = Status::Waiting;
                }
            }
        }
    }

    fn merge_finished(&mut self, done: &Finished) {
        let entry = self.finished.entry(done.job.clone()).or_default();
        if entry.job.is_empty() {
            *entry = done.clone();
        } else {
            for p in &done.parts {
                push_part(&mut entry.parts, p.clone());
            }
            entry.bytes = entry.parts.iter().map(|p| p.bytes).sum::<u64>().max(entry.bytes).max(done.bytes);
            if done.state == JobState::Whole {
                entry.state = JobState::Whole;
                entry.why = done.why.clone();
                entry.device = done.device.clone();
                entry.by = done.by.clone();
                if !done.title.is_empty() {
                    entry.title = done.title.clone();
                }
                if done.episode.is_some() {
                    entry.episode = done.episode.clone();
                }
            } else if entry.state == JobState::Whole {
            } else if done.state == JobState::Part {
                entry.state = JobState::Part;
            } else if entry.state == JobState::Missed {
                entry.state = done.state;
            }
        }
        if let Some(run) = self.runs.get_mut(&done.job) {
            for p in &done.parts {
                push_part(&mut run.parts, p.clone());
            }
            run.bytes = run.parts.iter().map(|p| p.bytes).sum();
        }
    }

    fn on_done(&mut self, now: i64, done: &Finished, acts: &mut Vec<Act>) {
        if self.ignore_done.contains(&done.job) && matches!(done.state, JobState::Missed | JobState::Part) {
            return;
        }
        if self.runs.get(&done.job).is_some_and(|r| r.status == Status::Replay && r.replay)
            && done.state == JobState::Missed && done.parts.is_empty()
        {
            return;
        }
        self.merge_finished(done);
        self.pinned.remove(&done.job);
        self.ignore_done.remove(&done.job);
        self.following.retain(|x| x != &done.job);
        let Some(job) = self.jobs.get(&done.job).cloned().or_else(|| self.known_jobs.get(&done.job).cloned()) else {
            if let Some(run) = self.runs.get_mut(&done.job) {
                run.status = Status::Done;
                run.why = done.why.clone();
                for p in &done.parts {
                    push_part(&mut run.parts, p.clone());
                }
                run.bytes = run.parts.iter().map(|p| p.bytes).sum();
            }
            self.remove_asks(&done.job, Vec::new(), acts);
            return;
        };
        let mut stop_local = None;
        if let Some(run) = self.runs.get_mut(&done.job) {
            for p in &done.parts {
                push_part(&mut run.parts, p.clone());
            }
            run.bytes = run.parts.iter().map(|p| p.bytes).sum::<u64>().max(done.bytes);
            if done.device != self.me {
                run.status = Status::Done;
                run.why = done.why.clone();
                run.by = Some(done.by.clone());
                if let Some(epoch) = run.capture_epoch {
                    if !run.stopped {
                        run.stopped = true;
                        stop_local = Some(epoch);
                    }
                }
            } else {
                run.status = Status::Done;
                run.why = done.why.clone();
                run.by = Some(done.by.clone());
            }
        } else {
            let mut run = Run { job: done.job.clone(), at: job.at, end: job.end, ..Default::default() };
            for p in &done.parts {
                push_part(&mut run.parts, p.clone());
            }
            run.bytes = run.parts.iter().map(|p| p.bytes).sum::<u64>().max(done.bytes);
            run.status = Status::Done;
            run.why = done.why.clone();
            run.by = Some(done.by.clone());
            self.runs.insert(done.job.clone(), run);
        }
        if let Some(epoch) = stop_local {
            acts.push(Act::Stop { job: done.job.clone(), epoch, why: StopWhy::Overruled });
        }
        self.remove_asks(&done.job, Vec::new(), acts);
        let _ = now;
    }

    #[allow(clippy::too_many_arguments)]
    fn on_ended(
        &mut self,
        now: i64,
        job_id: &str,
        device: &str,
        epoch: u64,
        root: &str,
        ending: Ending,
        files: &[(String, u64)],
        bytes: u64,
        why: Option<&str>,
        acts: &mut Vec<Act>,
    ) {
        let Some(job) = self.jobs.get(job_id).cloned().or_else(|| self.known_jobs.get(job_id).cloned()).or_else(|| self.explicit_jobs.get(job_id).cloned()) else { return };
        let is_mine = device == self.me;
        let mut run = self.runs.remove(job_id).unwrap_or_default();
        if run.job.is_empty() {
            run.job = job_id.to_string();
            run.at = job.at;
            run.end = job.end;
        }
        let started = run
            .parts
            .iter()
            .find(|p| p.device == device && p.epoch == epoch && p.state == PartState::Going)
            .map(|p| p.started)
            .unwrap_or(now);
        run.parts.retain(|p| !(p.device == device && p.epoch == epoch && p.state == PartState::Going));
        let clean = matches!(ending, Ending::Done | Ending::DoneWithDuration(_));
        let part_state = if clean { PartState::Whole } else { PartState::Part };
        let part_why = ending_why(ending, why);
        let reason = part_why.clone().or_else(|| run.why.clone());
        if files.is_empty() {
            if matches!(ending, Ending::Asked | Ending::Lost | Ending::Full | Ending::Incomplete) {
                // Nothing new arrived: no empty file is listed.
            }
        } else {
            for (file, size) in files {
                if file.is_empty() {
                    continue;
                }
                let part = Part {
                    job: job_id.to_string(),
                    index: 0,
                    device: device.to_string(),
                    epoch,
                    root: root.to_string(),
                    file: file.clone(),
                    bytes: *size,
                    started,
                    ended: now,
                    state: part_state,
                    why: part_why.clone(),
                };
                push_part(&mut run.parts, part);
            }
        }
        run.bytes = run.parts.iter().map(|p| p.bytes).sum::<u64>().max(bytes);
        let local_ended = is_mine && run.capture_epoch == Some(epoch);
        if local_ended {
            run.capture_epoch = None;
            run.stopped = false;
            acts.push(Act::Free { job: job_id.to_string(), epoch });
            if run.pending_restart {
                acts.push(Act::Unmark { job: job_id.to_string() });
                run.pending_restart = false;
                run.status = Status::Planned;
                run.stopped = false;
                run.why = None;
                run.by = None;
                run.choice = Some(Answer::Record);
                run.beat = now;
                run.seen = now;
                let epoch = self.next_epoch(job_id);
                let lease = Lease { job: job_id.to_string(), holder: self.me.clone(), epoch, until: Some(job.until) };
                self.leases.insert(job_id.to_string(), lease.clone());
                acts.push(Act::Claim { lease: lease.clone(), until: job.until });
                acts.push(Act::Heartbeat { lease, at: now, parts: run.parts.clone(), bytes: run.bytes });
                self.runs.insert(job_id.to_string(), run);
                return;
            }
        }
        let lease_holder = self.leases.get(job_id).cloned();
        let finalize = lease_holder.as_ref().map_or(is_mine, |l| l.holder == device && l.epoch == epoch && device == self.me)
            || lease_holder.as_ref().is_some_and(|l| l.holder == self.me && l.epoch == epoch);
        if matches!(ending, Ending::Refused | Ending::Denied) && run.parts.is_empty() {
            let permanent = matches!(ending, Ending::Denied);
            if permanent && (run.replay || job.archive) {
                // A refusal that retrying cannot mend ends the job now.
                run.status = Status::Done;
                run.replay = false;
                run.why = Some("refused".into());
                let finished = Finished { job: job_id.to_string(), title: job.title.clone(), episode: job.episode.clone(), at: job.at, end: job.end, device: self.me.clone(), state: JobState::Missed, why: Some("refused".into()), by: self.rule_by(&job), parts: run.parts.clone(), bytes: run.bytes };
                self.finished.insert(job_id.to_string(), finished.clone());
                self.pinned.remove(job_id);
                self.ignore_done.remove(job_id);
                self.following.retain(|x| x != job_id);
                let extra: Vec<String> = run.asked_soon.drain(..).chain(run.asked_now.drain(..)).collect();
                self.remove_asks(job_id, extra, acts);
                acts.push(Act::Remove { key: format!("retry|{job_id}") });
                if is_mine { acts.push(Act::Done(finished)); }
                acts.push(Act::Unmark { job: job_id.to_string() });
                self.runs.insert(job_id.to_string(), run);
                return;
            }
            if run.replay && !permanent {
                run.replay_tries = run.replay_tries.saturating_add(1);
                if run.replay_tries >= REPLAY_TRIES {
                    run.status = Status::Done;
                    run.replay = false;
                    run.why = Some("stream".into());
                    let finished = Finished { job: job_id.to_string(), title: job.title.clone(), episode: job.episode.clone(), at: job.at, end: job.end, device: self.me.clone(), state: JobState::Missed, why: Some("stream".into()), by: self.rule_by(&job), parts: run.parts.clone(), bytes: run.bytes };
                    self.finished.insert(job_id.to_string(), finished.clone());
                    self.pinned.remove(job_id);
                    self.ignore_done.remove(job_id);
                    self.following.retain(|x| x != job_id);
                    let extra: Vec<String> = run.asked_soon.drain(..).chain(run.asked_now.drain(..)).collect();
                    self.remove_asks(job_id, extra, acts);
                    acts.push(Act::Remove { key: format!("retry|{job_id}") });
                    if is_mine { acts.push(Act::Done(finished)); }
                    acts.push(Act::Unmark { job: job_id.to_string() });
                    self.runs.insert(job_id.to_string(), run);
                    return;
                }
                run.replay_at = now.saturating_add(replay_backoff(run.replay_tries));
                run.status = Status::Replay;
                run.replay = true;
                run.why = Some("stream".into());
                run.stopped = false;
                acts.push(Act::Save { key: format!("retry|{job_id}"), value: json!({ "job": job_id, "tries": run.replay_tries, "at": run.replay_at }) });
                self.runs.insert(job_id.to_string(), run);
                return;
            }
            if !permanent && job.archive {
                run.status = Status::Replay;
                run.replay = true;
                run.replay_tries = 0;
                run.replay_at = job.end;
                run.job = job_id.to_string();
                run.at = job.at;
                run.end = job.end;
                run.why = Some("stream".into());
                run.stopped = false;
                self.pinned.insert(job_id.to_string(), job.clone());
                self.ignore_done.insert(job_id.to_string());
                let extra: Vec<String> = run.asked_soon.drain(..).chain(run.asked_now.drain(..)).collect();
                self.remove_asks(job_id, extra, acts);
                if local_ended { acts.push(Act::Unmark { job: job_id.to_string() }); }
                self.runs.insert(job_id.to_string(), run);
                return;
            }
        }
        if !finalize {
            run.status = Status::Recording;
            for p in &run.parts {
                if p.device == device && p.epoch == epoch {
                    acts.push(Act::Part(p.clone()));
                }
            }
            if local_ended { acts.push(Act::Unmark { job: job_id.to_string() }); }
            self.runs.insert(job_id.to_string(), run);
            return;
        }
        run.parts.retain(|p| p.state != PartState::Going || !p.file.is_empty());
        tidy_parts(&mut run.parts);
        let complete = coverage_complete(&job, &run.parts, &self.me, run.replay, ending);
        let state = if run.parts.is_empty() {
            JobState::Missed
        } else if clean && complete {
            if run.replay { JobState::Replay } else { JobState::Whole }
        } else {
            JobState::Part
        };
        let reason = if clean && !complete { reason.or_else(|| Some("incomplete".into())) } else { reason };
        run.status = Status::Done;
        run.stopped = false;
        run.replay = false;
        run.bytes = run.parts.iter().map(|p| p.bytes).sum();
        run.why = reason.clone();
        let by = run
            .by
            .clone()
            .filter(|w| !w.device.is_empty() || !w.name.is_empty())
            .or_else(|| run.choice_by.clone())
            .unwrap_or_else(|| self.rule_by(&job));
        let finished = Finished {
            job: job_id.to_string(),
            title: job.title.clone(),
            episode: job.episode.clone(),
            at: job.at,
            end: job.end,
            device: device.to_string(),
            state,
            why: reason,
            by: by.clone(),
            parts: run.parts.clone(),
            bytes: run.bytes,
        };
        run.by = Some(by);
        // Never overwrite an already finished whole job with a later miss or partial report; keep its files instead.
        let mut finished = finished;
        if let Some(old) = self.finished.get(job_id) {
            if old.state == JobState::Whole && finished.state != JobState::Whole {
                let mut merged = old.clone();
                for p in &finished.parts {
                    push_part(&mut merged.parts, p.clone());
                }
                merged.bytes = merged.parts.iter().map(|p| p.bytes).sum();
                finished = merged;
            }
        }
        self.finished.insert(job_id.to_string(), finished.clone());
        self.pinned.remove(job_id);
        self.ignore_done.remove(job_id);
        self.following.retain(|x| x != job_id);
        let extra: Vec<String> = run.asked_soon.drain(..).chain(run.asked_now.drain(..)).collect();
        self.remove_asks(job_id, extra, acts);
        acts.push(Act::Remove { key: format!("retry|{job_id}") });
        run.replay_tries = 0;
        self.runs.insert(job_id.to_string(), run);
        if is_mine {
            acts.push(Act::Done(finished));
        } else {
            for p in &self.finished.get(job_id).map(|f| f.parts.clone()).unwrap_or_default() {
                acts.push(Act::Part(p.clone()));
            }
        }
        if local_ended {
            acts.push(Act::Unmark { job: job_id.to_string() });
        }
    }

    /// Any active capture whose job was just removed (rule turned off or deleted) is stopped and kept until Ended.
    fn stop_dropped(&mut self, acts: &mut Vec<Act>) {
        let gone: Vec<(String, u64)> = self
            .runs
            .iter()
            .filter_map(|(id, run)| {
                (!self.jobs.contains_key(id) && run.capture_epoch.is_some() && !run.stopped)
                    .then(|| (id.clone(), run.capture_epoch.unwrap_or(0)))
            })
            .collect();
        for (id, epoch) in gone {
            if let Some(run) = self.runs.get_mut(&id) {
                run.stopped = true;
                if run.why.is_none() {
                    run.why = Some("removed".into());
                }
            }
            acts.push(Act::Stop { job: id, epoch, why: StopWhy::Removed });
        }
    }

    fn advance(&mut self, now: i64, acts: &mut Vec<Act>) {
        let mut all: BTreeSet<String> = self.jobs.keys().cloned().collect();
        all.extend(self.runs.keys().cloned());
        for id in all {
            let Some(job) = self.jobs.get(&id).cloned().or_else(|| self.known_jobs.get(&id).cloned()).or_else(|| self.explicit_jobs.get(&id).cloned()) else { continue };
            let Some(mut run) = self.runs.remove(&id) else { continue };
            if run.job.is_empty() {
                run.job = id.clone();
                run.at = job.at;
                run.end = job.end;
            }
            if run.status == Status::Done || self.finished.get(&id).is_some_and(|f| f.state == JobState::Whole) {
                run.status = Status::Done;
                self.runs.insert(id, run);
                continue;
            }
            let planned = self.jobs.contains_key(&id);
            if !planned && run.capture_epoch.is_none() && !(run.status == Status::Replay && run.replay) {
                self.runs.insert(id, run);
                continue;
            }
            // A job over without a capture on this device is missed, unless another device holds it.
            let over = now >= job.until;
            let holder = self.leases.get(&id).cloned();
            let over_capture = over && run.stop_at > 0 && now >= run.stop_at;
            if over_capture && run.capture_epoch.is_some() && !run.stopped {
                let epoch = run.capture_epoch.unwrap_or(0);
                run.stopped = true;
                acts.push(Act::Stop { job: id.clone(), epoch, why: StopWhy::Window });
            }
            if over && run.capture_epoch.is_none() && run.status != Status::Replay {
                let other_may_report = holder.as_ref().is_some_and(|l| l.holder != self.me && run.seen > 0 && now.saturating_sub(run.seen) < STALE);
                if !other_may_report {
                    run.status = Status::Done;
                    run.why = Some("missed".into());
                    let finished = Finished {
                        job: id.clone(),
                        title: job.title.clone(),
                        episode: job.episode.clone(),
                        at: job.at,
                        end: job.end,
                        device: holder.as_ref().map(|l| l.holder.clone()).unwrap_or_default(),
                        state: if run.parts.is_empty() { JobState::Missed } else { JobState::Part },
                        why: Some("missed".into()),
                        by: self.rule_by(&job),
                        parts: run.parts.clone(),
                        bytes: run.parts.iter().map(|p| p.bytes).sum(),
                    };
                    self.finished.insert(id.clone(), finished.clone());
                    self.pinned.remove(&id);
                    self.ignore_done.remove(&id);
                    self.following.retain(|x| x != &id);
                    let extra: Vec<String> = run.asked_soon.drain(..).chain(run.asked_now.drain(..)).collect();
                    self.remove_asks(&id, extra, acts);
                    acts.push(Act::Done(finished));
                    acts.push(Act::Unmark { job: id.clone() });
                    self.runs.insert(id, run);
                    continue;
                }
            }
            if run.status == Status::Replay && run.replay {
                let expired = now >= job.end.saturating_add(REPLAY_DAYS);
                if expired {
                    run.status = Status::Done;
                    run.replay = false;
                    run.why = Some("missed".into());
                    let finished = Finished { job: id.clone(), title: job.title.clone(), episode: job.episode.clone(), at: job.at, end: job.end, device: self.me.clone(), state: JobState::Missed, why: Some("missed".into()), by: self.rule_by(&job), parts: run.parts.clone(), bytes: run.bytes };
                    self.finished.insert(id.clone(), finished.clone());
                    self.pinned.remove(&id);
                    self.ignore_done.remove(&id);
                    self.following.retain(|x| x != &id);
                    let extra: Vec<String> = run.asked_soon.drain(..).chain(run.asked_now.drain(..)).collect();
                    self.remove_asks(&id, extra, acts);
                    acts.push(Act::Remove { key: format!("retry|{id}") });
                    acts.push(Act::Done(finished));
                    acts.push(Act::Unmark { job: id.clone() });
                    self.runs.insert(id, run);
                    continue;
                }
                if now >= job.end && now >= run.replay_at && run.capture_epoch.is_none() && !run.stopped {
                    // Replays take the same exclusive lease and deterministic roster order as live jobs.
                    if self.leases.get(&id).is_none() {
                        let order = self.candidates(&job);
                        if order.first().map(String::as_str) == Some(self.me.as_str()) {
                            let epoch = self.next_epoch(&id);
                            let lease = Lease { job: id.clone(), holder: self.me.clone(), epoch, until: Some(job.until) };
                            self.leases.insert(id.clone(), lease.clone());
                            run.beat = now;
                            run.seen = now;
                            acts.push(Act::Claim { lease: lease.clone(), until: job.until });
                            acts.push(Act::Heartbeat { lease, at: now, parts: run.parts.clone(), bytes: run.bytes });
                        }
                    }
                    let holder = self.leases.get(&id).cloned();
                    let mine = holder.as_ref().is_some_and(|l| l.holder == self.me);
                    if mine && self.can_open(&job, &run.released) {
                        let epoch = holder.as_ref().map_or(0, |l| l.epoch);
                        run.capture_epoch = Some(epoch);
                        run.status = Status::Recording;
                        run.stopped = false;
                        run.beat = now;
                        run.seen = now;
                        run.replay_at = 0;
                        // The reason for queuing the replay is no longer the result of this attempt.
                        run.why = None;
                        run.stop_at = now.saturating_add(job.end.saturating_sub(job.at).max(MIN));
                        run.parts.push(Part { job: id.clone(), index: 0, device: self.me.clone(), epoch, root: String::new(), file: String::new(), bytes: 0, started: now, ended: 0, state: PartState::Going, why: None });
                        let extra: Vec<String> = run.asked_soon.drain(..).chain(run.asked_now.drain(..)).collect();
                        self.remove_asks(&id, extra, acts);
                        acts.push(Act::Start { job: job.clone(), device: self.me.clone(), epoch, replay: true });
                    }
                }
                self.runs.insert(id, run);
                continue;
            }
            // Clash rounds before the padded start.
            let round = plan::clash(&job, now);
            if matches!(run.status, Status::Planned | Status::Waiting) && round.is_some() {
                if matches!(round, Some(Clash::Now)) && run.asked_now.is_empty() {
                    if run.choice == Some(Answer::Keep) && run.choice_at < job.from.saturating_sub(NOW) {
                        run.choice = None;
                        run.choice_by = None;
                    }
                }
                let released = run.released.clone();
                let conflict = self.conflict_with(&job, &released);
                let targets = if conflict { self.ask_targets_with(&job, &released) } else { Vec::new() };
                match round {
                    Some(Clash::Soon) => {
                        let fresh: Vec<String> = targets.iter().filter(|t| !run.asked_soon.contains(t)).cloned().collect();
                        if !fresh.is_empty() {
                            for d in &fresh {
                                run.ask_deadline.insert(d.clone(), now.saturating_add(NOW));
                            }
                            run.asked_soon.extend(fresh.iter().cloned());
                            acts.push(Act::Ask { job: id.clone(), to: fresh, round: Clash::Soon, title: job.title.clone(), at: now });
                        }
                    }
                    Some(Clash::Now) => {
                        let fresh: Vec<String> = targets.iter().filter(|t| !run.asked_now.contains(t)).cloned().collect();
                        if !fresh.is_empty() {
                            for d in &fresh {
                                run.ask_deadline.insert(d.clone(), now.saturating_add(NOW));
                            }
                            run.asked_now.extend(fresh.iter().cloned());
                            acts.push(Act::Ask { job: id.clone(), to: fresh, round: Clash::Now, title: job.title.clone(), at: now });
                        }
                        if run.choice == Some(Answer::Keep) && run.choice_at >= job.from.saturating_sub(NOW) {
                            let by = run.choice_by.clone().unwrap_or_default();
                            self.runs.insert(id.clone(), run);
                            self.cancel_airing(now, &job, by, "kept watching", true, false, acts);
                            continue;
                        }
                    }
                    _ => {}
                }
            }
            // Heartbeat from the holder; at most once a minute.
            let my_lease = self.leases.get(&id).filter(|l| l.holder == self.me).cloned();
            if let Some(lease) = &my_lease {
                let active = run.capture_epoch.is_some() || matches!(run.status, Status::Recording | Status::Waiting);
                if active && (run.beat == 0 || now.saturating_sub(run.beat) >= HEARTBEAT) {
                    run.beat = now;
                    run.seen = now;
                    acts.push(Act::Heartbeat { lease: lease.clone(), at: now, parts: run.parts.clone(), bytes: run.bytes });
                }
            }
            // Takeover when no heartbeat was seen for 90 s, or no holder ever claimed.
            if run.capture_epoch.is_none() && now >= job.from && now < job.until && matches!(run.status, Status::Planned | Status::Waiting | Status::Recording) {
                let order = self.candidates(&job);
                let my_pos = order.iter().position(|x| x == &self.me);
                let silent = run.seen == 0 || now.saturating_sub(run.seen) >= STALE;
                if let Some(me_pos) = my_pos {
                    let should_claim = match &holder {
                        None => {
                            if me_pos == 0 {
                                true
                            } else {
                                now >= job.from.saturating_add(STALE.saturating_mul((me_pos + 1) as i64))
                            }
                        }
                        Some(cur) if cur.holder == self.me => cur.epoch == self.max_epoch.get(&id).copied().unwrap_or(cur.epoch),
                        Some(cur) => {
                            // Any eligible device may take over once the holder has been silent for STALE;
                            // the order only delays first claims, and equal epochs are settled by holder_wins.
                            let _ = cur;
                            silent
                        }
                    };
                    if should_claim && holder.as_ref().is_none_or(|l| l.holder != self.me) {
                        let epoch = self.next_epoch(&id);
                        let lease = Lease { job: id.clone(), holder: self.me.clone(), epoch, until: Some(job.until) };
                        self.leases.insert(id.clone(), lease.clone());
                        run.beat = now;
                        run.seen = now;
                        run.status = Status::Waiting;
                        acts.push(Act::Claim { lease: lease.clone(), until: job.until });
                        acts.push(Act::Heartbeat { lease: lease.clone(), at: now, parts: run.parts.clone(), bytes: run.bytes });
                    }
                }
            }
            // Start if this device holds the lease and a stream slot is free.
            let holder = self.leases.get(&id).cloned();
            let mine = holder.as_ref().is_some_and(|l| l.holder == self.me);
            if mine && run.capture_epoch.is_none() && !run.stopped && now >= job.from && now < job.until && matches!(run.status, Status::Planned | Status::Waiting | Status::Recording) {
                let epoch = holder.as_ref().map_or(0, |l| l.epoch);
                // At the decision deadline release only the playback keys that really block, and wait for confirmation.
                let released = run.released.clone();
                if self.conflict_with(&job, &released) {
                    let login = self.login_of(&job);
                    let allow = self.logins.get(&login).map_or(1, |l| l.allowed.max(1));
                    if self.occupied_on(&login, &id) >= allow {
                        let blockers = self.blockers_with(&job, &released);
                        for v in blockers {
                            let d = v.who.device.clone();
                            if d.is_empty() || run.released.contains(&d) || run.releasing.contains(&d) || run.retry_release.get(&d).is_some_and(|at| now < *at) {
                                continue;
                            }
                            let due = *run.ask_deadline.entry(d.clone()).or_insert_with(|| now.saturating_add(NOW));
                            if now < due {
                                continue;
                            }
                            let key = if !v.key.is_empty() {
                                v.key.clone()
                            } else if !v.source.is_empty() && !v.stream.is_empty() {
                                format!("live|{}|{}", v.source, v.stream)
                            } else {
                                stream_key(&job)
                            };
                            let by = run.choice_by.clone().unwrap_or_else(|| self.rule_by(&job));
                            run.releasing.insert(d.clone());
                            run.retry_release.remove(&d);
                            acts.push(Act::Release { job: id.clone(), device: d, key, by });
                        }
                    }
                }
                let slot = self.can_open(&job, &run.released);
                if slot {
                    let beat_due = run.beat != now;
                    run.status = Status::Recording;
                    run.capture_epoch = Some(epoch);
                    run.stopped = false;
                    run.stop_at = job.until;
                    run.beat = now;
                    run.seen = now;
                    run.choice = None;
                    run.parts.push(Part { job: id.clone(), index: 0, device: self.me.clone(), epoch, root: String::new(), file: String::new(), bytes: 0, started: now, ended: 0, state: PartState::Going, why: None });
                    let extra: Vec<String> = run.asked_soon.drain(..).chain(run.asked_now.drain(..)).collect();
                    self.remove_asks(&id, extra, acts);
                    if beat_due {
                        if let Some(lease) = &holder {
                            acts.push(Act::Heartbeat { lease: lease.clone(), at: now, parts: run.parts.clone(), bytes: run.bytes });
                        }
                    }
                    acts.push(Act::Start { job: job.clone(), device: self.me.clone(), epoch, replay: false });
                } else {
                    run.status = Status::Waiting;
                    run.why = Some("stream".into());
                }
            }
            // Disk: warn once at the threshold; full ends whole and deletes nothing.
            if let Some(free) = self.disk_free {
                if run.capture_epoch.is_some() {
                    if !run.warned && free <= self.fleet.low() {
                        run.warned = true;
                        acts.push(Act::Warn { job: id.clone(), free, low: self.fleet.low() });
                    }
                    if free == 0 && !run.stopped {
                        let epoch = run.capture_epoch.unwrap_or(0);
                        run.stopped = true;
                        run.why = Some("disk".into());
                        acts.push(Act::Stop { job: id.clone(), epoch, why: StopWhy::Disk });
                    }
                }
            }
            self.runs.insert(id, run);
        }
    }

    fn next_epoch(&mut self, job: &str) -> u64 {
        let max = self.max_epoch.get(job).copied().unwrap_or(0);
        let next = max.saturating_add(1);
        self.max_epoch.insert(job.to_string(), next);
        next
    }
}

/// Provider logins pack their playlist ids beside the source_key; map each playlist id to that key.
fn login_pairs(info: &[(String, String, Vec<String>)]) -> Vec<(String, String)> {
    info.iter()
        .flat_map(|(key, _, uids)| uids.iter().map(move |uid| (uid.clone(), key.clone())))
        .collect()
}

/// A playing key `live|playlist|channel` (or `movie|playlist|film`) as the viewer's source and stream; own,
/// torrent and add-on keys keep the empty pair because they never share a provider login.
fn split_play_key(key: &str) -> (String, String) {
    let mut parts = key.splitn(3, '|');
    let (kind, source, stream) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if matches!(kind, "live" | "movie" | "ep" | "past") && !source.is_empty() && !stream.is_empty() {
        (source.to_string(), stream.to_string())
    } else {
        (String::new(), String::new())
    }
}

/// The key `api.upstream` needs for a job: raw own/torrent/add-on/Jellyfin keys stay raw; only provider live
/// jobs get `live|`, and only provider replays get `past|`.
fn capture_key(job: &Job, replay: bool) -> String {
    let raw = |s: &str| {
        s.starts_with("own:") || s.starts_with("tor|") || s.starts_with("add|") || s.starts_with("jf-") || s.starts_with("jellyfin")
    };
    if raw(&job.stream) {
        return job.stream.clone();
    }
    if raw(&job.source) {
        return job.source.clone();
    }
    if replay {
        let minutes = (job.end.saturating_sub(job.at).max(0) + 59_999) / 60_000;
        if job.stream.starts_with("past|") {
            job.stream.clone()
        } else {
            format!("past|{}|{}|{}|{}", job.source, job.stream, job.at, minutes.clamp(1, 24 * 60))
        }
    } else if job.stream.starts_with("live|") || job.stream.starts_with("past|") {
        job.stream.clone()
    } else {
        format!("live|{}|{}", job.source, job.stream)
    }
}

fn natural_ending(end: capture::End) -> (Ending, Option<String>) {
    match end {
        capture::End::Asked => (Ending::Asked, None),
        capture::End::Done => (Ending::Done, None),
        capture::End::Incomplete(_) => (Ending::Incomplete, None),
        capture::End::Lost(_) => (Ending::Lost, None),
        capture::End::Full => (Ending::Full, None),
        capture::End::Refused(code) if matches!(code, 401 | 403) => (Ending::Denied, None),
        capture::End::Refused(_) => (Ending::Refused, None),
    }
}

/// Only this device's clock can place a part against the local schedule. Other devices' results are kept as reported.
fn coverage_complete(job: &Job, parts: &[Part], me: &str, replay: bool, ending: Ending) -> bool {
    const GRACE: i64 = 30_000;
    let mut epochs = BTreeSet::new();
    let mut spans: Vec<(i64, i64)> = parts
        .iter()
        .filter(|p| p.device == me && p.bytes > 0 && !p.file.is_empty() && epochs.insert(p.epoch))
        .map(|p| (p.started, p.ended.max(p.started)))
        .collect();
    if spans.is_empty() {
        return false;
    }
    if replay {
        // A playlist may arrive faster than it plays, or stall until the window closes. Raw TS has no such lengths.
        let have = match ending {
            Ending::DoneWithDuration(ms) => ms,
            _ => spans.iter().fold(0i64, |n, (a, b)| n.saturating_add(b.saturating_sub(*a))),
        };
        return have > 0 && have >= job.end.saturating_sub(job.at).max(0).saturating_sub(GRACE);
    }
    spans.sort();
    let mut reach = spans[0].1;
    if spans[0].0 > job.at.saturating_add(GRACE) {
        return false;
    }
    for (start, end) in spans.into_iter().skip(1) {
        if start > reach.saturating_add(GRACE) {
            return false;
        }
        reach = reach.max(end);
    }
    reach >= job.end.saturating_sub(GRACE)
}

/// Maps a capture result and the reason it was stopped to what the state machine records: a clean window end is
/// Done/Whole; disk and user stops are partial with their reason.
fn stop_ending(end: capture::End, why: StopWhy) -> (Ending, Option<String>) {
    match end {
        capture::End::Asked => match why {
            StopWhy::Window => (Ending::Done, None),
            StopWhy::Disk => (Ending::Full, Some("disk".into())),
            StopWhy::Stopped => (Ending::Asked, Some("stopped".into())),
            StopWhy::Overruled => (Ending::Asked, Some("overruled".into())),
            StopWhy::Removed => (Ending::Asked, Some("removed".into())),
        },
        capture::End::Done => (Ending::Done, None),
        capture::End::Incomplete(_) => (Ending::Incomplete, None),
        capture::End::Lost(_) => (Ending::Lost, None),
        capture::End::Full => (Ending::Full, None),
        capture::End::Refused(code) if matches!(code, 401 | 403) => (Ending::Denied, None),
        capture::End::Refused(_) => (Ending::Refused, None),
    }
}

fn ending_why(ending: Ending, why: Option<&str>) -> Option<String> {
    if let Some(why) = why.filter(|w| !w.is_empty()) {
        return Some(why.to_string());
    }
    match ending {
        Ending::Done | Ending::DoneWithDuration(_) | Ending::Asked => None,
        Ending::Incomplete | Ending::Lost => Some("network".into()),
        Ending::Full => Some("disk".into()),
        Ending::Refused => Some("stream".into()),
        Ending::Denied => Some("refused".into()),
    }
}

fn replay_backoff(tries: u32) -> i64 {
    REPLAY_BACKOFF.saturating_mul(1i64 << tries.saturating_sub(1).min(4))
}

fn stream_key(job: &Job) -> String {
    if job.stream.starts_with("live|") || job.stream.starts_with("past|") {
        job.stream.clone()
    } else {
        format!("live|{}|{}", job.source, job.stream)
    }
}

fn push_part(parts: &mut Vec<Part>, part: Part) {
    if part.file.is_empty() && part.state == PartState::Going {
        if parts.iter().any(|p| p.device == part.device && p.epoch == part.epoch && p.state == PartState::Going) {
            return;
        }
        parts.push(part);
        return;
    }
    if parts.iter().any(|p| !p.file.is_empty() && p.device == part.device && p.epoch == part.epoch && p.file == part.file) {
        return;
    }
    parts.retain(|p| !(p.state == PartState::Going && p.device == part.device && p.epoch == part.epoch));
    parts.push(part);
    tidy_parts(parts);
}

/// Parts in the order they were made: first start, then epoch and device; equal starts keep file order.
fn tidy_parts(parts: &mut Vec<Part>) {
    for p in parts.iter_mut() {
        p.index = 0;
    }
    parts.sort_by(|a, b| (a.started, a.epoch, &a.device).cmp(&(b.started, b.epoch, &b.device)));
    for (i, p) in parts.iter_mut().enumerate() {
        p.index = (i + 1) as u32;
    }
}

// ---- The thin runner ----------------------------------------------------------------------------------------------

#[cfg(test)]
thread_local! { static RECORD_COPIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
static ROUNDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
static EVENT_TEST: Mutex<()> = Mutex::new(());

/// Copies the account's recording records only when they differ from `last`; a wake where they are unchanged copies none.
fn refresh_records(link: &crate::link::Link, last: &mut Option<Vec<(String, Value)>>) -> bool {
    link.synced(|s| {
        let mut now: Vec<(&str, &Value)> = s.shared.iter().filter(|((c, _), _)| c == "rec").map(|((_, k), v)| (k.as_str(), v)).collect();
        now.sort_by(|a, b| a.0.cmp(b.0));
        if last.as_ref().is_some_and(|last| last.len() == now.len() && now.iter().zip(last.iter()).all(|(n, old)| n.0 == old.0.as_str() && *n.1 == old.1)) {
            return false;
        }
        let mut fresh = Vec::with_capacity(now.len());
        for (key, value) in now {
            #[cfg(test)]
            RECORD_COPIES.with(|c| c.set(c.get() + 1));
            fresh.push((key.to_owned(), value.clone()));
        }
        *last = Some(fresh);
        true
    })
}

/// Turns changed `rec` records into coordinator inputs and always reports this device's current room and folder, so
/// an unchanged wake copies no records yet a device that has since gained room or a folder can still take work.
fn recorder_from_device(d: &Value) -> Option<Recorder> {
    let id = d["id"].as_str().filter(|s| !s.is_empty())?;
    let kind = Device::of_kind(d["kind"].as_str().unwrap_or(""));
    let p = &d["presence"];
    let able = p["canRecord"].as_bool().or_else(|| p["able"].as_bool().map(|a| a && p["folder"].as_bool().unwrap_or(true))).unwrap_or(kind != Device::Tv);
    let folder = p["folder"].as_bool().unwrap_or(kind != Device::Tv);
    Some(Recorder { id: id.to_string(), kind, able, main: false, free: p["free"].as_u64().unwrap_or(0), folder })
}

fn record_inputs_with(
    link: &crate::link::Link,
    me: &str,
    mut recorder: Recorder,
    peers: &[Recorder],
    seen_acts: &mut std::collections::BTreeSet<String>,
    seen_done: &mut BTreeMap<String, Value>,
    last: &mut Option<Vec<(String, Value)>>,
    inputs: &mut Vec<Input>,
) {
    let changed = refresh_records(link, last);
    let rec = last.as_ref().map(Vec::as_slice).unwrap_or_default();
    if changed {
        inputs.extend(rec_inputs(rec, me, seen_acts, seen_done));
    }
    let fleet = rec
        .iter()
        .find_map(|(k, v)| match k.as_str() {
            "fleet" => serde_json::from_value::<Fleet>(v.clone()).ok(),
            _ => None,
        })
        .unwrap_or_default();
    // The roster is shared and ordered by device id; with no fleet main nobody calls itself main, and plan::turn's
    // stable order picks the same first device everywhere.
    recorder.main = !fleet.main.is_empty() && fleet.main == me;
    let mut roster: Vec<Recorder> = peers.iter().filter(|p| p.id != me).cloned().collect();
    for p in &mut roster {
        p.main = !fleet.main.is_empty() && fleet.main == p.id;
    }
    roster.push(recorder);
    roster.sort_by(|a, b| a.id.cmp(&b.id));
    inputs.push(Input::Devices(roster));
}

fn record_inputs_for(
    link: &crate::link::Link,
    me: &str,
    recorder: Recorder,
    seen_acts: &mut std::collections::BTreeSet<String>,
    seen_done: &mut BTreeMap<String, Value>,
    last: &mut Option<Vec<(String, Value)>>,
    inputs: &mut Vec<Input>,
) {
    record_inputs_with(link, me, recorder, &[], seen_acts, seen_done, last, inputs);
}

static EVENTS: OnceLock<(Mutex<Vec<Input>>, Condvar)> = OnceLock::new();
static RUNNING: AtomicBool = AtomicBool::new(false);
/// The link whose records the running coordinator reads; another link's write must not wake it.
static RUNNER_LINK: Mutex<Option<Weak<crate::link::Link>>> = Mutex::new(None);
static CORE: Mutex<Weak<crate::Core>> = Mutex::new(Weak::new());

/// Remembers the core so a record arriving after startup can start its recorder.
pub(crate) fn remember_core(core: &Arc<crate::Core>) {
    *CORE.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(core);
}

fn has_work(link: &crate::link::Link) -> bool {
    link.synced(|s| s.shared.keys().any(|(c, k)| c == "rec" && (k.starts_with("rule|") || k.starts_with("job|"))))
}

#[cfg(test)]
pub(crate) fn test_serial() -> std::sync::MutexGuard<'static, ()> {
    EVENT_TEST.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
pub(crate) fn test_drain() {
    let _ = drain_events();
}

#[cfg(test)]
pub(crate) fn test_running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

fn events() -> &'static (Mutex<Vec<Input>>, Condvar) {
    EVENTS.get_or_init(|| (Mutex::new(Vec::new()), Condvar::new()))
}

/// Whether two inputs are progress for the same job and capture epoch; only the latest bytes matter.
fn same_progress(a: &Input, b: &Input) -> bool {
    matches!((a, b), (Input::Progress { job: ja, epoch: ea, .. }, Input::Progress { job: jb, epoch: eb, .. }) if ja == jb && ea == eb)
}

/// Wakes the runner with an input from the app, another device's message or the API.
pub(crate) fn feed(input: Input) {
    let (queue, cv) = events();
    let mut queue = queue.lock().unwrap();
    // A burst of capture chunk reports keeps only the latest for each job and epoch, so one read costs no extra wake.
    if matches!(&input, Input::Progress { .. }) {
        if let Some(at) = queue.iter().position(|queued| same_progress(queued, &input)) {
            queue[at] = input;
            return;
        }
    }
    queue.push(input);
    cv.notify_all();
}

/// Wakes the runner when its recording records changed, starting it if this is the first rule or job.
pub(crate) fn wake(link: &crate::link::Link) {
    if RUNNING.load(Ordering::SeqCst) {
        let mine = {
            let slot = RUNNER_LINK.lock().unwrap_or_else(|e| e.into_inner());
            slot.as_ref().and_then(Weak::upgrade).is_some_and(|runner| std::ptr::eq(Arc::as_ptr(&runner), link))
        };
        if mine {
            feed(Input::Wake);
        }
        return;
    }
    let core = CORE.lock().unwrap_or_else(|e| e.into_inner()).upgrade();
    if let Some(core) = core {
        if std::ptr::eq(Arc::as_ptr(&core.link), link) && has_work(link) {
            start(&core);
        }
    }
}

fn drain_events() -> Vec<Input> {
    let (queue, _) = events();
    std::mem::take(&mut *queue.lock().unwrap())
}

fn wait_events(timeout: Option<Duration>) {
    let (queue, cv) = events();
    let guard = queue.lock().unwrap();
    if !guard.is_empty() {
        return;
    }
    match timeout {
        Some(d) => {
            let _ = cv.wait_timeout(guard, d);
        }
        None => {
            drop(cv.wait(guard));
        }
    }
}

/// Starts the coordinator thread only if the account already has a recording rule or job. No thread exists before.
pub(crate) fn start(core: &Arc<crate::Core>) -> bool {
    if !crate::recordings_routes::ON { return false; }
    remember_core(core);
    if !has_work(&core.link) {
        return false;
    }
    {
        let mut slot = RUNNER_LINK.lock().unwrap_or_else(|e| e.into_inner());
        if RUNNING.swap(true, Ordering::SeqCst) {
            return true;
        }
        *slot = Some(Arc::downgrade(&core.link));
    }
    let core = core.clone();
    let spawned = std::thread::Builder::new().name("jasktv-record".into()).spawn(move || {
        run_loop(core);
        let mut slot = RUNNER_LINK.lock().unwrap_or_else(|e| e.into_inner());
        *slot = None;
        RUNNING.store(false, Ordering::SeqCst);
    });
    if spawned.is_err() {
        let mut slot = RUNNER_LINK.lock().unwrap_or_else(|e| e.into_inner());
        *slot = None;
        RUNNING.store(false, Ordering::SeqCst);
        return false;
    }
    true
}

struct Running {
    capture: Option<Capture>,
    stop: Arc<AtomicBool>,
    /// Set by the watcher as soon as the worker has a terminal result, without waiting for a stop request.
    finished: Arc<AtomicBool>,
    why: Arc<Mutex<Option<StopWhy>>>,
    files: Arc<Mutex<Vec<String>>>,
    folder: PathBuf,
    root: String,
    name: String,
    job: Job,
    epoch: u64,
    /// The newest part last told to the media library, and when the folder was last looked through.
    shown: Option<PathBuf>,
    checked: Instant,
}

struct Machine {
    core: Arc<crate::Core>,
    me: String,
    coord: Coordinator,
    captures: HashMap<(String, u64), Running>,
    active_path: PathBuf,
    seen_acts: std::collections::BTreeSet<String>,
    seen_done: BTreeMap<String, Value>,
    followers: HashMap<String, Arc<AtomicBool>>,
    /// Finished records whose write failed; their marker stays until one reaches the disk.
    unsaved_done: BTreeMap<String, Finished>,
}

fn me_of(core: &crate::Core) -> String {
    core.link.identity().map(|(id, _)| id).unwrap_or_else(|| "here".into())
}

fn folder_of(core: &crate::Core) -> PathBuf {
    core.library.as_ref().map(|l| l.folder()).unwrap_or_else(|| crate::base_dir().join("recordings"))
}

/// Newest of the exact files this capture created, the same file the media library shows while it grows.
fn newest_recorded(folder: &Path, files: &[String]) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for file in files {
        let Some(path) = crate::recordings_routes::safe_path(folder, file).filter(|p| p.is_file()) else { continue };
        let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
        if ext != "ts" && ext != "mp4" {
            continue;
        }
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(t, _)| modified >= *t) {
            best = Some((modified, path));
        }
    }
    best.map(|(_, p)| p)
}

fn kind_of(core: &crate::Core) -> Device {
    Device::of_kind(core.link.device_kind())
}

/// This device as the recorder sees it, with free space read where `free_of` says: placement needs a fresh reading,
/// while presence text can reuse one for a minute.
fn local_recorder_with(core: &crate::Core, free_of: impl FnOnce(&PathBuf) -> Option<u64>) -> Recorder {
    let folder = folder_of(core);
    let free = free_of(&folder).unwrap_or(0);
    let kind = kind_of(core);
    let folder_ok = kind != Device::Tv || core.library.is_some();
    Recorder { id: me_of(core), kind, able: true, main: false, free, folder: folder_ok }
}

/// This device as the recorder sees it: its room and whether a TV has a folder chosen, with free space fresh enough
/// for the runner to place work.
fn local_recorder(core: &crate::Core) -> Recorder {
    local_recorder_with(core, crate::library::free_bytes_kept)
}

fn recorder_fields_of(core: &crate::Core, rec: Recorder) -> Value {
    let place = if !rec.folder {
        "No folder chosen"
    } else if core.library.is_some() {
        "Library folder"
    } else {
        "Recordings folder"
    };
    json!({ "canRecord": rec.able && rec.folder, "able": rec.able, "folder": rec.folder, "place": place, "free": rec.free })
}

/// What this device tells the others about its recorder, for the recording roster in the app.
pub(crate) fn recorder_fields(core: &crate::Core) -> Value {
    recorder_fields_of(core, local_recorder(core))
}

/// The same for the frames heartbeats send to other devices, whose free space may be reused for a minute.
pub(crate) fn presence_recorder_fields(core: &crate::Core) -> Value {
    recorder_fields_of(core, local_recorder_with(core, crate::library::free_bytes_presence))
}

/// Turns the account's `rec` records into inputs: fleet, rules and jobs first so their runs exist before
/// facts about them (done, lease, heartbeat, part, acts) are applied. Empty rule/job lists are always sent so a
/// removed rule or job is cleared from the coordinator instead of lingering.
fn rec_inputs(rec: &[(String, Value)], me: &str, seen_acts: &mut std::collections::BTreeSet<String>, seen_done: &mut BTreeMap<String, Value>) -> Vec<Input> {
    let mut fleet = Fleet::default();
    let mut rules = Vec::new();
    let mut airings = Vec::new();
    let mut done = Vec::new();
    let mut jobs = Vec::new();
    let mut later: Vec<Input> = Vec::new();
    let done_jobs: BTreeSet<String> = rec
        .iter()
        .filter(|(k, _)| k.starts_with("done|"))
        .map(|(k, v)| v["job"].as_str().map(str::to_string).unwrap_or_else(|| k.strip_prefix("done|").unwrap_or("").to_string()))
        .collect();
    let mut done_keys: BTreeSet<String> = BTreeSet::new();
    let mut act_keys: BTreeSet<String> = BTreeSet::new();
    for (key, value) in rec {
        if key == "fleet" {
            if let Ok(f) = serde_json::from_value::<Fleet>(value.clone()) {
                fleet = f;
            }
        } else if key == "airings" {
            if let Ok(a) = serde_json::from_value::<Vec<Airing>>(value.clone()) {
                airings = a;
            }
        } else if key.starts_with("rule|") {
            if let Ok(r) = serde_json::from_value::<Rule>(value.clone()) {
                rules.push(r);
            }
        } else if key.starts_with("job|") {
            if let Ok(j) = serde_json::from_value::<Job>(value.clone()) {
                jobs.push(j);
            }
        } else if key.starts_with("done|") {
            done_keys.insert(key.clone());
            if let Ok(d) = serde_json::from_value::<Done>(value.clone()) {
                done.push(d);
            }
            if seen_done.get(key) != Some(value) {
                if let Ok(f) = serde_json::from_value::<Finished>(value.clone()) {
                    later.push(Input::Done(f));
                }
                seen_done.insert(key.clone(), value.clone());
            }
        } else if key.starts_with("lease|") {
            if let Ok(l) = serde_json::from_value::<Lease>(value.clone()) {
                later.push(Input::Lease(l));
            }
        } else if key.starts_with("hb|") {
            #[derive(Deserialize)]
            struct Beat {
                job: String,
                holder: String,
                epoch: u64,
                #[serde(default)]
                at: i64,
                #[serde(default)]
                parts: Vec<Part>,
                #[serde(default)]
                bytes: u64,
            }
            if let Ok(b) = serde_json::from_value::<Beat>(value.clone()) {
                later.push(Input::Heartbeat {
                    lease: Lease { job: b.job, holder: b.holder, epoch: b.epoch, until: None },
                    at: b.at,
                    parts: b.parts,
                    bytes: b.bytes,
                });
            }
        } else if key.starts_with("part|") {
            if let Ok(p) = serde_json::from_value::<Part>(value.clone()) {
                later.push(Input::Part(p));
            }
        } else if key.starts_with("ask|") {
            let job = value["job"].as_str().map(str::to_string).unwrap_or_else(|| {
                key.rsplit_once('|').map(|(j, _)| j.strip_prefix("ask|").unwrap_or(j).to_string()).unwrap_or_default()
            });
            if done_jobs.contains(&job) {
                later.push(Input::Purge { key: key.clone() });
            } else if value["device"].as_str() == Some(me) {
                let round = if value["round"].as_str() == Some("now") { Clash::Now } else { Clash::Soon };
                later.push(Input::Ask {
                    job,
                    title: value["title"].as_str().unwrap_or("").to_string(),
                    round,
                    at: value["at"].as_i64().unwrap_or(0),
                });
            }
        } else if key.starts_with("follow|") {
            let job = value["job"].as_str().map(str::to_string).unwrap_or_else(|| {
                key.rsplit_once('|').map(|(j, _)| j.strip_prefix("follow|").unwrap_or(j).to_string()).unwrap_or_default()
            });
            if done_jobs.contains(&job) {
                later.push(Input::Purge { key: key.clone() });
            } else if value["device"].as_str() == Some(me) {
                later.push(Input::Follow { job, device: me.to_string() });
            }
        } else if key.starts_with("retry|") {
            let job = value["job"].as_str().map(str::to_string).unwrap_or_else(|| key.strip_prefix("retry|").unwrap_or("").to_string());
            let tries = value["tries"].as_u64().unwrap_or(0).min(u32::MAX as u64) as u32;
            let at = value["at"].as_i64().unwrap_or(0);
            if !job.is_empty() {
                later.push(Input::Retry { job, tries, at });
            }
        } else if key.starts_with("act|") {
            act_keys.insert(key.clone());
            // Only the actor's own record is applied; echoes another device saved carry a different origin.
            let actor = value["by"]["device"].as_str().unwrap_or("");
            if value["origin"].as_str() != Some(me)
                && value["origin"].as_str() == Some(actor)
                && seen_acts.insert(key.clone())
            {
                if let Ok(by) = serde_json::from_value::<Who>(value["by"].clone()) {
                    let job = value["job"].as_str().unwrap_or("").to_string();
                    match value["action"].as_str().unwrap_or("") {
                        "keep" | "record" => {
                            let choice = if value["action"].as_str() == Some("keep") { Answer::Keep } else { Answer::Record };
                            let device = by.device.clone();
                            later.push(Input::Answer { job, device, choice, by });
                        }
                        "stop" | "overrule" => {
                            let action = if value["action"].as_str() == Some("stop") { Control::Stop } else { Control::Overrule };
                            later.push(Input::Control { job, action, by });
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    seen_done.retain(|k, _| done_keys.contains(k));
    seen_acts.retain(|k| act_keys.contains(k));
    let mut out = vec![Input::Fleet(fleet), Input::Rules { rules, airings, done }, Input::Jobs(jobs)];
    out.extend(later);
    out
}

fn run_loop(core: Arc<crate::Core>) {
    let me = me_of(&core);
    let folder = folder_of(&core);
    let _ = std::fs::create_dir_all(&folder);
    let active_path = crate::recordings_routes::active_path(&core);
    let mut coord = Coordinator::new(&me);
    // Recover parts left by an earlier run, after the first records load so rules/jobs are known: inside a job's
    // window they are mended and a new part starts; expired or unknown jobs are finished and their marker cleared.
    let mut recovered: Vec<Input> = Vec::new();
    if let Some(entries) = crate::recordings_routes::read_active::<Vec<ActiveEntry>>(&core) {
        let now = crate::link::now_ms();
        for e in entries {
            // A marker from before exact file names were kept cannot prove which file was its recording. Leave it and
            // its files untouched so it can be recovered explicitly, never classified as an empty capture.
            if e.files.is_none() {
                continue;
            }
            let parts = recover_files(&core, &me, &e, now);
            recovered.push(Input::Recovered { job: e.job, device: me.clone(), lease: Some(e.lease), parts });
        }
    }
    let mut machine = Machine { core, me, coord, captures: HashMap::new(), active_path, seen_acts: Default::default(), seen_done: BTreeMap::new(), followers: HashMap::new(), unsaved_done: BTreeMap::new() };
    let mut last_recs: Option<Vec<(String, Value)>> = None;
    let mut last_use = i64::MIN / 2;
    loop {
        #[cfg(test)]
        ROUNDS.fetch_add(1, Ordering::Relaxed);
        let done: Vec<(String, u64)> = machine.captures.iter().filter(|(_, r)| r.finished.load(Ordering::Acquire)).map(|(k, _)| k.clone()).collect();
        for key in done {
            if let Some(r) = machine.captures.remove(&key) {
                if let Some(flag) = machine.followers.remove(&r.job.id) { flag.store(false, Ordering::SeqCst); }
            }
        }
        let now = crate::link::now_ms();
        // Records and recovery first: apply the schedule before deciding which login tables are needed, so a job
        // already inside its window cannot start without fresh occupancy.
        let mut inputs = Vec::new();
        machine.record_inputs(&mut inputs, &mut last_recs);
        if !recovered.is_empty() {
            inputs.extend(std::mem::take(&mut recovered));
        }
        inputs.extend(drain_events());
        let mut acts = Vec::new();
        machine.coord.apply(now, &inputs, &mut acts);
        let replay_due = machine.coord.runs().values().any(|r| r.status == Status::Replay && r.replay && now >= r.replay_at.max(r.end));
        let need_use = machine.coord.needs_use();
        if (machine.coord.near_stream(now) && (now.saturating_sub(last_use) >= 20_000 || replay_due)) || need_use {
            last_use = now;
            let mut uses = Vec::new();
            machine.use_inputs(&mut uses);
            machine.coord.apply(now, &uses, &mut acts);
            inputs.extend(uses);
        }
        let active = machine.captures.keys().map(|(j, _)| j.clone()).collect::<Vec<_>>();
        if active.iter().any(|j| machine.coord.run(j).is_some_and(|r| r.capture_epoch.is_some())) {
            let free = crate::library::free_bytes_kept(&machine.active_folder());
            machine.coord.apply(now, &[Input::Disk { free }], &mut acts);
        }
        machine.sync_library_progress(&inputs);
        machine.coord.advance(now, &mut acts);
        for act in acts {
            machine.carry(act);
        }
        machine.flush_unsaved();
        if machine.captures.is_empty() && !machine.coord.has_work() && machine.unsaved_done.is_empty() {
            break;
        }
        // Timed work wakes at its point; with nothing timed the runner rests until an input or a changed record wakes it.
        let wait = if machine.unsaved_done.is_empty() {
            machine.coord.next_wake(now).map(|t| Duration::from_millis(t.saturating_sub(now).max(1) as u64))
        } else {
            Some(Duration::from_millis(500))
        };
        wait_events(wait);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ActiveEntry {
    job: String,
    lease: Lease,
    folder: String,
    name: String,
    started: i64,
    #[serde(default)]
    files: Option<Vec<String>>,
}

static ACTIVE_LOCK: Mutex<()> = Mutex::new(());

fn write_active_entries(path: &Path, all: &[ActiveEntry]) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if all.is_empty() {
        let _ = std::fs::remove_file(path);
    } else if let Ok(text) = serde_json::to_string(all) {
        let _ = crate::link::write_kept(path, &text);
    }
}

/// Records one exact file the capture thread just created, under the same lock as other marker writes.
fn record_active_file(path: &Path, job: &str, epoch: u64, file: &str) {
    let _guard = ACTIVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = crate::link::read_kept::<Vec<ActiveEntry>>(path).unwrap_or_default();
    let Some(entry) = all.iter_mut().find(|e| e.job == job && e.lease.epoch == epoch) else { return };
    let files = entry.files.get_or_insert_with(Vec::new);
    if files.iter().any(|f| f == file) {
        return;
    }
    files.push(file.to_string());
    write_active_entries(path, &all);
}

/// Only exact files named by the active record are adopted after a restart; anything sharing the name prefix is not.
fn recover_files(core: &crate::Core, me: &str, e: &ActiveEntry, now: i64) -> Vec<Part> {
    let folder = PathBuf::from(&e.folder);
    let root = crate::recordings_routes::remember_root(core, &folder);
    let mut parts = Vec::new();
    let Some(files) = e.files.as_deref() else { return parts };
    for file in files {
        let Some(id) = crate::recordings_routes::owned_id(core, &root, file) else { continue };
        let Some(path) = crate::recordings_routes::owned_file_path(&folder, file, &id) else { continue };
        let Ok(Some(len)) = capture::mend_if_owned(&path, &id) else { continue };
        let ended = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(now)
            .clamp(e.started.min(now), now);
        parts.push(Part {
            job: e.job.clone(), index: 0, device: me.to_string(), epoch: e.lease.epoch, root: root.clone(),
            file: file.clone(), bytes: len, started: e.started.min(now), ended, state: PartState::Part, why: Some("restart".into()),
        });
    }
    parts
}

impl Machine {
    fn active_folder(&self) -> PathBuf { folder_of(&self.core) }

    fn record_inputs(&mut self, inputs: &mut Vec<Input>, last: &mut Option<Vec<(String, Value)>>) {
        let recorder = local_recorder(&self.core);
        let cached = self.core.lan.recording_devices_cached();
        let peers: Vec<Recorder> = cached.as_array().into_iter().flatten().filter_map(recorder_from_device).collect();
        record_inputs_with(&self.core.link, &self.me, recorder, &peers, &mut self.seen_acts, &mut self.seen_done, last, inputs);
    }

    /// A growing part the media library has not seen yet, or a newer one after a break, goes into it once.
    fn sync_library_progress(&mut self, inputs: &[Input]) {
        for input in inputs {
            let Input::Progress { job, epoch, bytes } = input else { continue };
            let key = (job.clone(), *epoch);
            let check = self.captures.get_mut(&key).is_some_and(|r| {
                *bytes > 0 && (r.shown.is_none() || r.checked.elapsed() >= Duration::from_millis(500))
            });
            if !check {
                continue;
            }
            let (found, prev) = match self.captures.get_mut(&key) {
                Some(r) => {
                    r.checked = Instant::now();
                    let files = r.files.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    (newest_recorded(&r.folder, &files), r.shown.clone())
                }
                None => (None, None),
            };
            if let Some(path) = found {
                if prev.as_deref() != Some(path.as_path()) {
                    if let Some(r) = self.captures.get_mut(&key) {
                        r.shown = Some(path);
                    }
                    self.core.keep_downloads();
                }
            }
        }
    }

    fn use_inputs(&mut self, inputs: &mut Vec<Input>) {
        let info = self.core.provider.logins();
        // The playlist ids in a login row are not the provider's source_key; carry the map so the coordinator's
        // job.source (a playlist id) finds the login row its viewers and stream budget are keyed by.
        inputs.push(Input::Logins(login_pairs(&info)));
        let view = crate::logins::view(self.core.as_ref());
        let Some(list) = view["logins"].as_array() else { return };
        for l in list {
            let playlists: Vec<&str> = l["playlists"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let Some((key, _, _)) = info.iter().find(|(_, _, ps)| ps.iter().any(|p| playlists.contains(&p.as_str()))) else { continue };
            let allowed = self.core.provider.streams_allowed(key);
            let viewers: Vec<Viewer> = l["ours"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|r| r["blocks"].as_bool() == Some(true) || matches!(r["kind"].as_str(), Some("play" | "preview")))
                .filter_map(|r| {
                    let (source, stream) = split_play_key(r["key"].as_str().unwrap_or(""));
                    Some(Viewer {
                        who: Who {
                            device: r["device"].as_str()?.to_string(),
                            name: r["name"].as_str().unwrap_or("").to_string(),
                            profile: r["who"]["id"].as_str().unwrap_or("").to_string(),
                        },
                        source,
                        stream,
                        key: r["key"].as_str().unwrap_or("").to_string(),
                    })
                })
                .collect();
            let reading = crate::logins::reading_of(l, &self.me);
            let in_use = reading.watching.saturating_add(reading.reserved).saturating_add(reading.ended);
            inputs.push(Input::Use { login: key.clone(), allowed, viewers, in_use, counted: reading.counted });
        }
    }

    fn carry(&mut self, act: Act) {
        match act {
            Act::Save { key, value } => self.core.link.keep("rec", &key, Some(value)),
            Act::Claim { lease, until } => {
                let mut value = serde_json::to_value(&lease).unwrap_or(Value::Null);
                value["until"] = json!(until);
                self.core.link.keep("rec", &format!("lease|{}", lease.job), Some(value));
                self.send_near(json!({ "type": "rec.lease", "lease": lease }));
            }
            Act::Heartbeat { lease, at, parts, bytes } => {
                let job = lease.job.clone();
                let value = json!({
                    "job": job, "holder": lease.holder, "epoch": lease.epoch, "at": at, "parts": parts, "bytes": bytes
                });
                self.core.link.keep("rec", &format!("hb|{job}"), Some(value.clone()));
                let mut near = value;
                near["type"] = json!("rec.heartbeat");
                self.send_near(near);
            }
            Act::Start { job, device, epoch, replay } => {
                if device != self.me {
                    return;
                }
                if Coordinator::uses_stream(&job) {
                    let key = capture_key(&job, replay);
                    let id = epoch.to_string();
                    let session = format!("rec|{}|{}", job.id, epoch);
                    let pane = crate::logins::Reserving {
                        id: id.clone(), key: key.clone(), playlist: job.source.clone(),
                        title: job.title.clone(), detail: String::new(), live: !replay,
                    };
                    let allow = crate::logins::reserve(self.core.as_ref(), &session, &[pane]);
                    if !allow.is_some_and(|a| a.iter().any(|x| x == &id)) {
                        feed(Input::CaptureRefused { job: job.id.clone(), epoch });
                        return;
                    }
                    if let Some(login) = self.core.api.login_of_playlist(self.core.as_ref(), &job.source) {
                        crate::logins::bound_opening(self.core.as_ref(), &login, &key);
                    }
                }
                self.start_capture(job, epoch, replay);
            }
            Act::Stop { job, epoch, why } => self.stop_capture(&job, epoch, why),
            Act::Ask { job, to, round, title, at } => {
                let round = match round {
                    Clash::Soon => "soon",
                    Clash::Now => "now",
                };
                for device in to {
                    // Persisted where every device reads it, and sent near; the watcher's record_inputs turns it into
                    // an ask for its own coordinator.
                    let value = json!({ "job": job, "title": title, "round": round, "at": at, "device": device });
                    self.core.link.keep("rec", &format!("ask|{job}|{device}"), Some(value.clone()));
                    self.send_near(json!({
                        "type": "rec.clash", "job": job, "title": title, "round": round, "at": at, "device": device
                    }));
                }
            }
            Act::Release { job, device, key, by } => {
                let core = self.core.clone();
                std::thread::spawn(move || {
                    let body = json!({ "k": key, "device": device, "by": by });
                    let ok = serde_json::to_vec(&body).ok().and_then(|text| {
                        let (_, answer) = crate::logins::stop(core.as_ref(), Some(text.as_slice()));
                        Some(answer["ok"].as_bool() == Some(true))
                    }).unwrap_or(false);
                    feed(Input::Released { job, device, key, ok });
                });
            }
            Act::Free { job, epoch } => {
                crate::logins::release_reserved(self.core.as_ref(), &format!("rec|{job}|{epoch}"));
            }
            Act::Follow { job, device } => {
                let value = json!({ "job": job, "device": device });
                self.core.link.keep("rec", &format!("follow|{job}|{device}"), Some(value));
                if device == self.me {
                    self.follow_local(&job);
                }
            }
            Act::Warn { job, free, low } => {
                eprintln!("recordings: job {job} has {free} bytes left, below {low}; keeping what is written");
                self.core.link.keep("rec", &format!("warn|{job}"), Some(json!({ "job": job, "low": low })));
            }
            Act::Part(part) => {
                let key = format!("part|{}|{}|{}", part.job, part.device, part.epoch);
                if let Ok(value) = serde_json::to_value(&part) {
                    self.core.link.keep("rec", &key, Some(value));
                    self.send_near(json!({ "type": "rec.part", "part": part }));
                    self.core.keep_downloads();
                }
            }
            Act::Done(finished) => {
                if let Ok(value) = serde_json::to_value(&finished) {
                    if self.core.link.keep_ok("rec", &format!("done|{}", finished.job), Some(value)) {
                        self.unsaved_done.remove(&finished.job);
                        self.send_near(json!({ "type": "rec.done", "job": finished.job, "parts": finished.parts, "state": finished.state }));
                        self.core.keep_downloads();
                    } else {
                        self.unsaved_done.insert(finished.job.clone(), finished);
                    }
                }
            }
            Act::Control { job, action, holder, by } => {
                if let Some(device) = holder.filter(|d| d != &self.me) {
                    self.core.lan.command(&device, json!({ "type": "rec.control", "job": job, "action": action, "by": by }));
                }
            }
            Act::Unmark { job } => {
                if self.unsaved_done.contains_key(&job) {
                    // Keep the recovery marker until the finished record is actually on disk.
                    return;
                }
                if let Some(flag) = self.followers.remove(&job) {
                    flag.store(false, Ordering::SeqCst);
                }
                self.unmark(&job);
            }
            Act::Remove { key } => self.core.link.keep("rec", &key, None),
        }
    }

    fn send_near(&self, msg: Value) {
        for id in self.core.lan.near() {
            self.core.lan.command(&id, msg.clone());
        }
    }

    fn start_capture(&mut self, job: Job, epoch: u64, replay: bool) {
        let key = capture_key(&job, replay);
        let Some((url, agent)) = self.core.api.upstream(self.core.as_ref(), &key, false) else {
            feed(Input::Ended { job: job.id.clone(), device: self.me.clone(), epoch, root: String::new(), ending: Ending::Refused, files: Vec::new(), bytes: 0, why: Some("stream".into()) });
            return;
        };
        let headers: Vec<(String, String)> = if agent.is_empty() { Vec::new() } else { vec![("User-Agent".to_string(), agent)] };
        let folder = folder_of(&self.core);
        let _ = std::fs::create_dir_all(&folder);
        let root = crate::recordings_routes::remember_root(&self.core, &folder);
        self.begin_capture(job, epoch, url, headers, folder, root);
    }

    /// Starts one capture on this machine, records its exact files, and watches it to deliver its terminal result.
    fn begin_capture(&mut self, job: Job, epoch: u64, url: String, headers: Vec<(String, String)>, folder: PathBuf, root: String) {
        let _ = std::fs::create_dir_all(&folder);
        let at_local = job_time(job.at);
        let name = capture::name(&job.title, job.episode.as_deref(), &job.channel, &at_local);
        let stop = Arc::new(AtomicBool::new(false));
        let until = stop.clone();
        let why: Arc<Mutex<Option<StopWhy>>> = Arc::new(Mutex::new(None));
        let finished = Arc::new(AtomicBool::new(false));
        let files: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let (job_id, epoch_no) = (job.id.clone(), epoch);
        let lease = Lease { job: job.id.clone(), holder: self.me.clone(), epoch, until: Some(job.until) };
        // The exact file list is persisted before the worker may create its first file, and extended by its callback.
        self.write_active(Some(ActiveEntry { job: job_id.clone(), lease, folder: folder.to_string_lossy().to_string(), name: name.clone(), started: crate::link::now_ms(), files: Some(Vec::new()) }));
        let active_path = self.active_path.clone();
        let owned_map = crate::recordings_routes::owned_path(&self.core);
        let cb_folder = folder.clone();
        let cb_root = root.clone();
        let cb_job = job_id.clone();
        let cb_files = files.clone();
        let capture = capture::start_tracked(&url, &headers, &folder, &name, move || until.load(Ordering::Acquire), move |p| {
            feed(Input::Progress { job: job_id.clone(), epoch: epoch_no, bytes: p.bytes });
        }, move |path: &Path| {
            let rel = path.strip_prefix(&cb_folder).map(|r| r.to_string_lossy().to_string()).unwrap_or_else(|_| path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
            if rel.is_empty() {
                return;
            }
            let mut list = cb_files.lock().unwrap_or_else(|e| e.into_inner());
            if list.iter().any(|f| f == &rel) {
                return;
            }
            if let Some(id) = crate::recordings_routes::file_id_at(path) {
                crate::recordings_routes::remember_owned_at(&owned_map, &cb_root, &rel, &id);
            }
            list.push(rel.clone());
            drop(list);
            record_active_file(&active_path, &cb_job, epoch_no, &rel);
            feed(Input::Wake);
        });
        watch_capture(capture.clone(), why.clone(), finished.clone(), job.id.clone(), self.me.clone(), epoch, root.clone(), folder.clone());
        self.captures.insert((job.id.clone(), epoch), Running { capture: Some(capture), stop, finished, why, files, folder, root, name, job, epoch, shown: None, checked: Instant::now() });
    }

    fn stop_capture(&mut self, job: &str, epoch: u64, why: StopWhy) {
        let Some(running) = self.captures.remove(&(job.to_string(), epoch)) else { return };
        *running.why.lock().unwrap_or_else(|e| e.into_inner()) = Some(why);
        running.stop.store(true, Ordering::SeqCst);
        if let Some(capture) = running.capture.as_ref() {
            capture.stop();
        }
        if let Some(flag) = self.followers.remove(&running.job.id) {
            flag.store(false, Ordering::SeqCst);
        }
    }

    /// Follows the growing local part with `capture::follow`; called when a viewer of the recorded channel is
    /// moved onto the file instead of a second provider stream.
    fn follow_local(&mut self, job: &str) {
        if self.followers.contains_key(job) {
            return;
        }
        let Some(entry) = crate::link::read_kept::<Vec<ActiveEntry>>(&self.active_path)
            .unwrap_or_default()
            .into_iter()
            .find(|e| e.job == job)
        else {
            return;
        };
        let going = Arc::new(AtomicBool::new(true));
        let flag = going.clone();
        self.followers.insert(job.to_string(), going);
        std::thread::spawn(move || {
            let folder = PathBuf::from(&entry.folder);
            let path = match &entry.files {
                Some(files) => newest_recorded(&folder, files),
                None => std::fs::read_dir(&folder).ok().and_then(|dir| {
                    dir.flatten()
                        .filter(|e| e.file_name().to_string_lossy().starts_with(&entry.name))
                        .filter_map(|e| e.metadata().ok().map(|m| (e.path(), m.modified().ok())))
                        .max_by_key(|(_, t)| *t)
                        .map(|(p, _)| p)
                }),
            };
            let Some(path) = path else { return };
            if let Ok(mut f) = capture::follow(&path, None, flag.clone()) {
                let mut buf = [0u8; 64 * 1024];
                loop {
                    match std::io::Read::read(&mut f, &mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    if !flag.load(Ordering::Acquire) {
                        break;
                    }
                }
            }
        });
    }

    fn flush_unsaved(&mut self) {
        let jobs: Vec<String> = self.unsaved_done.keys().cloned().collect();
        for job in jobs {
            let Some(finished) = self.unsaved_done.get(&job).cloned() else { continue };
            let Ok(value) = serde_json::to_value(&finished) else { continue };
            if self.core.link.keep_ok("rec", &format!("done|{job}"), Some(value)) {
                self.unsaved_done.remove(&job);
                self.send_near(json!({ "type": "rec.done", "job": finished.job, "parts": finished.parts, "state": finished.state }));
                self.core.keep_downloads();
                if let Some(flag) = self.followers.remove(&job) {
                    flag.store(false, Ordering::SeqCst);
                }
                self.unmark(&job);
            }
        }
    }

    fn write_active(&mut self, entry: Option<ActiveEntry>) {
        {
            let _guard = ACTIVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut all = crate::link::read_kept::<Vec<ActiveEntry>>(&self.active_path).unwrap_or_default();
            if let Some(e) = entry {
                all.retain(|x| x.job != e.job);
                all.push(e);
            }
            write_active_entries(&self.active_path, &all);
        }
        self.core.keep_downloads();
    }

    fn unmark(&mut self, job: &str) {
        {
            let _guard = ACTIVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut all = crate::link::read_kept::<Vec<ActiveEntry>>(&self.active_path).unwrap_or_default();
            all.retain(|x| x.job != job);
            write_active_entries(&self.active_path, &all);
        }
        self.core.keep_downloads();
    }
}

/// Delivers a capture's terminal result to the coordinator as soon as the worker exits, with or without a stop request.
fn watch_capture(capture: Capture, why: Arc<Mutex<Option<StopWhy>>>, finished: Arc<AtomicBool>, job: String, me: String, epoch: u64, root: String, folder: PathBuf) {
    let _ = std::thread::Builder::new().name("jasktv-capture-watch".into()).spawn(move || {
        let (end, paths, bytes) = capture.clone().wait();
        let reason_why = *why.lock().unwrap_or_else(|e| e.into_inner());
        let (ending, reason) = match reason_why {
            Some(w) => stop_ending(end, w),
            None => natural_ending(end),
        };
        let ending = match (ending, capture.duration_ms()) {
            (Ending::Done, Some(ms)) => Ending::DoneWithDuration(ms),
            _ => ending,
        };
        let files: Vec<(String, u64)> = paths
            .iter()
            .map(|p| {
                let len = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                let rel = p.strip_prefix(&folder).map(|r| r.to_string_lossy().to_string()).unwrap_or_else(|_| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
                (rel, len)
            })
            .filter(|(rel, _)| !rel.is_empty())
            .collect();
        finished.store(true, Ordering::Release);
        feed(Input::Ended { job, device: me, epoch, root, ending, files, bytes, why: reason });
    });
}

fn job_time(at: i64) -> String {
    let day = at.div_euclid(86_400_000);
    let (y, m, d) = jasktv_engine::live::events::date(day);
    let mins = at.rem_euclid(86_400_000) / 60_000;
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", mins / 60, mins % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_800_000_000_000;
    const HOUR: i64 = 3_600_000;

    fn who(device: &str, name: &str) -> Who {
        Who { device: device.into(), name: name.into(), profile: "main".into() }
    }

    fn job(id: &str, at: i64, source: &str, stream: &str) -> Job {
        Job {
            id: id.into(),
            rule: format!("r-{id}"),
            title: format!("Show {id}"),
            source: source.into(),
            stream: stream.into(),
            channel: format!("Ch {stream}"),
            at,
            end: at + HOUR,
            from: at - 2 * MIN,
            until: at + HOUR + 5 * MIN,
            ..Default::default()
        }
    }

    fn rule(id: &str, kind: super::super::Kind, key: &str, at: i64) -> Rule {
        Rule {
            id: id.into(),
            kind,
            key: key.into(),
            title: key.into(),
            source: "src".into(),
            stream: "one".into(),
            channel: "Ch".into(),
            at,
            end: at + HOUR,
            by: who("main", "Sam"),
            ..Default::default()
        }
    }

    fn airing(title: &str, episode: Option<&str>, at: i64) -> Airing {
        Airing { title: title.into(), episode: episode.map(Into::into), source: "src".into(), stream: "one".into(), channel: "Ch".into(), at, end: at + HOUR, ..Default::default() }
    }

    fn ready(me: &str, jobs: Vec<Job>, now: i64) -> Coordinator {
        let mut c = Coordinator::new(me);
        c.step(now, &[
            Input::Fleet(Fleet { main: "main".into(), ..Default::default() }),
            Input::Devices(vec![
                Recorder { id: "main".into(), kind: Device::Desktop, able: true, main: true, free: 0, folder: true },
                Recorder { id: "phone".into(), kind: Device::Phone, able: true, main: false, free: ROOM, folder: true },
                Recorder { id: "tv".into(), kind: Device::Tv, able: true, main: false, free: ROOM, folder: true },
            ]),
            Input::Jobs(jobs),
            used("src", 1, vec![]),
        ]);
        c
    }

    fn used(login: &str, allowed: usize, viewers: Vec<Viewer>) -> Input {
        let in_use = viewers.len();
        Input::Use { login: login.into(), allowed, viewers, in_use, counted: None }
    }

    fn busy(login: &str, allowed: usize, viewers: Vec<Viewer>, in_use: usize, counted: Option<usize>) -> Input {
        Input::Use { login: login.into(), allowed, viewers, in_use, counted }
    }

    fn watcher(device: &str, source: &str, stream: &str) -> Viewer {
        Viewer { who: who(device, device), source: source.into(), stream: stream.into(), key: format!("live|{source}|{stream}") }
    }

    fn has_start(acts: &[Act], job: &str) -> Option<u64> {
        acts.iter().find_map(|a| match a {
            Act::Start { job: j, epoch, .. } if j.id == job => Some(*epoch),
            _ => None,
        })
    }

    #[test]
    fn pads_come_from_the_rule_two_minutes_before_five_after_and_thirty_for_sport() {
        let mut c = Coordinator::new("main");
        let r = rule("r1", super::super::Kind::Once, "Film", T0);
        c.step(T0 - HOUR, &[Input::Rules { rules: vec![r.clone()], airings: vec![], done: vec![] }]);
        let hidden = c.jobs.get("once|r1").expect("once rule job");
        assert_eq!((hidden.from, hidden.until), (T0 - 2 * MIN, T0 + HOUR + 5 * MIN));
        let mut sport = rule("r2", super::super::Kind::Once, "Match", T0);
        sport.id = "r2".into();
        let mut a = airing("Match", None, T0);
        a.sport = true;
        let mut c2 = Coordinator::new("main");
        c2.step(T0 - HOUR, &[Input::Rules { rules: vec![sport], airings: vec![a], done: vec![] }]);
        let got = c2.jobs.get("once|r2").expect("sport job");
        assert_eq!((got.from, got.until), (T0 - 2 * MIN, T0 + HOUR + 30 * MIN));
    }

    #[test]
    fn a_silent_recorder_is_taken_over_with_a_higher_epoch_and_both_parts_are_kept_in_order() {
        let j = job("j1", T0, "src", "one");
        let mut main = ready("main", vec![j.clone()], T0 - HOUR);
        let first = main.step(T0, &[]);
        let e1 = has_start(&first, "j1").expect("main starts");
        assert_eq!(e1, 1);
        let lease = main.leases.get("j1").cloned().unwrap();
        assert!(first.iter().any(|a| matches!(a, Act::Claim { .. })));
        // main goes silent: phone takes over 90 s later with a higher epoch.
        let mut phone = ready("phone", vec![j.clone()], T0 - HOUR);
        phone.step(T0, &[Input::Heartbeat { lease: lease.clone(), at: T0, parts: vec![], bytes: 0 }]);
        assert!(phone.step(T0 + 30_000, &[]).iter().all(|a| has_start(std::slice::from_ref(a), "j1").is_none()));
        let take = phone.step(T0 + 90_000, &[]);
        let e2 = has_start(&take, "j1").expect("phone takes over");
        assert!(e2 > e1, "higher epoch");
        assert!(take.iter().any(|a| matches!(a, Act::Claim { lease, .. } if lease.epoch == e2)));
        // main finishes its part when it sees the higher epoch, keeps the file.
        let seen = main.step(T0 + 100_000, &[Input::Heartbeat { lease: Lease { job: "j1".into(), holder: "phone".into(), epoch: e2, until: None }, at: 0, parts: vec![], bytes: 0 }]);
        assert!(main.runs().get("j1").unwrap().stopped);
        let stopped = seen.iter().any(|a| matches!(a, Act::Stop { job, epoch, why: StopWhy::Overruled } if job == "j1" && *epoch == e1));
        assert!(stopped);
        let end1 = main.step(T0 + 101_000, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e1, root: String::new(), ending: Ending::Asked, files: vec![("show.ts".into(), 1880)], bytes: 1880, why: None }]);
        let part1 = end1.iter().find_map(|a| match a { Act::Part(p) => Some(p.clone()), _ => None }).expect("main part listed");
        // phone receives the first part and finishes later; both files are listed in order.
        phone.step(T0 + 102_000, &[Input::Part(part1.clone())]);
        let end2 = phone.step(j.until, &[Input::Ended { job: "j1".into(), device: "phone".into(), epoch: e2, root: String::new(), ending: Ending::Done, files: vec![("show.phone.ts".into(), 3760)], bytes: 3760, why: None }]);
        let done = end2.iter().find_map(|a| match a { Act::Done(f) => Some(f.clone()), _ => None }).expect("phone done");
        assert_eq!(done.parts.len(), 2);
        assert_eq!(done.parts[0].device, "main");
        assert_eq!(done.parts[1].device, "phone");
        assert!(done.parts[0].started <= done.parts[1].started);
        assert_ne!(done.parts[0].file, done.parts[1].file);
    }

    #[test]
    fn split_brain_stops_the_lower_priority_device_and_keeps_both_parts_in_order() {
        let j = job("j1", T0, "src", "one");
        // Partitioned devices, each with only itself in its view, both start at T0 with epoch 1.
        let solo = |me: &str| {
            let mut c = Coordinator::new(me);
            c.step(T0 - HOUR, &[
                Input::Fleet(Fleet::default()),
                Input::Devices(vec![Recorder { id: me.into(), kind: if me == "main" { Device::Desktop } else { Device::Phone }, able: true, main: false, free: ROOM, folder: true }]),
                Input::Jobs(vec![j.clone()]),
                used("src", 1, vec![]),
            ]);
            c
        };
        let mut main = solo("main");
        let mut phone = solo("phone");
        let a = main.step(T0, &[]);
        let b = phone.step(T0, &[]);
        let e_main = has_start(&a, "j1").expect("main starts");
        let e_phone = has_start(&b, "j1").expect("phone starts");
        assert_eq!((e_main, e_phone), (1, 1));
        let lm = Lease { job: "j1".into(), holder: "main".into(), epoch: e_main, until: None };
        let lp = Lease { job: "j1".into(), holder: "phone".into(), epoch: e_phone, until: None };
        // Each hears the other's heartbeat; deterministic order keeps main, phone stops.
        main.step(T0 + 1000, &[Input::Heartbeat { lease: lp.clone(), at: 0, parts: vec![], bytes: 0 }]);
        let phone_acts = phone.step(T0 + 1000, &[Input::Heartbeat { lease: lm.clone(), at: 0, parts: vec![], bytes: 0 }]);
        assert!(phone_acts.iter().any(|x| matches!(x, Act::Stop { job, why: StopWhy::Overruled, .. } if job == "j1")));
        assert!(!main.runs().get("j1").unwrap().stopped);
        let p1 = main.step(T0 + 1000, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e_main, root: String::new(), ending: Ending::Done, files: vec![("a.ts".into(), 188)], bytes: 188, why: None }]);
        let part_main = p1.iter().find_map(|x| match x { Act::Part(p) => Some(p.clone()), Act::Done(f) => f.parts.first().cloned(), _ => None }).unwrap();
        let p2 = phone.step(T0 + 2000, &[Input::Ended { job: "j1".into(), device: "phone".into(), epoch: e_phone, root: String::new(), ending: Ending::Asked, files: vec![("b.ts".into(), 376)], bytes: 376, why: None }]);
        let part_phone = p2.iter().find_map(|x| match x { Act::Part(p) => Some(p.clone()), _ => None }).unwrap();
        let done = main.finished().get("j1").cloned().or_else(|| p1.iter().find_map(|x| match x { Act::Done(f) => Some(f.clone()), _ => None }));
        // main finished as whole before seeing phone's part; the late Part record merges both files and republishes Done.
        let f = done.unwrap();
        assert_eq!(f.parts.len(), 1);
        let merged = main.step(T0 + 3000, &[Input::Part(part_phone.clone())]);
        assert!(merged.iter().any(|x| matches!(x, Act::Done(f) if f.parts.len() == 2)), "late part republishes done");
        let f = main.finished().get("j1").cloned().unwrap();
        assert_eq!(f.parts.len(), 2);
        assert_eq!(f.parts[0].file, "a.ts");
        assert_eq!(f.parts[1].file, "b.ts");
    }

    #[test]
    fn two_jobs_at_once_with_one_stream_start_one_capture_and_not_two() {
        let mut c = ready("main", vec![job("a", T0, "src", "one"), job("b", T0, "src", "two")], T0 - HOUR);
        let acts = c.step(T0, &[used("src", 1, vec![])]);
        let starts: Vec<_> = acts.iter().filter(|a| matches!(a, Act::Start { .. })).collect();
        assert_eq!(starts.len(), 1, "one stream means one recording");
        let first = c.runs().get("a").unwrap();
        let second = c.runs().get("b").unwrap();
        assert_eq!((first.status, second.status), (Status::Recording, Status::Waiting));
        assert_eq!(second.why.as_deref(), Some("stream"));
        // With two streams allowed both can go at once.
        let mut c2 = ready("main", vec![job("a", T0, "src", "one"), job("b", T0, "src", "two")], T0 - HOUR);
        let both = c2.step(T0, &[used("src", 2, vec![])]);
        assert_eq!(both.iter().filter(|a| matches!(a, Act::Start { .. })).count(), 2);
    }

    #[test]
    fn a_clash_asks_every_device_at_five_and_one_minutes_and_no_answer_records() {
        let j = job("j1", T0, "src", "one");
        let mut c = ready("main", vec![j.clone()], T0 - HOUR);
        let v = vec![watcher("tv", "src", "other")];
        let soon = T0 - 2 * MIN - 5 * MIN;
        let acts = c.step(soon, &[used("src", 1, v.clone())]);
        let ask = acts.iter().find_map(|a| match a { Act::Ask { to, round: Clash::Soon, .. } => Some(to.clone()), _ => None }).expect("5 min ask");
        assert_eq!(ask, vec!["tv".to_string()]);
        // Not asked twice in the same round; one minute before padded start asked again, no answer means record.
        assert!(c.step(soon + 1000, &[]).iter().all(|a| !matches!(a, Act::Ask { .. })));
        let now_at = T0 - 2 * MIN - MIN;
        let acts = c.step(now_at, &[]);
        assert!(acts.iter().any(|a| matches!(a, Act::Ask { round: Clash::Now, to, .. } if to == &vec!["tv".to_string()])));
        assert!(acts.iter().all(|a| !matches!(a, Act::Release { .. })), "the watcher keeps the whole advertised minute");
        // At the padded start with no answer the release goes to the key the watcher really plays, and capture waits.
        let deadline = c.step(T0, &[]);
        assert!(deadline.iter().any(|a| matches!(a, Act::Release { device, key, .. } if device == "tv" && key == "live|src|other")));
        assert!(has_start(&deadline, "j1").is_none(), "capture waits for the stop confirmation");
        let start = c.step(T0, &[
            Input::Released { job: "j1".into(), device: "tv".into(), key: "live|src|other".into(), ok: true },
            used("src", 1, vec![]),
        ]);
        assert!(has_start(&start, "j1").is_some(), "no answer records once the watcher really let go");
        // With a spare stream there is no clash and no ask.
        let mut c2 = ready("main", vec![j.clone()], T0 - HOUR);
        let quiet = c2.step(soon, &[used("src", 2, v)]);
        assert!(quiet.iter().all(|a| !matches!(a, Act::Ask { .. })));
    }

    #[test]
    fn a_viewer_discovered_at_the_start_is_asked_and_not_stopped_until_their_answer_time() {
        let j = job("j1", T0, "src", "one");
        let from = j.from;
        let mut c = ready("main", vec![j], T0 - HOUR);
        let ask = c.step(from, &[used("src", 1, vec![watcher("tv", "src", "other")])]);
        assert!(ask.iter().any(|a| matches!(a, Act::Ask { round: Clash::Now, to, .. } if to == &vec!["tv".to_string()])));
        assert!(ask.iter().all(|a| !matches!(a, Act::Release { .. })), "a newly seen viewer was stopped in the same pass");
        assert!(c.step(from + 30_000, &[]).iter().all(|a| !matches!(a, Act::Release { .. })), "stopped before the answer time");
        let late = c.step(from + NOW, &[]);
        assert!(late.iter().any(|a| matches!(a, Act::Release { device, .. } if device == "tv")));
    }

    #[test]
    fn keep_watching_at_five_defers_to_one_minute_and_at_one_minute_cancels_and_tries_the_next_airing() {
        let r = rule("s1", super::super::Kind::Series, "Show", T0);
        let a1 = airing("Show", Some("E1"), T0);
        let a2 = airing("Show", Some("E1"), T0 + 2 * HOUR);
        let mut c = Coordinator::new("main");
        c.step(T0 - HOUR, &[
            Input::Fleet(Fleet { main: "main".into(), ..Default::default() }),
            Input::Rules { rules: vec![r], airings: vec![a2, a1], done: vec![] },
        ]);
        let j = c.jobs.get("series|Show|episode:E1").cloned().expect("job");
        assert_eq!(j.at, T0);
        let soon = j.from - SOON;
        c.step(soon, &[used("src", 1, vec![watcher("tv", "src", "other")])]);
        let keep = c.step(soon + 1000, &[Input::Answer { job: j.id.clone(), device: "tv".into(), choice: Answer::Keep, by: who("tv", "Ann") }]);
        assert!(keep.iter().all(|a| !matches!(a, Act::Done(f) if f.state == JobState::Missed)), "5 min keep only defers");
        assert_eq!(c.jobs.get(&j.id).unwrap().at, T0);
        let now_at = j.from - NOW;
        c.step(now_at, &[]);
        let cancel = c.step(now_at + 1000, &[Input::Answer { job: j.id.clone(), device: "tv".into(), choice: Answer::Keep, by: who("tv", "Ann") }]);
        assert!(cancel.iter().any(|a| matches!(a, Act::Done(f) if f.state == JobState::Missed && f.by.name == "Ann")));
        let next = c.jobs.get(&j.id).cloned().expect("another airing chosen");
        assert_eq!(next.at, T0 + 2 * HOUR, "the later airing stands in");
        assert_eq!((next.from, next.until), (T0 + 2 * HOUR - 2 * MIN, T0 + 3 * HOUR + 5 * MIN));
    }

    #[test]
    fn keep_watching_with_archive_queues_a_replay_after_the_programme_when_the_login_is_free() {
        let mut j = job("j1", T0, "src", "one");
        j.archive = true;
        let mut c = ready("main", vec![j], T0 - HOUR);
        // No viewers yet: cancel explicitly at the one-minute mark.
        let now_at = T0 - 2 * MIN - MIN;
        c.step(now_at, &[used("src", 1, vec![watcher("tv", "src", "other")])]);
        c.step(now_at + 1000, &[Input::Answer { job: "j1".into(), device: "tv".into(), choice: Answer::Keep, by: who("tv", "Ann") }]);
        let r = c.runs().get("j1").unwrap();
        assert_eq!(r.status, Status::Replay);
        assert!(c.jobs.contains_key("j1"));
        // Still watched when the programme ends: replay waits.
        let busy = c.step(T0 + HOUR + 1, &[used("src", 1, vec![watcher("tv", "src", "other")])]);
        assert!(has_start(&busy, "j1").is_none());
        let free = c.step(T0 + HOUR + 2, &[used("src", 1, vec![])]);
        let start = free.iter().find_map(|a| match a { Act::Start { job, replay, .. } if job.id == "j1" => Some(*replay), _ => None }).expect("replay starts when login free");
        assert!(start);
    }

    #[test]
    fn an_answer_to_record_releases_the_watcher_and_starts_within_the_spare() {
        let j = job("j1", T0, "src", "one");
        let mut c = ready("main", vec![j], T0 - HOUR);
        let now_at = T0 - 2 * MIN - MIN;
        c.step(now_at - 5000, &[used("src", 1, vec![watcher("tv", "src", "other")])]);
        let ans = c.step(now_at, &[Input::Answer { job: "j1".into(), device: "tv".into(), choice: Answer::Record, by: who("tv", "Ann") }]);
        assert!(ans.iter().any(|a| matches!(a, Act::Release { device, key, .. } if device == "tv" && key == "live|src|other")));
        assert!(c.step(T0, &[]).iter().all(|a| !matches!(a, Act::Start { .. })), "an unconfirmed stop still blocks");
        let start = c.step(T0 + 1, &[
            Input::Released { job: "j1".into(), device: "tv".into(), key: "live|src|other".into(), ok: true },
            used("src", 1, vec![]),
        ]);
        assert!(has_start(&start, "j1").is_some());
    }

    #[test]
    fn everyone_can_stop_or_overrule_anyone_and_who_did_is_kept() {
        let j = job("j1", T0, "src", "one");
        let mut c = ready("main", vec![j], T0 - HOUR);
        let start = c.step(T0, &[]);
        let e = has_start(&start, "j1").unwrap();
        let stop = c.step(T0 + 10_000, &[Input::Control { job: "j1".into(), action: Control::Stop, by: who("phone", "Ann") }]);
        assert!(stop.iter().any(|a| matches!(a, Act::Stop { job, .. } if job == "j1")));
        assert!(stop.iter().any(|a| matches!(a, Act::Save { key, value } if key.starts_with("act|") && value["by"]["name"] == "Ann")));
        assert_eq!(c.history().last().unwrap().by.name, "Ann");
        c.step(T0 + 11_000, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e, root: String::new(), ending: Ending::Asked, files: vec![("one.ts".into(), 188)], bytes: 188, why: None }]);
        assert_eq!(c.finished().get("j1").unwrap().by.name, "Ann");
        // Another person overrules the stop while the airing is still on: latest action wins and is recorded.
        let back = c.step(T0 + 12_000, &[Input::Control { job: "j1".into(), action: Control::Overrule, by: who("tv", "Bob") }]);
        assert!(back.iter().any(|a| matches!(a, Act::Save { value, .. } if value["by"]["name"] == "Bob")));
        let e2 = has_start(&back, "j1").expect("overruled job records again as a new part");
        assert!(e2 > e);
        assert!(c.step(T0 + 13_000, &[]).iter().all(|a| has_start(std::slice::from_ref(a), "j1").is_none()));
        assert_eq!(c.history().last().unwrap().by.name, "Bob");
    }

    #[test]
    fn a_watcher_on_the_recorded_channel_is_asked_and_released_before_the_single_stream_starts() {
        let j = job("j1", T0, "src", "one");
        let from = j.from;
        let mut c = ready("main", vec![j], T0 - HOUR);
        let same = watcher("tv", "src", "one");
        // With no growing-file handoff yet, the same-channel watcher is a blocker: asked, released, then one stream starts.
        let acts = c.step(from - SOON, &[used("src", 1, vec![same.clone()])]);
        assert!(acts.iter().any(|a| matches!(a, Act::Ask { to, round: Clash::Soon, .. } if to == &vec!["tv".to_string()])));
        assert!(acts.iter().all(|a| !matches!(a, Act::Follow { .. })));
        let asked = c.step(from - NOW, &[]);
        assert!(asked.iter().any(|a| matches!(a, Act::Ask { round: Clash::Now, .. })));
        assert!(asked.iter().all(|a| !matches!(a, Act::Release { .. })), "the watch gets the response minute");
        let rel = c.step(from, &[used("src", 1, vec![same])]);
        assert!(rel.iter().any(|a| matches!(a, Act::Release { device, key, .. } if device == "tv" && key == "live|src|one")));
        assert!(has_start(&rel, "j1").is_none());
        let start = c.step(from + 1, &[
            Input::Released { job: "j1".into(), device: "tv".into(), key: "live|src|one".into(), ok: true },
            used("src", 1, vec![]),
        ]);
        assert!(start.iter().any(|a| matches!(a, Act::Start { job, .. } if job.id == "j1")));
        assert!(start.iter().all(|a| !matches!(a, Act::Follow { .. })));
        let watch = c.step(from + 5000, &[Input::Watch { device: "phone".into(), source: "src".into(), stream: "one".into() }]);
        assert!(watch.iter().all(|a| !matches!(a, Act::Follow { .. })));
    }

    #[test]
    fn disk_warns_once_at_the_limit_ends_whole_when_full_and_deletes_nothing() {
        let j = job("j1", T0, "src", "one");
        let mut c = ready("main", vec![j], T0 - HOUR);
        let start = c.step(T0, &[]);
        let e = has_start(&start, "j1").unwrap();
        let low = Fleet::default().low();
        let warn = c.step(T0 + 1000, &[Input::Disk { free: Some(low) }]);
        let warns: Vec<_> = warn.iter().filter(|a| matches!(a, Act::Warn { .. })).collect();
        assert_eq!(warns.len(), 1);
        let again = c.step(T0 + 2000, &[Input::Disk { free: Some(low - 100) }]);
        assert!(again.iter().all(|a| !matches!(a, Act::Warn { .. })), "warned once");
        let full = c.step(T0 + 3000, &[Input::Disk { free: Some(0) }]);
        assert!(full.iter().any(|a| matches!(a, Act::Stop { why: StopWhy::Disk, .. })));
        assert!(full.iter().all(|a| !matches!(a, Act::Save { key, .. } if key.starts_with("delete"))));
        let ended = c.step(T0 + 4000, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e, root: String::new(), ending: Ending::Full, files: vec![("one.ts".into(), 376)], bytes: 376, why: None }]);
        let done = ended.iter().find_map(|a| match a { Act::Done(f) => Some(f.clone()), _ => None }).unwrap();
        assert_eq!(done.state, JobState::Part);
        assert_eq!(done.why.as_deref(), Some("disk"));
        assert_eq!(done.parts.len(), 1, "the part is kept");
    }

    #[test]
    fn jobs_cross_midnight_and_a_daylight_saving_jump_without_double_start() {
        let midnight = T0.div_euclid(24 * 60 * MIN) * 24 * 60 * MIN + 24 * 60 * MIN;
        let at = midnight - 10 * MIN;
        let mut j = job("j1", at, "src", "one");
        j.end = midnight + 60 * MIN;
        j.from = at - 2 * MIN;
        j.until = j.end + 5 * MIN;
        let mut c = ready("main", vec![j.clone()], at - HOUR);
        let start = c.step(j.from, &[]);
        let e = has_start(&start, "j1").unwrap();
        // Across midnight and a local clock jump (DST): unix ms keep moving, no second start.
        let after = c.step(midnight + 30 * MIN, &[]);
        assert!(has_start(&after, "j1").is_none());
        assert_eq!(c.leases.get("j1").unwrap().epoch, e);
        let end = c.step(j.until, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e, root: String::new(), ending: Ending::Done, files: vec![("one.ts".into(), 188)], bytes: 188, why: None }]);
        assert!(end.iter().any(|a| matches!(a, Act::Done(f) if f.state == JobState::Whole)));
    }

    #[test]
    fn a_device_asleep_for_an_hour_misses_the_job_and_never_starts_it_late() {
        let j = job("j1", T0, "src", "one");
        let mut c = ready("main", vec![j.clone()], T0 - HOUR);
        // Wakes after the whole padded window: no start, no path created, missed is recorded once.
        let acts = c.step(T0 + HOUR + 30 * MIN, &[]);
        assert!(has_start(&acts, "j1").is_none());
        assert!(acts.iter().any(|a| matches!(a, Act::Done(f) if f.state == JobState::Missed)));
        assert_eq!(c.runs().get("j1").unwrap().status, Status::Done);
        // A device that was recording, sleeps for an hour and wakes sees a higher epoch and keeps its part.
        let mut main = ready("main", vec![j.clone()], T0 - HOUR);
        let first = main.step(T0, &[]);
        let e = has_start(&first, "j1").unwrap();
        let wake = main.step(T0 + HOUR + 30 * MIN, &[Input::Heartbeat { lease: Lease { job: "j1".into(), holder: "phone".into(), epoch: e + 1, until: None }, at: 0, parts: vec![], bytes: 0 }]);
        assert!(wake.iter().any(|a| matches!(a, Act::Stop { why: StopWhy::Overruled, .. })) || main.runs().get("j1").unwrap().stopped);
        let ended = main.step(T0 + HOUR + 30 * MIN + 1, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e, root: String::new(), ending: Ending::Asked, files: vec![("late.ts".into(), 188)], bytes: 188, why: None }]);
        assert!(ended.iter().any(|a| matches!(a, Act::Part(p) if p.file == "late.ts")));
    }

    #[test]
    fn restart_in_the_middle_keeps_the_first_part_and_starts_a_new_one() {
        let j = job("j1", T0, "src", "one");
        let mut first = ready("main", vec![j.clone()], T0 - HOUR);
        let start = first.step(T0, &[]);
        let e1 = has_start(&start, "j1").unwrap();
        let lease = first.leases.get("j1").cloned().unwrap();
        let old_part = Part { job: "j1".into(), index: 1, device: "main".into(), epoch: e1, root: String::new(), file: "before.ts".into(), bytes: 1000, started: T0, ended: T0 + 5 * MIN, state: PartState::Part, why: Some("restart".into()) };
        // A new coordinator after a restart at T0 + 10 min recovers the active marker and its part.
        let mut again = ready("main", vec![j.clone()], T0 - HOUR);
        let rec = again.step(T0 + 10 * MIN, &[Input::Recovered { job: "j1".into(), device: "main".into(), lease: Some(lease), parts: vec![old_part.clone()] }]);
        let e2 = has_start(&rec, "j1").expect("new capture after restart");
        assert!(e2 > e1, "restart claims a higher epoch");
        let end = again.step(T0 + 20 * MIN, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e2, root: String::new(), ending: Ending::Asked, files: vec![("after.ts".into(), 2000)], bytes: 2000, why: None }]);
        let done = end.iter().find_map(|a| match a { Act::Done(f) => Some(f.clone()), _ => None }).expect("done with both parts");
        assert_eq!(done.parts.len(), 2);
        assert_eq!(done.parts[0].file, "before.ts");
        assert_eq!(done.parts[1].file, "after.ts");
        assert_eq!(done.parts[0].index, 1);
        assert_eq!(done.parts[1].index, 2);
    }

    #[test]
    fn heartbeat_is_written_at_most_once_a_minute_and_staleness_uses_the_local_clock() {
        let j = job("j1", T0, "src", "one");
        let mut c = ready("main", vec![j], T0 - HOUR);
        let start = c.step(T0, &[]);
        let beats_start = start.iter().filter(|a| matches!(a, Act::Heartbeat { .. })).count();
        assert_eq!(beats_start, 1);
        assert!(c.step(T0 + 30_000, &[]).iter().all(|a| !matches!(a, Act::Heartbeat { .. })));
        assert!(c.step(T0 + 59_999, &[]).iter().all(|a| !matches!(a, Act::Heartbeat { .. })));
        assert!(c.step(T0 + 60_000, &[]).iter().any(|a| matches!(a, Act::Heartbeat { .. })));
        // Another device's clock saying it is fresh (at far in the future) doesn't refresh our silence timer.
        let mut other = ready("phone", vec![job("j1", T0, "src", "one")], T0 - HOUR);
        other.step(T0 + 30_000, &[Input::Heartbeat {
            lease: Lease { job: "j1".into(), holder: "main".into(), epoch: 1, until: None },
            at: T0 + 10 * HOUR,
            parts: vec![],
            bytes: 0,
        }]);
        let acts = other.step(T0 + 30_000 + 90_000, &[]);
        assert!(has_start(&acts, "j1").is_some(), "silence measured on the receiving device's clock");
    }

    #[test]
    fn a_burst_of_progress_reports_leaves_only_the_latest_for_each_job_and_epoch_in_the_queue() {
        let _one = EVENT_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let _ = drain_events();
        feed(Input::Progress { job: "burst-a".into(), epoch: 3, bytes: 1 });
        feed(Input::Wake);
        for bytes in 2..=100 {
            feed(Input::Progress { job: "burst-a".into(), epoch: 3, bytes });
        }
        feed(Input::Progress { job: "burst-a".into(), epoch: 4, bytes: 7 });
        // Replacing a queued report keeps its place, so a later input cannot overtake it.
        let queued = drain_events();
        assert_eq!(queued.len(), 3, "a burst of 101 progress reports queued {} inputs", queued.len());
        assert!(matches!(&queued[0], Input::Progress { job, epoch: 3, bytes: 100 } if job.as_str() == "burst-a"), "{queued:?}");
        assert!(matches!(&queued[1], Input::Wake), "{queued:?}");
        assert!(matches!(&queued[2], Input::Progress { job, epoch: 4, bytes: 7 } if job.as_str() == "burst-a"), "{queued:?}");
    }

    #[test]
    fn an_unchanged_wake_copies_no_recording_records_but_a_change_copies_them_once() {
        let dir = std::env::temp_dir().join(format!("jasktv-run-records-{}-{}", std::process::id(), crate::link::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = crate::link::Link::load(dir.join("state.json"), "", 0, "full", vec![]);
        link.keep("rec", "rule|r1", Some(serde_json::json!({ "id": "r1" })));
        let mut last = None;
        RECORD_COPIES.with(|c| c.set(0));
        assert!(refresh_records(&link, &mut last));
        assert_eq!(RECORD_COPIES.with(|c| c.get()), 1, "the first read copies the records");
        RECORD_COPIES.with(|c| c.set(0));
        assert!(!refresh_records(&link, &mut last), "nothing changed");
        assert_eq!(RECORD_COPIES.with(|c| c.get()), 0, "an unchanged wake copied records again");
        assert_eq!(last.as_ref().map(Vec::len), Some(1));
        link.keep("rec", "hb|j1", Some(serde_json::json!({ "job": "j1" })));
        RECORD_COPIES.with(|c| c.set(0));
        assert!(refresh_records(&link, &mut last));
        assert_eq!(RECORD_COPIES.with(|c| c.get()), 2, "a changed set copies each record once");
        assert_eq!(last.as_ref().unwrap().iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["hb|j1", "rule|r1"]);
        link.keep("rec", "hb|j1", Some(serde_json::json!({ "job": "j1", "bytes": 9 })));
        RECORD_COPIES.with(|c| c.set(0));
        assert!(refresh_records(&link, &mut last), "a changed record is noticed");
        assert_eq!(RECORD_COPIES.with(|c| c.get()), 2);
        drop(link);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unchanged_wake_still_reports_the_device_with_its_current_room_and_folder() {
        let dir = std::env::temp_dir().join(format!("jasktv-run-device-{}-{}", std::process::id(), crate::link::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = crate::link::Link::load(dir.join("state.json"), "", 0, "full", vec![]);
        link.keep("rec", "fleet", Some(serde_json::json!({ "main": "main" })));
        let mut seen = std::collections::BTreeSet::new();
        let mut seen_done = BTreeMap::new();
        let mut last = None;
        let rec = |free: u64, folder: bool| Recorder { id: "phone".into(), kind: Device::Phone, able: true, main: false, free, folder };
        let device = |inputs: &[Input]| match inputs.iter().find_map(|i| match i { Input::Devices(d) => Some(d.to_vec()), _ => None }) {
            Some(d) if d.len() == 1 => d.into_iter().next(),
            _ => None,
        };
        let mut first = Vec::new();
        record_inputs_for(&link, "phone", rec(ROOM - 1, true), &mut seen, &mut seen_done, &mut last, &mut first);
        assert!(first.iter().any(|i| matches!(i, Input::Rules { .. })), "the first wake loads the records");
        let d = device(&first).expect("the first wake reports the device");
        assert_eq!((d.main, d.free, d.folder), (false, ROOM - 1, true), "the fleet record decides the main device");
        RECORD_COPIES.with(|c| c.set(0));
        let mut second = Vec::new();
        record_inputs_for(&link, "phone", rec(ROOM, false), &mut seen, &mut seen_done, &mut last, &mut second);
        assert_eq!(second.len(), 1, "an unchanged wake sends only the device");
        assert_eq!(RECORD_COPIES.with(|c| c.get()), 0, "an unchanged wake copies no records");
        let d = device(&second).expect("an unchanged wake still reports the device");
        assert_eq!((d.main, d.free, d.folder), (false, ROOM, false), "fresh room and folder reach the coordinator");
        link.keep("rec", "rule|r1", Some(serde_json::json!({ "id": "r1" })));
        let mut third = Vec::new();
        record_inputs_for(&link, "phone", rec(ROOM, true), &mut seen, &mut seen_done, &mut last, &mut third);
        assert!(third.iter().any(|i| matches!(i, Input::Rules { rules, .. } if rules.len() == 1)), "a changed record is loaded");
        let d = device(&third).expect("the device is reported beside changed records");
        assert_eq!((d.main, d.free, d.folder), (false, ROOM, true), "the fleet record still decides the main device");
        drop(link);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_clean_window_end_is_whole_while_disk_and_user_stops_keep_their_reason() {
        assert_eq!(stop_ending(capture::End::Asked, StopWhy::Window), (Ending::Done, None));
        assert_eq!(stop_ending(capture::End::Asked, StopWhy::Disk), (Ending::Full, Some("disk".into())));
        assert_eq!(stop_ending(capture::End::Asked, StopWhy::Stopped), (Ending::Asked, Some("stopped".into())));
        let j = job("j1", T0, "src", "one");
        let mut c = ready("main", vec![j], T0 - HOUR);
        let start = c.step(T0, &[]);
        let e = has_start(&start, "j1").unwrap();
        let stopped = c.step(T0 + 3000, &[Input::Disk { free: Some(0) }]);
        assert!(stopped.iter().any(|a| matches!(a, Act::Stop { why: StopWhy::Disk, .. })));
        let ended = c.step(T0 + 4000, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e, root: String::new(), ending: Ending::Full, files: vec![("one.ts".into(), 188)], bytes: 188, why: Some("disk".into()) }]);
        let done = ended.iter().find_map(|a| match a { Act::Done(f) => Some(f.clone()), _ => None }).unwrap();
        assert_eq!((done.state, done.why.as_deref()), (JobState::Part, Some("disk")));
    }

    #[test]
    fn an_earlier_device_takes_over_from_a_silent_later_holder() {
        let j = job("j1", T0, "src", "one");
        let mut main = ready("main", vec![j.clone()], T0 - HOUR);
        let mut phone = ready("phone", vec![j.clone()], T0 - HOUR);
        // Main never claimed. Phone is second in the roster and must wait two turns.
        let at = j.from + 2 * STALE + 1000;
        assert!(has_start(&phone.step(T0, &[]), "j1").is_none());
        let p = phone.step(at, &[]);
        let e1 = has_start(&p, "j1").expect("phone starts");
        let lease = phone.leases.get("j1").cloned().unwrap();
        main.step(at, &[Input::Heartbeat { lease, at, parts: vec![], bytes: 0 }]);
        assert!(has_start(&main.step(at + 30_000, &[]), "j1").is_none());
        let take = main.step(at + STALE + 1000, &[]);
        let e2 = has_start(&take, "j1").expect("main takes over earlier device");
        assert!(e2 > e1);
    }

    #[test]
    fn another_holders_crash_is_finalized_after_silence_and_next_wake_stays_bounded() {
        let j = job("j1", T0, "src", "one");
        let mut main = ready("main", vec![j.clone()], T0 - HOUR);
        let lease = Lease { job: "j1".into(), holder: "phone".into(), epoch: 1, until: Some(j.until) };
        main.step(T0 + 10 * MIN, &[Input::Heartbeat { lease, at: 0, parts: vec![], bytes: 0 }]);
        let over = j.until + 10_000;
        let acts = main.step(over, &[]);
        assert!(acts.iter().any(|a| matches!(a, Act::Done(f) if f.state == JobState::Missed)));
        assert_eq!(main.runs().get("j1").unwrap().status, Status::Done);
        // While another holder is still fresh after until, next_wake must return a future point, not None.
        let mut c = ready("main", vec![job("j2", T0, "src", "one")], T0 - HOUR);
        let l2 = Lease { job: "j2".into(), holder: "phone".into(), epoch: 1, until: Some(T0 + HOUR + 5 * MIN) };
        let now = T0 + HOUR + 5 * MIN + 1000;
        c.step(now, &[Input::Heartbeat { lease: l2, at: 0, parts: vec![], bytes: 0 }]);
        assert!(c.has_work());
        assert_eq!(c.runs().get("j2").unwrap().status, Status::Recording);
        assert!(c.next_wake(now).is_some(), "a fresh other holder gets a bounded recheck");
        let late = c.step(now + STALE + 1000, &[]);
        assert!(late.iter().any(|a| matches!(a, Act::Done(f) if f.state == JobState::Missed)));
    }

    #[test]
    fn a_waiting_replay_gets_a_minute_wake_and_login_polling_past_until() {
        let mut j = job("j1", T0, "src", "one");
        j.archive = true;
        let mut c = ready("main", vec![j.clone()], T0 - HOUR);
        let now_at = T0 - 2 * MIN - MIN;
        c.step(now_at, &[used("src", 1, vec![watcher("tv", "src", "other")])]);
        c.step(now_at + 1000, &[Input::Answer { job: "j1".into(), device: "tv".into(), choice: Answer::Keep, by: who("tv", "Ann") }]);
        assert_eq!(c.runs().get("j1").unwrap().status, Status::Replay);
        let after = j.until + 10 * MIN;
        c.step(after, &[used("src", 1, vec![watcher("tv", "src", "other")])]);
        assert!(c.next_wake(after).is_some_and(|t| t > after && t <= after + MIN), "replay retries within a minute");
        assert!(c.near_stream(after), "replay keeps polling the login table after the window");
    }

    #[test]
    fn a_removed_rule_or_job_is_cleared_from_the_coordinator() {
        let mut seen = std::collections::BTreeSet::new();
        let mut seen_done = BTreeMap::new();
        let empty = rec_inputs(&[], "main", &mut seen, &mut seen_done);
        assert!(empty.iter().any(|i| matches!(i, Input::Rules { rules, .. } if rules.is_empty())));
        assert!(empty.iter().any(|i| matches!(i, Input::Jobs(j) if j.is_empty())));
        let r = rule("r1", super::super::Kind::Once, "Film", T0);
        let mut c = Coordinator::new("main");
        c.step(T0 - HOUR, &[Input::Rules { rules: vec![r], airings: vec![], done: vec![] }]);
        assert!(!c.jobs.is_empty());
        c.step(T0 - HOUR, &empty);
        assert!(c.jobs.is_empty() && !c.has_work(), "empty snapshot removes old rule jobs");
    }

    #[test]
    fn records_are_applied_rules_and_jobs_before_parts_done_and_controls() {
        let j = job("j1", T0, "src", "one");
        let part = Part { job: "j1".into(), index: 1, device: "phone".into(), epoch: 1, root: String::new(), file: "b.ts".into(), bytes: 376, started: T0, ended: T0 + 1000, state: PartState::Whole, why: None };
        let rec = vec![
            ("job|j1".to_string(), serde_json::to_value(&j).unwrap()),
            ("part|j1|phone|1".to_string(), serde_json::to_value(&part).unwrap()),
            ("lease|j1".to_string(), serde_json::json!({ "job": "j1", "holder": "phone", "epoch": 1, "until": T0 + HOUR })),
        ];
        let mut seen = std::collections::BTreeSet::new();
        let mut seen_done = BTreeMap::new();
        let inputs = rec_inputs(&rec, "main", &mut seen, &mut seen_done);
        let mut c = Coordinator::new("main");
        c.step(T0 - HOUR, &inputs);
        assert_eq!(c.runs().get("j1").unwrap().parts.len(), 1, "part applied after job created its run");
        // An act from another device becomes a control/answer; our own act is ignored.
        let rec = vec![
            ("act|1-j1-stop".to_string(), serde_json::json!({ "job": "j1", "action": "stop", "by": who("phone", "Ann"), "at": 1, "origin": "phone" })),
            ("act|2-j1-keep".to_string(), serde_json::json!({ "job": "j1", "action": "keep", "by": { "device": "tv", "name": "Bob", "profile": "main" }, "at": 2, "origin": "tv" })),
            ("act|3-j1-stop".to_string(), serde_json::json!({ "job": "j1", "action": "stop", "by": who("main", "Sam"), "at": 3, "origin": "main" })),
            ("ask|j1|main".to_string(), serde_json::json!({ "job": "j1", "title": "Show", "round": "now", "at": 5, "device": "main" })),
            ("follow|j1|main".to_string(), serde_json::json!({ "job": "j1", "device": "main" })),
        ];
        let mut seen = std::collections::BTreeSet::new();
        let mut seen_done = BTreeMap::new();
        let inputs = rec_inputs(&rec, "main", &mut seen, &mut seen_done);
        assert!(inputs.iter().any(|i| matches!(i, Input::Control { job, action: Control::Stop, by } if job == "j1" && by.name == "Ann")));
        assert!(inputs.iter().any(|i| matches!(i, Input::Answer { choice: Answer::Keep, by, .. } if by.name == "Bob")));
        assert!(inputs.iter().filter(|i| matches!(i, Input::Control { by, .. } if by.name == "Sam")).count() == 0);
        assert!(inputs.iter().any(|i| matches!(i, Input::Ask { job, .. } if job == "j1")));
        assert!(inputs.iter().any(|i| matches!(i, Input::Follow { job, .. } if job == "j1")));
        let inputs2 = rec_inputs(&rec, "main", &mut seen, &mut seen_done);
        assert!(inputs2.iter().all(|i| !matches!(i, Input::Control { .. } | Input::Answer { .. })), "an act is not replayed forever");
    }

    #[test]
    fn a_done_record_ends_the_run_and_is_not_overwritten_by_missed_later() {
        let j = job("j1", T0, "src", "one");
        let mut c = ready("main", vec![j.clone()], T0 - HOUR);
        let part = Part { job: "j1".into(), index: 1, device: "phone".into(), epoch: 1, root: String::new(), file: "p.ts".into(), bytes: 500, started: T0, ended: T0 + HOUR, state: PartState::Whole, why: None };
        let f = Finished { job: "j1".into(), title: j.title.clone(), episode: None, at: j.at, end: j.end, device: "phone".into(), state: JobState::Whole, why: None, by: who("phone", "Ann"), parts: vec![part], bytes: 500 };
        c.step(T0 + 10 * MIN, &[Input::Done(f)]);
        assert_eq!(c.runs().get("j1").unwrap().status, Status::Done);
        let later = c.step(j.until + 10 * MIN, &[]);
        assert!(later.iter().all(|a| !matches!(a, Act::Done(f) if f.state == JobState::Missed)));
        assert_eq!(c.finished().get("j1").unwrap().state, JobState::Whole);
    }

    #[test]
    fn overrule_while_stopping_restarts_a_higher_epoch_after_the_old_ends() {
        let j = job("j1", T0, "src", "one");
        let mut c = ready("main", vec![j], T0 - HOUR);
        let start = c.step(T0, &[]);
        let e1 = has_start(&start, "j1").unwrap();
        c.step(T0 + 10_000, &[Input::Control { job: "j1".into(), action: Control::Stop, by: who("phone", "Ann") }]);
        let over = c.step(T0 + 11_000, &[Input::Control { job: "j1".into(), action: Control::Overrule, by: who("tv", "Bob") }]);
        assert!(over.iter().all(|a| !matches!(a, Act::Done(_))));
        assert!(c.runs().get("j1").unwrap().pending_restart);
        let ended = c.step(T0 + 12_000, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e1, root: String::new(), ending: Ending::Asked, files: vec![("a.ts".into(), 188)], bytes: 188, why: Some("stopped".into()) }]);
        assert!(ended.iter().all(|a| !matches!(a, Act::Done(_))), "overrule is not finalised as stopped");
        assert!(ended.iter().any(|a| matches!(a, Act::Claim { lease, .. } if lease.epoch > e1)));
        let restarted = has_start(&ended, "j1").or_else(|| has_start(&c.step(T0 + 13_000, &[]), "j1"));
        assert!(restarted.is_some_and(|e| e > e1));
    }

    #[test]
    fn overrule_finds_a_rule_job_that_the_planner_had_cancelled() {
        let r = rule("r1", super::super::Kind::Once, "Film", T0);
        let a = airing("Film", None, T0);
        let mut c = Coordinator::new("main");
        c.step(T0 - HOUR, &[
            Input::Fleet(Fleet { main: "main".into(), ..Default::default() }),
            Input::Devices(vec![Recorder { id: "main".into(), kind: Device::Desktop, able: true, main: true, free: 0, folder: true }]),
            Input::Rules { rules: vec![r], airings: vec![a], done: vec![] },
            used("src", 1, vec![]),
        ]);
        let jid = c.jobs.keys().next().cloned().expect("planned job");
        c.step(T0 - 3 * MIN, &[Input::Control { job: jid.clone(), action: Control::Stop, by: who("phone", "Ann") }]);
        assert!(!c.jobs.contains_key(&jid), "stopped rule job is gone from the plan");
        let acts = c.step(T0 - MIN, &[Input::Control { job: jid.clone(), action: Control::Overrule, by: who("tv", "Bob") }]);
        assert!(acts.iter().any(|a| matches!(a, Act::Save { value, .. } if value["by"]["name"] == "Bob")));
        assert!(acts.iter().any(|a| matches!(a, Act::Start { job, .. } if job.id == jid)), "overrule restarts the cancelled job");
    }

    #[test]
    fn recovering_an_expired_or_unknown_job_finishes_its_parts_and_unmarks_it() {
        let j = job("j1", T0, "src", "one");
        let mut c = ready("main", vec![j.clone()], T0 - HOUR);
        let lease = Lease { job: "j1".into(), holder: "main".into(), epoch: 1, until: Some(j.until) };
        let part = Part { job: "j1".into(), index: 1, device: "main".into(), epoch: 1, root: String::new(), file: "old.ts".into(), bytes: 188, started: T0, ended: T0 + 10 * MIN, state: PartState::Part, why: Some("restart".into()) };
        let acts = c.step(j.until + HOUR, &[Input::Recovered { job: "j1".into(), device: "main".into(), lease: Some(lease), parts: vec![part] }]);
        assert!(acts.iter().any(|a| matches!(a, Act::Unmark { job } if job == "j1")));
        assert!(acts.iter().any(|a| matches!(a, Act::Done(f) if f.state == JobState::Part)));
        assert!(acts.iter().all(|a| !matches!(a, Act::Claim { .. } | Act::Heartbeat { .. })));
        // A missed job also clears any active marker.
        let mut c2 = ready("main", vec![job("j2", T0, "src", "one")], T0 - HOUR);
        let missed = c2.step(T0 + HOUR + 30 * MIN, &[]);
        assert!(missed.iter().any(|a| matches!(a, Act::Unmark { job } if job == "j2")));
    }

    fn recording_core(dir: &std::path::Path, r: &Rule) -> Arc<crate::Core> {
        let synced = json!({ "profiles": true, "reminders": true, "shared": [["rec", format!("rule|{}", r.id), serde_json::to_value(r).unwrap()]] });
        recording_core_with(dir, synced)
    }

    fn recording_core_with(dir: &Path, synced: Value) -> Arc<crate::Core> {
        std::fs::create_dir_all(dir).unwrap();
        let account = "https://account.example.invalid";
        let saved = json!({
            "access_secret": "test-secret",
            "server": account,
            "token": "jt1.test.token",
            "device_id": "device-1",
            "email": "tv@example.invalid",
            "account_key": jasktv_engine::crypto::key_to_text(&[7u8; 32]),
            "record_rev": 0,
            "tag": "tagtag12"
        });
        std::fs::write(dir.join("state.json"), saved.to_string()).unwrap();
        std::fs::write(dir.join("synced.json"), synced.to_string()).unwrap();
        let link = crate::link::Link::load(dir.join("state.json"), account, 7000, "full", vec![]);
        let provider = crate::provider::Provider::new(dir.join("cache/provider"), link.clone(), false);
        let matcher = crate::matcher::Matcher::new(dir.join("cache/core.db"), link.clone(), provider.clone(), false).unwrap();
        let shared = crate::shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), dir.join("cache"));
        let guides = crate::guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), dir.join("cache/guides"));
        let services = Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
        let lan = crate::lanpeer::LanPeer::new(link.clone(), matcher.clone(), None);
        let images = Arc::new(crate::images::Images::new(dir.join("cache/images"), 0));
        let search = crate::search::Search::new(crate::Config::default(), services.clone());
        Arc::new(crate::Core {
            account_panel: String::new(), listen: "127.0.0.1:0".into(), tickets: Default::default(), hosts: vec![],
            shared, guides, status_now: std::sync::atomic::AtomicBool::new(false), search, link, provider, matcher,
            services, lan, tv: Default::default(), images,
            meta: Arc::new(crate::meta::Meta::new(dir.join("cache/meta"))),
            anime: crate::anime::Anime::nobody(&dir.join("cache/meta/anilist")),
            library: Some(Arc::new(crate::library::Library::new(dir.join("library")))),
            media: Some(Arc::new(crate::media::Media::new(&dir.join("media")))),
            api: crate::api::Api::new(dir.join("cache/api")),
        })
    }

    #[test]
    fn the_first_rule_arriving_after_startup_starts_the_recorder() {
        let _one = EVENT_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let _ = drain_events();
        let dir = std::env::temp_dir().join(format!("jasktv-run-first-rule-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        let core = recording_core_with(&dir, json!({ "shared": [] }));
        crate::recordings_routes::start(&core);
        assert!(!RUNNING.load(Ordering::SeqCst), "no rule or job started the recorder");
        let r = Rule { id: "r1".into(), kind: super::super::Kind::Series, key: "Show".into(), title: "Show".into(),
            source: "p1".into(), stream: "s1".into(), channel: "Ch".into(), at: T0, end: T0 + HOUR,
            by: who("device-1", "Sam"), ..Default::default() };
        core.link.keep("rec", "rule|r1", Some(serde_json::to_value(&r).unwrap()));
        let at = std::time::Instant::now();
        while !RUNNING.load(Ordering::SeqCst) && at.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(RUNNING.load(Ordering::SeqCst), "the first incoming rule did not start the recorder");
        core.link.keep("rec", "rule|r1", None);
        let at = std::time::Instant::now();
        while RUNNING.load(Ordering::SeqCst) && at.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!RUNNING.load(Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_finished_record_is_saved_before_its_marker_goes_and_retries_when_the_disk_accepts_it() {
        let _one = EVENT_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let _ = drain_events();
        let dir = std::env::temp_dir().join(format!("jasktv-run-unsaved-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        let core = recording_core_with(&dir, json!({ "shared": [] }));
        let active_path = crate::recordings_routes::active_path(&core);
        std::fs::create_dir_all(active_path.parent().unwrap()).unwrap();
        let me = me_of(&core);
        write_active_entries(&active_path, &[ActiveEntry {
            job: "j1".into(), lease: Lease { job: "j1".into(), holder: me.clone(), epoch: 1, until: None },
            folder: dir.join("library").to_string_lossy().to_string(), name: "Show".into(), started: T0, files: Some(vec![]),
        }]);
        let mut machine = Machine {
            core: core.clone(), me,
            coord: Coordinator::new("device-1"), captures: HashMap::new(), active_path: active_path.clone(),
            seen_acts: Default::default(), seen_done: BTreeMap::new(), followers: HashMap::new(), unsaved_done: BTreeMap::new(),
        };
        let finished = Finished { job: "j1".into(), title: "Show".into(), at: T0, end: T0 + HOUR, device: "device-1".into(), state: JobState::Whole, ..Default::default() };
        let synced = dir.join("synced.json");
        std::fs::remove_file(&synced).unwrap();
        std::fs::create_dir(&synced).unwrap();
        machine.carry(Act::Done(finished));
        machine.carry(Act::Unmark { job: "j1".into() });
        assert!(active_path.exists(), "the recovery marker went before the record reached the disk");
        assert!(machine.unsaved_done.contains_key("j1"));
        std::fs::remove_dir(&synced).unwrap();
        machine.flush_unsaved();
        assert!(machine.unsaved_done.is_empty());
        assert!(!active_path.exists(), "the marker stayed after the record was saved");
        let saved = std::fs::read_to_string(&synced).unwrap();
        assert!(saved.contains("done|j1"), "the retried write did not save the finished record");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rule_with_nothing_timed_rests_until_its_records_change() {
        let _one = EVENT_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let _ = drain_events();
        let dir = std::env::temp_dir().join(format!("jasktv-run-rest-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        let r = Rule { id: "r1".into(), kind: super::super::Kind::Series, key: "Show".into(), title: "Show".into(),
            source: "p1".into(), stream: "s1".into(), channel: "Ch".into(), at: T0, end: T0 + HOUR,
            by: who("device-1", "Sam"), ..Default::default() };
        let core = recording_core(&dir, &r);
        ROUNDS.store(0, Ordering::Relaxed);
        assert!(start(&core), "a rule starts the runner");
        let at = std::time::Instant::now();
        while ROUNDS.load(Ordering::Relaxed) == 0 && at.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(ROUNDS.load(Ordering::Relaxed), 1, "the runner did not start");
        let other_dir = dir.join("other");
        std::fs::create_dir_all(&other_dir).unwrap();
        let other = crate::link::Link::load(other_dir.join("state.json"), "", 0, "full", vec![]);
        other.keep("rec", "rule|other", Some(json!({ "id": "other" })));
        drop(other);
        std::thread::sleep(Duration::from_millis(2500));
        let rested = ROUNDS.load(Ordering::Relaxed);
        assert_eq!(rested, 1, "with a series rule and no airings, and another link writing records, the runner woke {rested} times in 2.5 s");
        core.link.keep("rec", "rule|r1", None);
        let at = std::time::Instant::now();
        while RUNNING.load(Ordering::SeqCst) && at.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!RUNNING.load(Ordering::SeqCst), "a changed recording record must wake the resting runner so it ends");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recording_wakes_reuse_the_free_space_instead_of_asking_the_disk_each_time() {
        let _one = EVENT_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let _ = drain_events();
        let dir = std::env::temp_dir().join(format!("jasktv-run-free-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        let r = Rule { id: "r1".into(), kind: super::super::Kind::Series, key: "Show".into(), title: "Show".into(),
            source: "p1".into(), stream: "s1".into(), channel: "Ch".into(), at: T0, end: T0 + HOUR,
            by: who("device-1", "Sam"), ..Default::default() };
        let core = recording_core(&dir, &r);
        let folder = folder_of(&core);
        let me = me_of(&core);
        let mut machine = Machine {
            core: core.clone(), me: me.clone(), coord: Coordinator::new(&me),
            captures: HashMap::new(), active_path: dir.join("active.json"),
            seen_acts: Default::default(), seen_done: BTreeMap::new(), followers: HashMap::new(), unsaved_done: BTreeMap::new(),
        };
        let mut last = None;
        let before = crate::library::free_reads(&folder);
        machine.record_inputs(&mut Vec::new(), &mut last);
        let first = crate::library::free_reads(&folder);
        machine.record_inputs(&mut Vec::new(), &mut last);
        let second = crate::library::free_reads(&folder);
        assert_eq!(first - before, 1, "the first report asks the disk once");
        assert_eq!(second, first, "the next wake reused the free space instead of asking the disk again");
        drop(machine);
        drop(core);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recorder_presence_reuses_its_free_space_across_heartbeats() {
        let dir = std::env::temp_dir().join(format!("jasktv-run-report-free-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        let core = recording_core(&dir, &Rule::default());
        let folder = folder_of(&core);
        std::fs::create_dir_all(&folder).unwrap();
        crate::library::set_free_fake(&folder, Some(100_000_000_000));
        crate::library::set_free_ahead(Duration::ZERO);
        let before = crate::library::free_reads(&folder);
        let first = presence_recorder_fields(&core);
        let after_first = crate::library::free_reads(&folder);
        // Five seconds later is past `free_bytes_kept`'s 2 s cache, so a heartbeat would have spawned `df` again.
        crate::library::set_free_fake(&folder, Some(200_000_000_000));
        crate::library::set_free_ahead(Duration::from_secs(5));
        let second = presence_recorder_fields(&core);
        let after_second = crate::library::free_reads(&folder);
        // Past the report window the disk is asked again and its new figure is reported.
        crate::library::set_free_ahead(Duration::from_secs(61));
        let third = presence_recorder_fields(&core);
        let after_third = crate::library::free_reads(&folder);
        crate::library::set_free_ahead(Duration::ZERO);
        crate::library::clear_free_fake(&folder);
        assert_eq!(first["free"].as_u64(), Some(100_000_000_000));
        assert_eq!(second["free"].as_u64(), Some(100_000_000_000), "a heartbeat inside the minute reused its reading");
        assert_eq!(third["free"].as_u64(), Some(200_000_000_000), "a report past the minute read the new free space");
        assert_eq!(after_first - before, 1, "the first report asks the disk once");
        assert_eq!(after_second, after_first, "a heartbeat inside the minute did not ask the disk again");
        assert_eq!(after_third, after_second + 1, "past the minute the report asks the disk afresh");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_free_space_probe_is_retried_after_the_short_cache() {
        let dir = std::env::temp_dir().join(format!("jasktv-run-report-failed-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        let core = recording_core(&dir, &Rule::default());
        let folder = folder_of(&core);
        std::fs::create_dir_all(&folder).unwrap();
        crate::library::set_free_fake(&folder, None);
        crate::library::set_free_ahead(Duration::ZERO);
        let before = crate::library::free_reads(&folder);
        let first = presence_recorder_fields(&core);
        let after_first = crate::library::free_reads(&folder);
        // The folder is back, but the short hold on the failure is not over yet.
        crate::library::set_free_fake(&folder, Some(400_000_000_000));
        crate::library::set_free_ahead(Duration::from_secs(1));
        let held = presence_recorder_fields(&core);
        let after_held = crate::library::free_reads(&folder);
        crate::library::set_free_ahead(Duration::from_secs(5));
        let later = presence_recorder_fields(&core);
        let after_later = crate::library::free_reads(&folder);
        crate::library::set_free_ahead(Duration::ZERO);
        crate::library::clear_free_fake(&folder);
        assert_eq!(first["free"].as_u64(), Some(0));
        assert_eq!(held["free"].as_u64(), Some(0));
        assert_eq!(later["free"].as_u64(), Some(400_000_000_000), "a failed probe was retried once the short hold passed");
        assert_eq!((after_first - before, after_held, after_later), (1, 1, 2), "the failed read was asked once, held briefly, then asked again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_runners_device_report_reads_free_space_freshly_not_from_presence() {
        let _one = EVENT_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let _ = drain_events();
        let dir = std::env::temp_dir().join(format!("jasktv-run-fresh-free-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        let core = recording_core(&dir, &Rule::default());
        let folder = folder_of(&core);
        let me = me_of(&core);
        std::fs::create_dir_all(&folder).unwrap();
        crate::library::set_free_fake(&folder, Some(100_000_000_000));
        crate::library::set_free_ahead(Duration::ZERO);
        let presence = presence_recorder_fields(&core);
        assert_eq!(presence["free"].as_u64(), Some(100_000_000_000));
        let mut machine = Machine {
            core: core.clone(), me: me.clone(), coord: Coordinator::new(&me),
            captures: HashMap::new(), active_path: dir.join("active.json"),
            seen_acts: Default::default(), seen_done: BTreeMap::new(), followers: HashMap::new(), unsaved_done: BTreeMap::new(),
        };
        let mut last = None;
        // Past the short read cache the disk now says there is less room than a phone or TV needs to take work.
        crate::library::set_free_fake(&folder, Some(1_000_000_000));
        crate::library::set_free_ahead(Duration::from_secs(5));
        let mut inputs = Vec::new();
        machine.record_inputs(&mut inputs, &mut last);
        crate::library::set_free_ahead(Duration::ZERO);
        crate::library::clear_free_fake(&folder);
        let free = inputs.iter().find_map(|i| match i {
            Input::Devices(v) => v.first().map(|r| r.free),
            _ => None,
        });
        drop(machine);
        drop(core);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(free, Some(1_000_000_000), "the runner's device report used the presence cache's older room");
    }

    #[test]
    fn the_runner_takes_over_a_marker_in_its_cores_old_place_once() {
        let dir = std::env::temp_dir().join(format!("jasktv-run-old-marker-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        let r = Rule { id: "r1".into(), kind: super::super::Kind::Series, key: "Show".into(), title: "Show".into(),
            source: "p1".into(), stream: "s1".into(), channel: "Ch".into(), at: T0, end: T0 + HOUR,
            by: who("device-1", "Sam"), ..Default::default() };
        let core = recording_core(&dir, &r);
        let folder = folder_of(&core);
        std::fs::create_dir_all(&folder).unwrap();
        let old = dir.join("recordings").join("active.json");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        let entry = ActiveEntry {
            job: "j1".into(), lease: Lease { job: "j1".into(), holder: me_of(&core), epoch: 1, until: None },
            folder: folder.to_string_lossy().to_string(), name: "Show".into(), started: crate::link::now_ms(), files: None,
        };
        crate::link::write_kept(&old, &serde_json::to_string(&vec![entry]).unwrap()).unwrap();
        let entries: Vec<ActiveEntry> = crate::recordings_routes::read_active(&core).expect("the old marker is read once");
        assert_eq!(entries.len(), 1);
        assert_eq!((entries[0].job.as_str(), entries[0].lease.epoch), ("j1", 1));
        assert!(!old.exists(), "the old marker was left to be read again");
        assert!(dir.join("active.json").exists(), "the old marker was not taken over by this core");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn starting_a_part_or_finishing_a_recording_tells_the_media_library_about_it() {
        let _one = EVENT_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("jasktv-run-library-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        let r = Rule { id: "r1".into(), kind: super::super::Kind::Series, key: "Show".into(), title: "Show".into(),
            source: "p1".into(), stream: "s1".into(), channel: "Ch".into(), at: T0, end: T0 + HOUR,
            by: who("device-1", "Sam"), ..Default::default() };
        let core = recording_core(&dir, &r);
        let folder = folder_of(&core);
        std::fs::create_dir_all(&folder).unwrap();
        let now = crate::link::now_ms();
        let me = me_of(&core);
        let active_path = crate::recordings_routes::active_path(&core);
        let _ = std::fs::create_dir_all(active_path.parent().unwrap());
        let mut machine = Machine {
            core: core.clone(), me: me.clone(), coord: Coordinator::new(&me), captures: HashMap::new(),
            active_path: active_path.clone(), seen_acts: Default::default(), seen_done: BTreeMap::new(), followers: HashMap::new(), unsaved_done: BTreeMap::new(),
        };
        let in_list = |name: &str| core.media.as_ref().unwrap().list()["files"].as_array().is_some_and(|fs| fs.iter().any(|f| f["filename"].as_str() == Some(name)));
        std::fs::write(folder.join("Show.ts"), vec![0x47u8; 188]).unwrap();
        machine.write_active(Some(ActiveEntry {
            job: "j1".into(), lease: Lease { job: "j1".into(), holder: me.clone(), epoch: 1, until: Some(T0 + HOUR) },
            folder: folder.to_string_lossy().to_string(), name: "Show".into(), started: now, files: Some(vec!["Show.ts".into()]),
        }));
        let started = in_list("Show.ts");
        let second = folder.join("Show.2.ts");
        std::fs::write(&second, vec![0x47u8; 188]).unwrap();
        std::fs::File::options().write(true).open(&second).unwrap()
            .set_modified(std::time::SystemTime::now() + Duration::from_secs(60)).unwrap();
        machine.carry(Act::Part(Part {
            job: "j1".into(), index: 1, device: me.clone(), epoch: 1, root: String::new(), file: "Show.2.ts".into(), bytes: 188,
            started: now, ended: now + 1, state: PartState::Whole, why: None,
        }));
        let split = in_list("Show.2.ts");
        std::fs::write(folder.join("Done.ts"), vec![0x47u8; 188]).unwrap();
        machine.carry(Act::Done(Finished {
            job: "d1".into(), title: "Done".into(), at: T0, end: T0 + HOUR, device: me.clone(),
            state: JobState::Whole, why: None, by: who("device-1", "Sam"), bytes: 188,
            parts: vec![Part {
                job: "d1".into(), index: 1, device: me, epoch: 1, root: String::new(), file: "Done.ts".into(), bytes: 188,
                started: T0, ended: T0 + HOUR, state: PartState::Whole, why: None,
            }],
            ..Default::default()
        }));
        let finished = in_list("Done.ts");
        drop(in_list);
        drop(machine);
        drop(core);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(started, "a recording active marker must put its file in the media library");
        assert!(split, "a new part must reach the media library");
        assert!(finished, "a finished recording must reach the media library");
    }

    #[test]
    fn player_keys_keep_source_and_stream_and_non_provider_capture_keys_stay_raw() {
        assert_eq!(split_play_key("live|src|one"), ("src".into(), "one".into()));
        assert_eq!(split_play_key("own:abc"), (String::new(), String::new()));
        let mut own = job("o", T0, "own:abc", "own:abc");
        assert!(!Coordinator::uses_stream(&own));
        assert_eq!(capture_key(&own, false), "own:abc");
        assert_eq!(capture_key(&own, true), "own:abc");
        let mut tor = job("t", T0, "src", "tor|movie:1|abc");
        assert!(!Coordinator::uses_stream(&tor));
        assert_eq!(capture_key(&tor, false), "tor|movie:1|abc");
        own.source = "src".into();
        own.stream = "one".into();
        assert_eq!(capture_key(&own, false), "live|src|one");
        assert_eq!(capture_key(&own, true), format!("past|src|one|{T0}|60"));
        tor.stream = "add|free|1".into();
        assert_eq!(capture_key(&tor, false), "add|free|1");
    }

    #[test]
    fn a_playlist_uid_maps_to_its_provider_login_for_blockers_and_ask() {
        let info = vec![("hash-1".to_string(), "One".to_string(), vec!["uid-1".to_string()])];
        assert_eq!(login_pairs(&info), vec![("uid-1".to_string(), "hash-1".to_string())]);
        let j = job("j1", T0, "uid-1", "one");
        let soon = j.from - SOON;
        let mut c = ready("main", vec![j.clone()], T0 - HOUR);
        let acts = c.step(soon, &[Input::Logins(login_pairs(&info)), used("hash-1", 1, vec![watcher("tv", "uid-1", "two")])]);
        assert!(acts.iter().any(|a| matches!(a, Act::Ask { to, round: Clash::Soon, .. } if to == &vec!["tv".to_string()])), "the uid finds the login row keyed by source_key");
        let mut c2 = ready("main", vec![j], T0 - HOUR);
        let acts2 = c2.step(soon, &[Input::Logins(login_pairs(&info)), used("hash-1", 1, vec![watcher("tv", "uid-1", "one")])]);
        assert!(acts2.iter().any(|a| matches!(a, Act::Ask { to, .. } if to == &vec!["tv".to_string()])), "same channel is still a blocker without a handoff");
        assert!(acts2.iter().all(|a| !matches!(a, Act::Follow { .. })));
    }

    #[test]
    fn an_answer_with_an_empty_who_device_is_attributed_to_the_answering_device() {
        let j = job("j1", T0, "src", "one");
        let now_at = j.from - NOW;
        let mut c = ready("main", vec![j], T0 - HOUR);
        c.step(now_at - 5000, &[used("src", 1, vec![watcher("tv", "src", "other")])]);
        let by = Who { device: String::new(), name: "Ann".into(), profile: "main".into() };
        let acts = c.step(now_at, &[Input::Answer { job: "j1".into(), device: "tv".into(), choice: Answer::Keep, by }]);
        assert!(acts.iter().any(|a| matches!(a, Act::Save { key, value } if key.starts_with("act|") && value["by"]["device"] == "tv")));
        let done = acts.iter().find_map(|a| match a { Act::Done(f) => Some(f), _ => None }).expect("kept cancels");
        assert_eq!(done.by.device, "tv", "the done record names the answering device too");
    }

    #[test]
    fn a_whole_done_replaces_an_earlier_missed_entrys_why_device_and_actor() {
        let j = job("j1", T0, "src", "one");
        let mut c = ready("main", vec![j.clone()], T0 - HOUR);
        let missed = c.step(j.until + 1000, &[]);
        assert!(missed.iter().any(|a| matches!(a, Act::Done(f) if f.state == JobState::Missed)));
        let part = Part { job: "j1".into(), index: 1, device: "phone".into(), epoch: 1, root: String::new(), file: "p.ts".into(), bytes: 500, started: T0, ended: T0 + HOUR, state: PartState::Whole, why: None };
        let whole = Finished { job: "j1".into(), title: j.title.clone(), episode: None, at: j.at, end: j.end, device: "phone".into(), state: JobState::Whole, why: None, by: who("phone", "Ann"), parts: vec![part], bytes: 500 };
        c.step(j.until + 2000, &[Input::Done(whole)]);
        let f = c.finished().get("j1").unwrap();
        assert_eq!((f.state, f.why.clone(), f.device.as_str(), f.by.name.as_str()), (JobState::Whole, None::<String>, "phone", "Ann"));
    }

    #[test]
    fn a_replay_stays_queued_when_its_old_done_record_is_read_back() {
        let r = rule("s1", super::super::Kind::Series, "Show", T0);
        let mut a = airing("Show", Some("E1"), T0);
        a.archive = true;
        a.new = Some(true);
        let mut c = Coordinator::new("main");
        c.step(T0 - HOUR, &[
            Input::Fleet(Fleet { main: "main".into(), ..Default::default() }),
            Input::Devices(vec![
                Recorder { id: "main".into(), kind: Device::Desktop, able: true, main: true, free: 0, folder: true },
                Recorder { id: "tv".into(), kind: Device::Tv, able: true, main: false, free: ROOM, folder: true },
            ]),
            Input::Rules { rules: vec![r.clone()], airings: vec![a.clone()], done: vec![] },
        ]);
        let jid = c.jobs.keys().next().cloned().expect("planned episode");
        let job = c.jobs.get(&jid).unwrap().clone();
        let now_at = job.from - NOW;
        c.step(now_at, &[used("src", 1, vec![watcher("tv", "src", "other")])]);
        let keep = c.step(now_at + 1000, &[Input::Answer { job: jid.clone(), device: "tv".into(), choice: Answer::Keep, by: who("tv", "Ann") }]);
        assert!(keep.iter().all(|a| !matches!(a, Act::Done(_))), "a queued replay writes no done record of its own");
        assert_eq!(c.runs().get(&jid).unwrap().status, Status::Replay);
        let old = Finished { job: jid.clone(), title: job.title.clone(), episode: job.episode.clone(), at: job.at, end: job.end, device: "tv".into(), state: JobState::Missed, why: Some("kept watching".into()), by: who("tv", "Ann"), ..Default::default() };
        let rec = vec![
            ("rule|s1".to_string(), serde_json::to_value(&r).unwrap()),
            ("airings".to_string(), serde_json::to_value(vec![a]).unwrap()),
            (format!("done|{jid}"), serde_json::to_value(&old).unwrap()),
        ];
        let mut seen = BTreeSet::new();
        let mut seen_done = BTreeMap::new();
        let inputs = rec_inputs(&rec, "main", &mut seen, &mut seen_done);
        let refresh = c.step(now_at + 2000, &inputs);
        assert!(c.jobs.contains_key(&jid), "the old done record does not drop the pinned replay job");
        assert_eq!(c.runs().get(&jid).unwrap().status, Status::Replay);
        assert!(refresh.iter().all(|a| !matches!(a, Act::Done(f) if f.state == JobState::Missed)));
        let start = c.step(job.end + 1000, &[used("src", 1, vec![])]);
        assert!(start.iter().any(|a| matches!(a, Act::Start { job, replay: true, .. } if job.id == jid)));
    }

    #[test]
    fn a_replay_started_after_the_programme_airs_is_replay_and_not_partial() {
        let r = rule("s1", super::super::Kind::Series, "Show", T0);
        let mut a = airing("Show", Some("E1"), T0);
        a.archive = true;
        a.new = Some(true);
        let mut c = Coordinator::new("main");
        c.step(T0 - HOUR, &[
            Input::Fleet(Fleet { main: "main".into(), ..Default::default() }),
            Input::Devices(vec![Recorder { id: "main".into(), kind: Device::Desktop, able: true, main: true, free: 0, folder: true }]),
            Input::Rules { rules: vec![r], airings: vec![a], done: vec![] },
        ]);
        let jid = c.jobs.keys().next().cloned().expect("planned episode");
        let job = c.jobs.get(&jid).unwrap().clone();
        let now_at = job.from - NOW;
        c.step(now_at, &[used("src", 1, vec![watcher("tv", "src", "other")])]);
        c.step(now_at + 1000, &[Input::Answer { job: jid.clone(), device: "tv".into(), choice: Answer::Keep, by: who("tv", "Ann") }]);
        let start_at = job.end + 1000;
        let start = c.step(start_at, &[used("src", 1, vec![])]);
        let epoch = has_start(&start, &jid).expect("replay starts after the programme ends");
        let end_at = start_at + (job.end - job.at);
        let ended = c.step(end_at, &[Input::Ended { job: jid.clone(), device: "main".into(), epoch, root: String::new(), ending: Ending::Done, files: vec![("replay.ts".into(), 188)], bytes: 188, why: None }]);
        let f = c.finished().get(&jid).expect("finished replay");
        assert_eq!(f.state, JobState::Replay, "a full replay fetched after airing was labelled {:?}", f.state);
        assert!(ended.iter().any(|a| matches!(a, Act::Done(d) if d.state == JobState::Replay)));
        assert!(f.why.is_none());
    }

    #[test]
    fn a_replay_result_from_another_device_ends_the_wait_without_a_second_stream() {
        let r = rule("s1", super::super::Kind::Series, "Show", T0);
        let mut a = airing("Show", Some("E1"), T0);
        a.archive = true;
        a.new = Some(true);
        let mut c = Coordinator::new("main");
        c.step(T0 - HOUR, &[
            Input::Fleet(Fleet { main: "main".into(), ..Default::default() }),
            Input::Devices(vec![Recorder { id: "main".into(), kind: Device::Desktop, able: true, main: true, free: 0, folder: true }]),
            Input::Rules { rules: vec![r], airings: vec![a], done: vec![] },
        ]);
        let jid = c.jobs.keys().next().cloned().expect("planned episode");
        let job = c.jobs.get(&jid).unwrap().clone();
        let now_at = job.from - NOW;
        c.step(now_at, &[used("src", 1, vec![watcher("tv", "src", "other")])]);
        c.step(now_at + 1000, &[Input::Answer { job: jid.clone(), device: "tv".into(), choice: Answer::Keep, by: who("tv", "Ann") }]);
        let part = Part { job: jid.clone(), index: 1, device: "phone".into(), epoch: 1, root: String::new(), file: "p.ts".into(), bytes: 500, started: job.end + 1000, ended: job.end + 1000 + HOUR, state: PartState::Whole, why: None };
        let done = Finished { job: jid.clone(), title: job.title.clone(), episode: job.episode.clone(), at: job.at, end: job.end, device: "phone".into(), state: JobState::Whole, why: None, by: who("phone", "Ann"), parts: vec![part], bytes: 500 };
        c.step(job.end + 2000, &[Input::Done(done)]);
        let run = c.runs().get(&jid).unwrap();
        assert_eq!(run.status, Status::Done, "a replay from another device left the job waiting");
        let later = c.step(job.end + 3000, &[used("src", 1, vec![])]);
        assert!(later.iter().all(|a| !matches!(a, Act::Start { job, .. } if job.id == jid)), "another replay stream was opened");
    }

    #[test]
    fn overrule_clears_a_persisted_done_record_and_keeps_the_job_until_it_finishes() {
        let r = rule("r1", super::super::Kind::Once, "Film", T0);
        let a = airing("Film", None, T0);
        let mut c = Coordinator::new("main");
        c.step(T0 - HOUR, &[
            Input::Fleet(Fleet { main: "main".into(), ..Default::default() }),
            Input::Devices(vec![Recorder { id: "main".into(), kind: Device::Desktop, able: true, main: true, free: 0, folder: true }]),
            Input::Rules { rules: vec![r.clone()], airings: vec![a.clone()], done: vec![] },
            used("src", 1, vec![]),
        ]);
        let jid = c.jobs.keys().next().cloned().expect("planned job");
        let job = c.jobs.get(&jid).unwrap().clone();
        let stopped = c.step(T0 - 3 * MIN, &[Input::Control { job: jid.clone(), action: Control::Stop, by: who("phone", "Ann") }]);
        assert!(stopped.iter().any(|a| matches!(a, Act::Done(f) if f.job == jid)));
        assert!(!c.jobs.contains_key(&jid));
        let old = Finished { job: jid.clone(), title: job.title.clone(), episode: job.episode.clone(), at: job.at, end: job.end, device: "main".into(), state: JobState::Missed, why: Some("stopped".into()), by: who("phone", "Ann"), ..Default::default() };
        let over = c.step(T0 - 2 * MIN, &[Input::Control { job: jid.clone(), action: Control::Overrule, by: who("tv", "Bob") }]);
        assert!(over.iter().any(|a| matches!(a, Act::Remove { key } if key == &format!("done|{jid}"))), "the old done record is removed");
        let epoch = has_start(&over, &jid).or_else(|| has_start(&c.step(T0 - 2 * MIN + 1, &[]), &jid)).expect("overrule starts a new capture");
        let rec = vec![
            ("rule|r1".to_string(), serde_json::to_value(&r).unwrap()),
            ("airings".to_string(), serde_json::to_value(vec![a]).unwrap()),
            (format!("done|{jid}"), serde_json::to_value(&old).unwrap()),
        ];
        let mut seen = BTreeSet::new();
        let mut seen_done = BTreeMap::new();
        let inputs = rec_inputs(&rec, "main", &mut seen, &mut seen_done);
        let refresh = c.step(T0 - 2 * MIN + 2, &inputs);
        assert!(c.jobs.contains_key(&jid), "the overruled job stays planned through the refresh");
        assert_eq!(c.runs().get(&jid).unwrap().capture_epoch, Some(epoch));
        assert!(refresh.iter().all(|a| !matches!(a, Act::Done(f) if f.state == JobState::Missed)));
        let ended = c.step(T0 + 10 * MIN, &[Input::Ended { job: jid.clone(), device: "main".into(), epoch, root: String::new(), ending: Ending::Done, files: vec![("a.ts".into(), 188)], bytes: 188, why: None }]);
        assert!(ended.iter().any(|a| matches!(a, Act::Done(f) if f.job == jid && f.state == JobState::Part)), "ending before the programme is over is partial");
    }

    #[test]
    fn removing_the_rule_while_recording_stops_the_capture_and_unmarks_it() {
        let r = rule("s1", super::super::Kind::Series, "Show", T0);
        let mut a = airing("Show", Some("E1"), T0);
        a.new = Some(true);
        let mut c = Coordinator::new("main");
        c.step(T0 - HOUR, &[
            Input::Fleet(Fleet { main: "main".into(), ..Default::default() }),
            Input::Devices(vec![Recorder { id: "main".into(), kind: Device::Desktop, able: true, main: true, free: 0, folder: true }]),
            Input::Rules { rules: vec![r], airings: vec![a], done: vec![] },
            used("src", 1, vec![]),
        ]);
        let jid = c.jobs.keys().next().cloned().expect("planned job");
        let job = c.jobs.get(&jid).unwrap().clone();
        let start = c.step(job.from, &[]);
        let epoch = has_start(&start, &jid).expect("capture starts");
        let removed = c.step(job.from + 1000, &[Input::Rules { rules: vec![], airings: vec![], done: vec![] }]);
        assert!(removed.iter().any(|a| matches!(a, Act::Stop { job, epoch: e, why: StopWhy::Removed } if job == &jid && *e == epoch)));
        assert!(!c.jobs.contains_key(&jid));
        assert_eq!(c.runs().get(&jid).unwrap().capture_epoch, Some(epoch), "kept until Ended finalizes it");
        let ended = c.step(job.from + 2000, &[Input::Ended { job: jid.clone(), device: "main".into(), epoch, root: String::new(), ending: Ending::Asked, files: vec![("p.ts".into(), 188)], bytes: 188, why: Some("removed".into()) }]);
        assert!(ended.iter().any(|a| matches!(a, Act::Unmark { job } if job == &jid)));
        assert!(ended.iter().any(|a| matches!(a, Act::Done(f) if f.state == JobState::Part && f.why.as_deref() == Some("removed"))));
    }

    #[test]
    fn recovering_with_no_parts_is_missed_not_whole_and_never_downgrades_a_whole_entry() {
        let j = job("j1", T0, "src", "one");
        let lease = Lease { job: "j1".into(), holder: "main".into(), epoch: 1, until: Some(j.until) };
        let mut c = ready("main", vec![j.clone()], T0 - HOUR);
        let acts = c.step(j.until + HOUR, &[Input::Recovered { job: "j1".into(), device: "main".into(), lease: Some(lease.clone()), parts: vec![] }]);
        let done = acts.iter().find_map(|a| match a { Act::Done(f) => Some(f.clone()), _ => None }).expect("done");
        assert_eq!(done.state, JobState::Missed, "no files recovered is not a whole recording");
        assert_eq!(done.why.as_deref(), Some("restart"));
        assert!(acts.iter().any(|a| matches!(a, Act::Unmark { job } if job == "j1")));
        let mut c2 = ready("main", vec![j.clone()], T0 - HOUR);
        let old_part = Part { job: "j1".into(), index: 1, device: "main".into(), epoch: 1, root: String::new(), file: "a.ts".into(), bytes: 188, started: T0, ended: T0 + 1000, state: PartState::Whole, why: None };
        let old = Finished { job: "j1".into(), title: j.title.clone(), episode: None, at: j.at, end: j.end, device: "main".into(), state: JobState::Whole, why: None, by: who("main", "Sam"), parts: vec![old_part], bytes: 188 };
        c2.step(j.until + 100, &[Input::Done(old)]);
        let new_part = Part { job: "j1".into(), index: 0, device: "main".into(), epoch: 1, root: String::new(), file: "b.ts".into(), bytes: 376, started: T0, ended: T0 + 2000, state: PartState::Part, why: Some("restart".into()) };
        c2.step(j.until + HOUR, &[Input::Recovered { job: "j1".into(), device: "main".into(), lease: Some(lease), parts: vec![new_part] }]);
        let f = c2.finished().get("j1").unwrap();
        assert_eq!(f.state, JobState::Whole, "a stale active marker cannot downgrade a whole recording");
        assert!(f.why.is_none());
        assert_eq!(f.by.name, "Sam");
        assert_eq!(f.parts.len(), 2);
    }

    #[test]
    fn a_far_job_wakes_at_its_clash_time_not_every_minute() {
        let at = T0 + 2 * 24 * HOUR;
        let j = job("j1", at, "src", "one");
        let mut c = ready("main", vec![j.clone()], T0 - HOUR);
        let now = at - 30 * HOUR;
        let wake = c.next_wake(now).expect("a timed deadline");
        assert_eq!(wake, j.from - SOON);
        assert!(wake > now + HOUR, "a far job does not wake every minute");
    }

    #[test]
    fn answering_and_restarting_leave_no_stale_ask_or_follow_cards() {
        let j = job("j1", T0, "src", "one");
        let mut c = ready("main", vec![j.clone()], T0 - HOUR);
        let ask = c.step(T0 - 10 * MIN, &[Input::Ask { job: "j1".into(), title: "Show".into(), round: Clash::Now, at: 1 }]);
        assert!(c.asks().contains_key("j1"));
        assert!(ask.iter().all(|a| !matches!(a, Act::Remove { .. })));
        let ans = c.step(T0 - 9 * MIN, &[Input::Answer { job: "j1".into(), device: "main".into(), choice: Answer::Record, by: who("main", "Sam") }]);
        assert!(!c.asks().contains_key("j1"), "answering clears the ask card");
        assert!(ans.iter().any(|a| matches!(a, Act::Remove { key } if key == "ask|j1|main")));
        let done = Finished { job: "j1".into(), title: j.title.clone(), episode: None, at: j.at, end: j.end, device: "main".into(), state: JobState::Whole, why: None, by: who("main", "Sam"), parts: vec![], bytes: 0 };
        let rec = vec![
            ("job|j1".to_string(), serde_json::to_value(&j).unwrap()),
            ("done|j1".to_string(), serde_json::to_value(&done).unwrap()),
            ("ask|j1|main".to_string(), json!({ "job": "j1", "title": "Show", "round": "now", "at": 1, "device": "main" })),
            ("follow|j1|main".to_string(), json!({ "job": "j1", "device": "main" })),
        ];
        let mut seen = BTreeSet::new();
        let mut seen_done = BTreeMap::new();
        let inputs = rec_inputs(&rec, "main", &mut seen, &mut seen_done);
        assert!(inputs.iter().any(|i| matches!(i, Input::Purge { key } if key == "ask|j1|main")));
        assert!(inputs.iter().any(|i| matches!(i, Input::Purge { key } if key == "follow|j1|main")));
        assert!(inputs.iter().all(|i| !matches!(i, Input::Ask { .. } | Input::Follow { .. })));
        let purge = c.step(T0 + 10 * MIN, &inputs);
        assert!(purge.iter().filter(|a| matches!(a, Act::Remove { .. })).count() >= 2);
        assert!(c.asks().is_empty() && c.following().is_empty());
    }
    #[test]
    fn recovery_repairs_and_adopts_only_the_exact_files_the_capture_recorded() {
        let _one = EVENT_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let _ = drain_events();
        let dir = std::env::temp_dir().join(format!("jasktv-run-recover-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        // With no jobs left the runner finishes the recovered part and rests after one round.
        let core = recording_core_with(&dir, json!({ "shared": [] }));
        let folder = folder_of(&core);
        std::fs::create_dir_all(&folder).unwrap();
        let good = folder.join("Show.ts");
        let other = folder.join("Show-other.ts");
        std::fs::write(&good, vec![0x47u8; 381]).unwrap();
        std::fs::write(&other, vec![0x47u8; 5]).unwrap();
        let me = me_of(&core);
        let e = ActiveEntry {
            job: "j1".into(), lease: Lease { job: "j1".into(), holder: me.clone(), epoch: 1, until: None },
            folder: folder.to_string_lossy().to_string(), name: "Show".into(), started: T0, files: Some(vec!["Show.ts".into()]),
        };
        let legacy = ActiveEntry { job: "j2".into(), lease: Lease { job: "j2".into(), ..e.lease.clone() }, files: None, ..e.clone() };
        let root = crate::recordings_routes::remember_root(&core, &folder);
        let id = crate::recordings_routes::file_id_at(&good).unwrap();
        crate::recordings_routes::remember_owned(&core, &root, "Show.ts", &id);
        let marker = crate::recordings_routes::active_path(&core);
        write_active_entries(&marker, &[e, legacy]);
        assert!(marker.exists());
        run_loop(core.clone());
        assert!(marker.exists(), "the older marker without a file list was discarded");
        let left: Vec<ActiveEntry> = crate::link::read_kept(&marker).unwrap();
        assert!(left.iter().any(|e| e.job == "j2" && e.files.is_none()) && left.iter().all(|e| e.job != "j1"), "the older marker was not preserved alone");
        let done: Finished = serde_json::from_value(core.link.shared("rec", "done|j1").unwrap()).unwrap();
        assert_eq!(done.parts.len(), 1);
        assert_eq!(done.parts[0].file, "Show.ts");
        assert_eq!(done.parts[0].bytes, 376);
        assert_eq!(std::fs::metadata(&good).unwrap().len(), 376);
        assert!(core.link.shared("rec", "done|j2").is_none(), "a marker without an exact file list adopted or missed a file");
        assert_eq!(std::fs::metadata(&other).unwrap().len(), 5, "an unrelated file sharing the name prefix was repaired");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recovery_leaves_a_replacement_file_with_the_old_name_and_size_untouched() {
        let _one = EVENT_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let _ = drain_events();
        let dir = std::env::temp_dir().join(format!("jasktv-run-replace-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        let core = recording_core_with(&dir, json!({ "shared": [] }));
        let folder = folder_of(&core);
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("Show.ts");
        std::fs::write(&path, vec![0x47u8; 376]).unwrap();
        let root = crate::recordings_routes::remember_root(&core, &folder);
        let id = crate::recordings_routes::file_id_at(&path).unwrap();
        crate::recordings_routes::remember_owned(&core, &root, "Show.ts", &id);
        std::fs::remove_file(&path).unwrap();
        let replacement = vec![0x01u8; 376];
        std::fs::write(&path, &replacement).unwrap();
        let me = me_of(&core);
        let e = ActiveEntry {
            job: "j1".into(), lease: Lease { job: "j1".into(), holder: me, epoch: 1, until: None },
            folder: folder.to_string_lossy().to_string(), name: "Show".into(), started: T0, files: Some(vec!["Show.ts".into()]),
        };
        let marker = crate::recordings_routes::active_path(&core);
        write_active_entries(&marker, &[e]);
        run_loop(core.clone());
        assert_eq!(std::fs::read(&path).unwrap(), replacement, "recovery cut or adopted a replacement file");
        assert!(core.link.shared("rec", "done|j1").is_none(), "a replacement file became a recording");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_late_capture_is_part_even_when_its_file_closed_cleanly() {
        let j = job("j1", T0, "src", "one");
        let mut c = ready("main", vec![j.clone()], T0 - HOUR);
        let start = c.step(T0 + 30 * MIN, &[]);
        let epoch = has_start(&start, "j1").expect("capture starts late");
        let ended = c.step(j.until, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch, root: String::new(), ending: Ending::Done, files: vec![("late.ts".into(), 188)], bytes: 188, why: None }]);
        let f = c.finished().get("j1").expect("finished");
        assert_eq!(f.state, JobState::Part, "a late capture was labelled whole");
        assert_eq!(f.why.as_deref(), Some("incomplete"));
        assert!(ended.iter().any(|a| matches!(a, Act::Done(d) if d.job == "j1")));
    }

    #[test]
    fn a_changed_programme_end_moves_an_active_captures_stop_deadline() {
        let j = job("j1", T0, "src", "one");
        let mut c = ready("main", vec![j.clone()], T0 - HOUR);
        let start = c.step(T0, &[]);
        assert!(has_start(&start, "j1").is_some());
        assert_eq!(c.runs().get("j1").unwrap().stop_at, j.until);
        let mut longer = j.clone();
        longer.end += 30 * MIN;
        longer.until += 30 * MIN;
        c.step(T0 + 1000, &[Input::Jobs(vec![longer.clone()])]);
        assert_eq!(c.runs().get("j1").unwrap().stop_at, longer.until, "the active capture kept its old stop deadline");
    }

    #[test]
    fn a_denied_login_is_permanent_even_if_the_window_closes_at_the_same_time() {
        assert_eq!(natural_ending(capture::End::Refused(403)), (Ending::Denied, None));
        assert_eq!(stop_ending(capture::End::Refused(403), StopWhy::Window), (Ending::Denied, None));
    }

    #[test]
    fn a_capture_that_ends_early_reports_ended_without_a_stop_request() {
        let _one = EVENT_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let _ = drain_events();
        let dir = std::env::temp_dir().join(format!("jasktv-run-early-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        let r = Rule { id: "r1".into(), kind: super::super::Kind::Series, key: "Show".into(), title: "Show".into(),
            source: "p1".into(), stream: "s1".into(), channel: "Ch".into(), at: T0, end: T0 + HOUR,
            by: who("device-1", "Sam"), ..Default::default() };
        let core = recording_core(&dir, &r);
        let folder = folder_of(&core);
        let me = me_of(&core);
        let active_path = crate::recordings_routes::active_path(&core);
        let _ = std::fs::create_dir_all(active_path.parent().unwrap());
        let mut machine = Machine {
            core: core.clone(), me: me.clone(), coord: Coordinator::new(&me), captures: HashMap::new(),
            active_path, seen_acts: Default::default(), seen_done: BTreeMap::new(), followers: HashMap::new(), unsaved_done: BTreeMap::new(),
        };
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let serving = std::thread::spawn(move || {
            if let Ok(req) = server.recv() {
                let _ = req.respond(tiny_http::Response::empty(429));
            }
        });
        let j = job("j1", T0, "src", "one");
        let root = crate::recordings_routes::remember_root(&core, &folder);
        machine.begin_capture(j, 1, format!("http://127.0.0.1:{port}/live.ts"), Vec::new(), folder, root);
        let until = Instant::now() + Duration::from_secs(5);
        let mut got = None;
        while Instant::now() < until {
            for input in drain_events() {
                if let Input::Ended { job, ending, .. } = input {
                    got = Some((job, ending));
                }
            }
            if got.is_some() { break; }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(got, Some(("j1".into(), Ending::Refused)), "an early worker exit did not reach the coordinator without stop");
        assert!(machine.captures.get(&("j1".into(), 1)).is_none_or(|r| r.finished.load(Ordering::Acquire)));
        let _ = serving.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_fleet_shares_one_roster_and_only_its_first_candidate_claims() {
        let dir = std::env::temp_dir().join(format!("jasktv-run-roster-{}-{}", std::process::id(), crate::link::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = crate::link::Link::load(dir.join("state.json"), "", 0, "full", vec![]);
        let local = Recorder { id: "phone".into(), kind: Device::Phone, able: true, main: true, free: ROOM, folder: true };
        let peer = Recorder { id: "desk".into(), kind: Device::Desktop, able: true, main: true, free: ROOM, folder: true };
        let mut seen = BTreeSet::new();
        let mut seen_done = BTreeMap::new();
        let mut last = None;
        let mut inputs = Vec::new();
        record_inputs_with(&link, "phone", local, &[peer.clone()], &mut seen, &mut seen_done, &mut last, &mut inputs);
        let roster = inputs.iter().find_map(|i| match i { Input::Devices(d) => Some(d.clone()), _ => None }).expect("roster");
        assert_eq!(roster.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["desk", "phone"]);
        assert!(roster.iter().all(|d| !d.main), "an empty fleet marks nobody main");

        let j = job("j1", T0, "src", "one");
        let set_up = |me: &str| {
            let mut c = Coordinator::new(me);
            c.step(T0 - HOUR, &[
                Input::Fleet(Fleet::default()),
                Input::Devices(roster.clone()),
                Input::Jobs(vec![j.clone()]),
                used("src", 1, vec![]),
            ]);
            c
        };
        let mut desk = set_up("desk");
        let mut phone = set_up("phone");
        let d = desk.step(T0, &[]);
        let p = phone.step(T0, &[]);
        assert_eq!(has_start(&d, "j1"), Some(1));
        assert!(has_start(&p, "j1").is_none(), "a lower candidate waited instead of opening a second stream");
        assert_eq!((desk.leases.get("j1").map(|l| l.holder.as_str()), phone.leases.get("j1").map(|l| l.holder.as_str())), (Some("desk"), None));
        // Equal epochs resolve to the same holder on both devices, whatever roster each had.
        let a = Lease { job: "j1".into(), holder: "desk".into(), epoch: 1, until: None };
        let b = Lease { job: "j1".into(), holder: "phone".into(), epoch: 1, until: None };
        phone.step(T0 + 1, &[Input::Lease(b.clone()), Input::Lease(a.clone())]);
        desk.step(T0 + 1, &[Input::Lease(a.clone()), Input::Lease(b.clone())]);
        assert_eq!(phone.leases.get("j1").map(|l| l.holder.as_str()), Some("desk"));
        assert_eq!(desk.leases.get("j1").map(|l| l.holder.as_str()), Some("desk"));
        drop(link);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_or_unconfirmed_release_keeps_blocking_and_a_fresh_use_starts_after_confirmation() {
        let j = job("j1", T0, "src", "one");
        let mut c = ready("main", vec![j.clone()], T0 - HOUR);
        let v = vec![watcher("tv", "src", "other")];
        c.step(j.from - SOON, &[used("src", 1, v.clone())]);
        c.step(j.from - MIN, &[]); // asked again a minute before, which is the time a viewer has to answer
        let deadline = c.step(T0, &[]);
        assert!(deadline.iter().any(|a| matches!(a, Act::Release { device, key, .. } if device == "tv" && key == "live|src|other")));
        // The stop came back failed: the viewer still blocks, and no new release is sent before the retry wait.
        let failed = c.step(T0 + 100, &[
            Input::Released { job: "j1".into(), device: "tv".into(), key: "live|src|other".into(), ok: false },
            used("src", 1, v.clone()),
        ]);
        assert!(has_start(&failed, "j1").is_none());
        assert!(failed.iter().all(|a| !matches!(a, Act::Release { .. })));
        // Confirmed stop still waits for fresh occupancy rather than trusting the old viewer list.
        let confirmed = c.step(T0 + 200, &[Input::Released { job: "j1".into(), device: "tv".into(), key: "live|src|other".into(), ok: true }]);
        assert!(has_start(&confirmed, "j1").is_none(), "old occupancy would still count the viewer it removed");
        let start = c.step(T0 + 300, &[used("src", 1, vec![])]);
        assert!(has_start(&start, "j1").is_some());
    }

    #[test]
    fn recording_admission_counts_provider_connections_reservations_and_remote_captures() {
        let j = job("j1", T0, "src", "one");
        let busy_counted = ready("main", vec![j.clone()], T0 - HOUR);
        let mut c = busy_counted;
        let a = c.step(T0, &[busy("src", 1, vec![], 0, Some(1))]);
        assert!(has_start(&a, "j1").is_none(), "a closed stream still counted blocks a paid capture");
        let b = c.step(T0 + 1000, &[busy("src", 1, vec![], 1, None)]);
        assert!(has_start(&b, "j1").is_none(), "a reservation or recently ended stream blocks a paid capture");
        let ok = c.step(T0 + 2000, &[busy("src", 1, vec![], 0, Some(0))]);
        assert!(has_start(&ok, "j1").is_some(), "a fresh zero count lets it start");

        let other = job("j2", T0, "src", "two");
        let mut remote = ready("main", vec![j, other], T0 - HOUR);
        let lease = Lease { job: "j2".into(), holder: "phone".into(), epoch: 7, until: Some(T0 + HOUR) };
        let acts = remote.step(T0, &[Input::Lease(lease), used("src", 1, vec![])]);
        assert!(has_start(&acts, "j1").is_none(), "another device's recording on the same login blocks this one");
    }

    #[test]
    fn a_replayed_heartbeat_does_not_refresh_liveness_for_a_dead_holder() {
        let j = job("j1", T0, "src", "one");
        let mut main = ready("main", vec![j.clone()], T0 - HOUR);
        let first = main.step(T0, &[]);
        let e1 = has_start(&first, "j1").expect("main starts");
        let lease = main.leases.get("j1").cloned().unwrap();
        let mut phone = ready("phone", vec![j.clone()], T0 - HOUR);
        phone.step(T0, &[
            Input::Lease(Lease { job: "j1".into(), holder: "main".into(), epoch: e1, until: Some(j.until) }),
            Input::Heartbeat { lease: lease.clone(), at: T0, parts: vec![], bytes: 0 },
        ]);
        // Snapshots replay the same lease and heartbeat while another record changes.
        for t in [T0 + 30_000, T0 + 60_000, T0 + 85_000] {
            let acts = phone.step(t, &[
                Input::Lease(Lease { job: "j1".into(), holder: "main".into(), epoch: e1, until: Some(j.until) }),
                Input::Heartbeat { lease: lease.clone(), at: T0, parts: vec![], bytes: 0 },
            ]);
            assert!(has_start(&acts, "j1").is_none());
        }
        let take = phone.step(T0 + 90_000, &[]);
        let e2 = has_start(&take, "j1").expect("phone takes over after the holder's real silence");
        assert!(e2 > e1);
    }

    #[test]
    fn a_paid_capture_waits_for_a_login_table_to_have_been_loaded() {
        let j = job("j1", T0, "src", "one");
        let mut c = Coordinator::new("main");
        c.step(T0 - HOUR, &[
            Input::Fleet(Fleet { main: "main".into(), ..Default::default() }),
            Input::Devices(vec![Recorder { id: "main".into(), kind: Device::Desktop, able: true, main: true, free: 0, folder: true }]),
            Input::Jobs(vec![j]),
        ]);
        let early = c.step(T0, &[]);
        assert!(has_start(&early, "j1").is_none(), "a due job started with no occupancy information");
        let later = c.step(T0 + 1, &[used("src", 1, vec![])]);
        assert!(has_start(&later, "j1").is_some());
    }

    #[test]
    fn a_replay_waits_for_exclusive_lease_and_order_and_retries_with_backoff() {
        let mut j = job("j1", T0, "src", "one");
        j.archive = true;
        let queue = |me: &str| {
            let mut c = ready(me, vec![j.clone()], T0 - HOUR);
            c.step(T0 - 2 * MIN - MIN, &[Input::Answer { job: "j1".into(), device: "tv".into(), choice: Answer::Keep, by: who("tv", "Ann") }]);
            c
        };
        let mut main = queue("main");
        let mut phone = queue("phone");
        assert_eq!(main.runs().get("j1").unwrap().status, Status::Replay);
        let start_at = T0 + HOUR + 1000;
        let started = main.step(start_at, &[used("src", 1, vec![])]);
        let epoch = has_start(&started, "j1").expect("the first candidate starts the replay");
        let other = phone.step(start_at, &[used("src", 1, vec![])]);
        assert!(has_start(&other, "j1").is_none(), "the second device started the same replay without the lease");
        let refused = main.step(start_at + 1000, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch, root: String::new(), ending: Ending::Refused, files: vec![], bytes: 0, why: Some("stream".into()) }]);
        assert_eq!(main.runs().get("j1").unwrap().status, Status::Replay);
        let saved = refused.iter().find_map(|a| match a { Act::Save { key, value } if key == "retry|j1" => Some(value.clone()), _ => None }).expect("retry state persisted");
        assert_eq!(saved["tries"].as_u64(), Some(1));
        let at = saved["at"].as_i64().unwrap();
        assert!(at > start_at + 1000, "no backoff before the next attempt");
        assert!(has_start(&main.step(at - 1000, &[used("src", 1, vec![])]), "j1").is_none(), "retried before its backoff");
        assert!(has_start(&main.step(at, &[used("src", 1, vec![])]), "j1").is_some(), "did not retry when the wait ended");
        // A permanent refusal ends the replay instead of retrying.
        let e2 = main.leases.get("j1").map(|l| l.epoch).unwrap_or(1);
        let denied = main.step(at + 1000, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e2, root: String::new(), ending: Ending::Denied, files: vec![], bytes: 0, why: Some("refused".into()) }]);
        assert_eq!(main.runs().get("j1").unwrap().status, Status::Done);
        assert!(denied.iter().all(|a| !matches!(a, Act::Save { key, .. } if key == "retry|j1")));
        assert!(denied.iter().any(|a| matches!(a, Act::Remove { key } if key == "retry|j1")));
    }

    #[test]
    fn replay_refusals_keep_counting_until_the_limit_and_a_completed_replay_clears_its_record() {
        let mut j = job("j1", T0, "src", "one");
        j.archive = true;
        let queue = |me: &str| {
            let mut c = ready(me, vec![j.clone()], T0 - HOUR);
            c.step(T0 - 2 * MIN - MIN, &[Input::Answer { job: "j1".into(), device: "tv".into(), choice: Answer::Keep, by: who("tv", "Ann") }]);
            c
        };
        let mut c = queue("main");
        let mut at = T0 + HOUR + 1000;
        let mut previous = 0i64;
        for attempt in 1..=REPLAY_TRIES {
            let started = c.step(at, &[used("src", 1, vec![])]);
            let epoch = has_start(&started, "j1").unwrap_or_else(|| panic!("replay attempt {attempt} did not start"));
            let refused = c.step(at + 1000, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch, root: String::new(), ending: Ending::Refused, files: vec![], bytes: 0, why: Some("stream".into()) }]);
            if attempt < REPLAY_TRIES {
                let saved = refused.iter().find_map(|a| match a { Act::Save { key, value } if key == "retry|j1" => Some(value.clone()), _ => None }).expect("retry state persisted");
                assert_eq!(saved["tries"].as_u64(), Some(attempt as u64), "attempt count reset by the next start");
                let next = saved["at"].as_i64().unwrap();
                assert!(next > previous && next > at, "backoff did not grow: {next} after {previous}");
                previous = next;
                at = next;
            } else {
                assert_eq!(c.runs().get("j1").unwrap().status, Status::Done);
                assert!(refused.iter().all(|a| !matches!(a, Act::Save { key, .. } if key == "retry|j1")));
                assert!(refused.iter().any(|a| matches!(a, Act::Remove { key } if key == "retry|j1")));
            }
        }
        assert!(has_start(&c.step(previous + HOUR, &[used("src", 1, vec![])]), "j1").is_none(), "a replay restarted after its limit");
        let mut ok = queue("main");
        let start = ok.step(T0 + HOUR + 1000, &[used("src", 1, vec![])]);
        let epoch = has_start(&start, "j1").expect("replay starts");
        let refused = ok.step(T0 + HOUR + 2000, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch, root: String::new(), ending: Ending::Refused, files: vec![], bytes: 0, why: Some("stream".into()) }]);
        let at = refused.iter().find_map(|a| match a { Act::Save { value, .. } => value["at"].as_i64(), _ => None }).unwrap();
        let start = ok.step(at, &[used("src", 1, vec![])]);
        let epoch = has_start(&start, "j1").expect("second replay starts");
        let done = ok.step(at + 1000, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch, root: String::new(), ending: Ending::DoneWithDuration(j.end - j.at), files: vec![("one.ts".into(), 188)], bytes: 188, why: None }]);
        assert!(done.iter().any(|a| matches!(a, Act::Remove { key } if key == "retry|j1")), "completed replay kept its retry record");
        assert!(done.iter().any(|a| matches!(a, Act::Done(f) if f.state == JobState::Replay)));
    }

    #[test]
    fn a_capture_keeps_its_own_folder_when_the_library_moves_before_removal() {
        let _one = EVENT_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let _ = drain_events();
        let dir = std::env::temp_dir().join(format!("jasktv-run-root-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        let server = tiny_http::Server::http((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let base = format!("http://{}", server.server_addr().to_ip().unwrap());
        let playlist = json!({ "kind": "XTREAM", "url": base, "username": "", "password": "", "enabled": true });
        let core = recording_core_with(&dir, json!({ "pl": { "src": playlist }, "shared": [] }));
        let serving = std::thread::spawn(move || {
            let list = server.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
            assert!(list.url().ends_with(".m3u8"));
            let text = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1.0,\npart.ts\n#EXT-X-ENDLIST\n";
            list.respond(tiny_http::Response::from_string(text)).unwrap();
            let part = server.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
            assert!(part.url().ends_with("part.ts"));
            part.respond(tiny_http::Response::from_data(vec![0x47u8; 188])).unwrap();
        });
        let me = me_of(&core);
        let mut machine = Machine {
            core: core.clone(), me: me.clone(), coord: Coordinator::new(&me), captures: HashMap::new(),
            active_path: crate::recordings_routes::active_path(&core), seen_acts: Default::default(), seen_done: BTreeMap::new(), followers: HashMap::new(), unsaved_done: BTreeMap::new(),
        };
        let j = job("j1", T0, "src", "1");
        let start = machine.coord.step(T0, &[Input::Fleet(Fleet { main: me, ..Default::default() }), Input::Jobs(vec![j.clone()]), used("src", 1, vec![])]);
        let epoch = has_start(&start, "j1").unwrap();
        let old = folder_of(&core);
        machine.start_capture(j, epoch, false);
        let limit = Instant::now() + Duration::from_secs(12);
        let ended = loop {
            if let Some(event) = drain_events().into_iter().find(|i| matches!(i, Input::Ended { job, .. } if job == "j1")) { break event; }
            assert!(Instant::now() < limit, "the capture did not end");
            std::thread::sleep(Duration::from_millis(10));
        };
        serving.join().unwrap();
        for act in machine.coord.step(T0 + 1000, &[ended]) {
            machine.carry(act);
        }
        let done: Finished = serde_json::from_value(core.link.shared("rec", "done|j1").unwrap()).unwrap();
        assert_eq!(done.parts.len(), 1);
        let part = &done.parts[0];
        assert_eq!(part.root, crate::recordings_routes::root_id(&old));
        let recorded = old.join(&part.file);
        assert_eq!(std::fs::read(&recorded).unwrap(), vec![0x47u8; 188]);
        let new = dir.join("new-library");
        std::fs::create_dir_all(&new).unwrap();
        core.library.as_ref().unwrap().choose(|c| c.dir = new.to_string_lossy().into_owned());
        let other = new.join(&part.file);
        std::fs::write(&other, vec![0x48u8; 188]).unwrap();
        let (code, reply) = crate::recordings_routes::answer(&core, &["j1", "remove"], &Default::default(), Some(b"{}"));
        assert_eq!(code, 200, "{reply}");
        assert!(!recorded.exists());
        assert_eq!(std::fs::read(&other).unwrap(), vec![0x48u8; 188]);
        assert!(core.link.shared("rec", "done|j1").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn another_devices_clock_can_neither_fill_a_local_gap_nor_spoil_a_whole_capture() {
        let j = job("j1", T0, "src", "one");
        for (start, foreign_start, foreign_end, expected) in [
            (T0 + 10 * MIN, T0 - MIN, T0 + 10 * MIN, JobState::Part),
            (T0, T0 - HOUR, T0 - 30 * MIN, JobState::Whole),
        ] {
            let mut c = ready("main", vec![j.clone()], T0 - HOUR);
            let epoch = has_start(&c.step(start, &[]), "j1").unwrap();
            let foreign = Part { job: j.id.clone(), device: "phone".into(), epoch, file: "other.ts".into(), bytes: 188,
                started: foreign_start, ended: foreign_end, state: PartState::Part, ..Default::default() };
            c.step(start + 1000, &[Input::Part(foreign)]);
            let acts = c.step(j.until, &[Input::Ended { job: j.id.clone(), device: "main".into(), epoch, root: String::new(),
                ending: Ending::Done, files: vec![("local.ts".into(), 188)], bytes: 188, why: None }]);
            let done = acts.iter().find_map(|a| match a { Act::Done(f) => Some(f), _ => None }).unwrap();
            assert_eq!(done.state, expected);
            assert_eq!(done.parts.len(), 2);
            assert!(done.parts.iter().any(|p| p.device == "phone" && p.state == PartState::Part));
        }
    }

    #[test]
    fn two_files_from_one_short_replay_do_not_count_the_same_time_twice() {
        let mut j = job("j1", T0, "src", "one");
        j.archive = true;
        let mut c = ready("main", vec![j.clone()], T0 - HOUR);
        c.step(j.from - NOW, &[Input::Answer { job: j.id.clone(), device: "tv".into(), choice: Answer::Keep, by: who("tv", "Ann") }]);
        let at = j.end + MIN;
        let epoch = has_start(&c.step(at, &[]), "j1").unwrap();
        let files = vec![("one.ts".into(), 188), ("two.ts".into(), 188)];
        c.step(at + 32 * MIN, &[Input::Ended { job: j.id.clone(), device: "main".into(), epoch, root: String::new(), ending: Ending::Done, files, bytes: 376, why: None }]);
        let done = c.finished().get("j1").unwrap();
        assert_eq!(done.parts.len(), 2);
        assert_eq!((done.state, done.why.as_deref()), (JobState::Part, Some("incomplete")));
    }

    #[test]
    fn replay_uses_the_written_playlist_duration_for_a_fast_finish_and_a_window_stop() {
        let _one = EVENT_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let _ = drain_events();
        let dir = std::env::temp_dir().join(format!("jasktv-run-duration-{}-{}", std::process::id(), crate::link::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        for (seconds, stop, elapsed, expected) in [(3600, false, MIN, JobState::Replay), (1800, true, HOUR, JobState::Part)] {
            let mut j = job("j1", T0, "src", "one");
            j.archive = true;
            let mut c = ready("main", vec![j.clone()], T0 - HOUR);
            c.step(j.from - NOW, &[Input::Answer { job: j.id.clone(), device: "tv".into(), choice: Answer::Keep, by: who("tv", "Ann") }]);
            let at = j.end + MIN;
            let epoch = has_start(&c.step(at, &[]), "j1").unwrap();
            let server = tiny_http::Server::http((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
            let url = format!("http://{}/clip.m3u8", server.server_addr().to_ip().unwrap());
            let serving = std::thread::spawn(move || {
                let list = server.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
                let end = if stop { "" } else { "#EXT-X-ENDLIST\n" };
                let text = format!("#EXTM3U\n#EXT-X-TARGETDURATION:{seconds}\n#EXTINF:{seconds},\npart.ts\n{end}");
                list.respond(tiny_http::Response::from_string(text)).unwrap();
                let part = server.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
                part.respond(tiny_http::Response::from_data(vec![0x47u8; 188])).unwrap();
            });
            let (tx, rx) = std::sync::mpsc::channel();
            let cap = capture::start(&url, &[], &dir, "clip", || false, move |p| {
                if p.bytes > 0 { let _ = tx.send(()); }
            });
            let why = Arc::new(Mutex::new(None));
            watch_capture(cap.clone(), why.clone(), Arc::new(AtomicBool::new(false)), j.id.clone(), "main".into(), epoch, String::new(), dir.clone());
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            if stop {
                *why.lock().unwrap() = Some(StopWhy::Window);
                cap.stop();
            }
            serving.join().unwrap();
            let limit = Instant::now() + Duration::from_secs(5);
            let ended = loop {
                if let Some(event) = drain_events().into_iter().find(|i| matches!(i, Input::Ended { job, .. } if job == "j1")) { break event; }
                assert!(Instant::now() < limit, "the capture did not end");
                std::thread::sleep(Duration::from_millis(10));
            };
            c.step(at + elapsed, &[ended]);
            let done = c.finished().get("j1").unwrap();
            assert_eq!(done.state, expected);
            assert_eq!(done.why.as_deref(), stop.then_some("incomplete"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
