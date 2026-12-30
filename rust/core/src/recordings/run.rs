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
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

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
    pub choice: Option<Answer>,
    pub choice_by: Option<Who>,
    pub choice_at: i64,
    pub released: Vec<String>,
    pub followed: Vec<String>,
    pub warned: bool,
    pub replay: bool,
    pub stop_at: i64,
    pub stopped: bool,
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
}

/// How a capture ended, without any address or path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    Done,
    Asked,
    Incomplete,
    Full,
    Lost,
    Refused,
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
    Use { login: String, allowed: usize, viewers: Vec<Viewer> },
    Watch { device: String, source: String, stream: String },
    Answer { job: String, device: String, choice: Answer, by: Who },
    Control { job: String, action: Control, by: Who },
    Heartbeat { lease: Lease, at: i64, parts: Vec<Part>, bytes: u64 },
    Lease(Lease),
    Part(Part),
    Done(Finished),
    Progress { job: String, epoch: u64, bytes: u64 },
    Ended { job: String, device: String, epoch: u64, ending: Ending, files: Vec<(String, u64)>, bytes: u64, why: Option<String> },
    Disk { free: Option<u64> },
    Recovered { job: String, device: String, lease: Option<Lease>, parts: Vec<Part> },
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
}

impl Default for LoginState {
    fn default() -> Self {
        LoginState { allowed: 1, viewers: Vec::new() }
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
    runs: BTreeMap<String, Run>,
    leases: BTreeMap<String, Lease>,
    max_epoch: BTreeMap<String, u64>,
    logins: BTreeMap<String, LoginState>,
    sources: BTreeMap<String, String>,
    /// Internal planner blocks from a stop (Whole so the same episode isn't tried again) and misses (Part/Missed
    /// so the planner may choose a later airing).
    internal_done: Vec<Done>,
    finished: BTreeMap<String, Finished>,
    history: Vec<History>,
    disk_free: Option<u64>,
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
            runs: BTreeMap::new(),
            leases: BTreeMap::new(),
            max_epoch: BTreeMap::new(),
            logins: BTreeMap::new(),
            sources: BTreeMap::new(),
            internal_done: Vec::new(),
            finished: BTreeMap::new(),
            history: Vec::new(),
            disk_free: None,
        }
    }

    pub fn run(&self, job: &str) -> Option<&Run> { self.runs.get(job) }
    pub fn runs(&self) -> &BTreeMap<String, Run> { &self.runs }
    pub fn finished(&self) -> &BTreeMap<String, Finished> { &self.finished }
    pub fn history(&self) -> &[History] { &self.history }
    pub fn has_work(&self) -> bool {
        !self.rules.is_empty() || !self.explicit_jobs.is_empty() || !self.jobs.is_empty()
            || self.runs.values().any(|r| r.capture_epoch.is_some() || r.status == Status::Replay)
    }

    /// Whether a job is near enough that the provider's login table is worth asking.
    pub fn near_stream(&self, now: i64) -> bool {
        self.jobs.iter().any(|(id, j)| {
            self.runs.get(id).is_none_or(|r| r.status != Status::Done)
                && now >= j.from.saturating_sub(SOON)
                && now <= j.until.saturating_add(SOON)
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
                at(job.end);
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
                Input::Use { login, allowed, viewers } => {
                    self.logins.insert(login.clone(), LoginState { allowed: (*allowed).max(1), viewers: viewers.clone() });
                }
                Input::Watch { device, source, stream } => {
                    let found = self.runs.iter().find(|(id, r)| {
                        r.status == Status::Recording
                            && r.capture_epoch.is_some()
                            && self.jobs.get(*id).is_some_and(|j| &j.source == source && &j.stream == stream)
                    }).map(|(id, _)| id.clone());
                    if let Some(job) = found {
                        acts.push(Act::Follow { job, device: device.clone() });
                    }
                }
                Input::Answer { job, device, choice, by } => {
                    self.on_answer(now, job, device, *choice, by, &mut acts);
                }
                Input::Control { job, action, by } => {
                    self.on_control(now, job, *action, by, &mut acts);
                }
                Input::Heartbeat { lease, at, parts, bytes } => {
                    self.on_lease(now, lease, Some((at, parts, *bytes)), &mut acts);
                }
                Input::Lease(lease) => {
                    self.on_lease(now, lease, None, &mut acts);
                }
                Input::Part(part) => {
                    if let Some(run) = self.runs.get_mut(&part.job) {
                        push_part(&mut run.parts, part.clone());
                        run.bytes = run.parts.iter().map(|p| p.bytes).sum();
                    }
                }
                Input::Done(done) => {
                    self.merge_finished(done);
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
                Input::Ended { job, device, epoch, ending, files, bytes, why } => {
                    self.on_ended(now, job, device, *epoch, *ending, files, *bytes, why.as_deref(), &mut acts);
                }
                Input::Disk { free } => {
                    self.disk_free = *free;
                }
                Input::Recovered { job, device, lease, parts } => {
                    let mut r = self.runs.remove(job).unwrap_or_default();
                    r.job = job.clone();
                    for p in parts {
                        push_part(&mut r.parts, p.clone());
                    }
                    r.bytes = r.parts.iter().map(|p| p.bytes).sum();
                    let mine_lease = lease.as_ref().filter(|l| l.holder == self.me).cloned();
                    if let Some(l) = lease {
                        self.runs.insert(job.clone(), r);
                        self.on_lease(now, l, None, &mut acts);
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
                Input::Wake => {}
            }
        }
        self.advance(now, &mut acts);
        acts
    }

    fn recompute(&mut self, now: i64) {
        let mut all_done = self.plan_done.clone();
        all_done.extend(self.internal_done.iter().cloned());
        let planned = if self.rules.is_empty() { Vec::new() } else { plan::jobs(&self.rules, &self.airings, &all_done, now) };
        let mut jobs: BTreeMap<String, Job> = BTreeMap::new();
        for j in planned {
            jobs.insert(j.id.clone(), j);
        }
        for (id, j) in &self.explicit_jobs {
            jobs.entry(id.clone()).or_insert_with(|| j.clone());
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
            self.fleet.main.clone()
        } else {
            self.devices.iter().find(|d| d.main).map(|d| d.id.clone()).unwrap_or_else(|| self.me.clone())
        };
        add(&main_id);
        for id in &self.fleet.order {
            add(id);
        }
        let adjusted: Vec<Recorder> = self.devices.iter().map(|d| Recorder { main: d.main || d.id == self.fleet.main, ..d.clone() }).collect();
        for id in plan::turn(&adjusted, job) {
            add(&id);
        }
        if order.is_empty() {
            order.push(self.me.clone());
        }
        order
    }

    fn holder_wins(&self, job: &Job, a: &str, b: &str) -> bool {
        let order = self.candidates(job);
        let pos = |id: &str| order.iter().position(|x| x == id).unwrap_or(usize::MAX);
        if a == b {
            return true;
        }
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
        state
            .viewers
            .iter()
            .filter(|v| !(v.source == job.source && v.stream == job.stream && !v.source.is_empty()))
            .filter(|v| !released.contains(&v.who.device))
            .cloned()
            .collect()
    }

    fn conflict_with(&self, job: &Job, released: &[String]) -> bool {
        if !Self::uses_stream(job) {
            return false;
        }
        let blockers = self.blockers_with(job, released);
        if blockers.is_empty() {
            return false;
        }
        let login = self.login_of(job);
        let allowed = self.logins.get(&login).map_or(1, |l| l.allowed.max(1));
        let other_recordings = self.recordings_on(&login, &job.id);
        blockers.len() + other_recordings >= allowed
    }

    fn recordings_on(&self, login: &str, except: &str) -> usize {
        self.runs
            .iter()
            .filter(|(id, r)| id.as_str() != except && r.capture_epoch.is_some())
            .filter(|(id, _)| self.jobs.get(*id).is_some_and(|j| self.login_of(j) == login))
            .count()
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

    fn release_blockers(&mut self, job: &Job, by: &Who, acts: &mut Vec<Act>) {
        let already = self.runs.get(&job.id).map(|r| r.released.clone()).unwrap_or_default();
        let blockers = self.blockers_with(job, &already);
        let key = stream_key(job);
        let Some(run) = self.runs.get_mut(&job.id) else { return };
        for v in blockers {
            if v.who.device.is_empty() || run.released.contains(&v.who.device) {
                continue;
            }
            run.released.push(v.who.device.clone());
            acts.push(Act::Release { job: job.id.clone(), device: v.who.device, key: key.clone(), by: by.clone() });
        }
    }

    fn save_act(now: i64, job: &str, action: &str, by: &Who, acts: &mut Vec<Act>) {
        let value = json!({ "job": job, "action": action, "by": by, "at": now });
        acts.push(Act::Save { key: format!("act|{now}-{job}"), value });
    }

    fn on_answer(&mut self, now: i64, job_id: &str, device: &str, choice: Answer, by: &Who, acts: &mut Vec<Act>) {
        let Some(job) = self.jobs.get(job_id).cloned() else { return };
        let Some(run) = self.runs.get_mut(job_id) else { return };
        if run.status == Status::Done || run.capture_epoch.is_some() {
            return;
        }
        let now_round = now >= job.from.saturating_sub(NOW);
        run.choice = Some(choice);
        run.choice_by = Some(by.clone());
        run.choice_at = now;
        if by.device.is_empty() && !device.is_empty() {
            let mut fixed = by.clone();
            fixed.device = device.to_string();
            run.choice_by = Some(fixed);
        }
        match choice {
            Answer::Keep if now_round => {
                Self::save_act(now, job_id, "keep", by, acts);
                self.cancel_airing(now, &job, by.clone(), "kept watching", true, false, acts);
            }
            Answer::Record if now_round => {
                Self::save_act(now, job_id, "record", by, acts);
                let by = by.clone();
                self.release_blockers(&job, &by, acts);
            }
            _ => {}
        }
    }

    /// Cancel this airing. `try_next`: the planner looks for another airing, else a replay is queued if the channel
    /// archives it. `hard`: a stop also blocks later airings of the same episode (a series keeps other episodes).
    fn cancel_airing(&mut self, now: i64, job: &Job, by: Who, why: &str, try_next: bool, hard: bool, acts: &mut Vec<Act>) {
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
        let before = self.jobs.get(&job.id).map(|j| (j.at, j.from));
        self.recompute(now);
        let next_airing = self.jobs.get(&job.id).is_some_and(|j| before.is_none_or(|(at, from)| j.at != at || j.from != from));
        if try_next && !hard && job.archive && !next_airing {
            // Keep the job known so its catch-up can be fetched after the programme, once its login is free.
            self.internal_done.retain(|d| !(d.job == job.id && d.at == job.at));
            self.recompute(now);
            if !self.jobs.contains_key(&job.id) {
                self.jobs.insert(job.id.clone(), job.clone());
            }
            let mut run = self.runs.remove(&job.id).unwrap_or_default();
            run.job = job.id.clone();
            run.at = job.at;
            run.end = job.end;
            run.status = Status::Replay;
            run.replay = true;
            run.stopped = false;
            run.why = Some(why.to_string());
            run.by = Some(by);
            run.choice = None;
            run.capture_epoch = None;
            run.beat = 0;
            self.runs.insert(job.id.clone(), run);
        }
    }

    fn on_control(&mut self, now: i64, job_id: &str, action: Control, by: &Who, acts: &mut Vec<Act>) {
        let Some(job) = self.jobs.get(job_id).cloned() else { return };
        self.history.push(History { job: job_id.to_string(), at: now, action: format!("{action:?}").to_lowercase(), by: by.clone() });
        Self::save_act(now, job_id, &format!("{action:?}").to_lowercase(), by, acts);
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
                }
                self.cancel_airing(now, &job, by.clone(), "stopped", false, true, acts);
            }
            Control::Overrule => {
                self.internal_done.retain(|d| !(d.job == job_id && d.at == job.at));
                let was_replay = self.runs.get(job_id).is_some_and(|r| r.replay);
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
                }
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
                self.release_blockers(&job, &by, acts);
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
        let local_epoch = self.runs.get(&lease.job).and_then(|r| r.capture_epoch);
        {
            let run = self.runs.entry(lease.job.clone()).or_default();
            if run.job.is_empty() {
                run.job = lease.job.clone();
            }
            if accept {
                run.seen = now;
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

    #[allow(clippy::too_many_arguments)]
    fn on_ended(
        &mut self,
        now: i64,
        job_id: &str,
        device: &str,
        epoch: u64,
        ending: Ending,
        files: &[(String, u64)],
        bytes: u64,
        why: Option<&str>,
        acts: &mut Vec<Act>,
    ) {
        let Some(job) = self.jobs.get(job_id).cloned() else { return };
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
        let part_state = match ending {
            Ending::Done => PartState::Whole,
            _ => PartState::Part,
        };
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
        if is_mine && run.capture_epoch == Some(epoch) {
            run.capture_epoch = None;
            run.stopped = false;
            acts.push(Act::Unmark { job: job_id.to_string() });
        }
        let lease_holder = self.leases.get(job_id).cloned();
        let finalize = lease_holder.as_ref().map_or(is_mine, |l| l.holder == device && l.epoch == epoch && device == self.me)
            || lease_holder.as_ref().is_some_and(|l| l.holder == self.me && l.epoch == epoch);
        if matches!(ending, Ending::Refused) && job.archive && run.parts.is_empty() {
            run.status = Status::Replay;
            run.replay = true;
            run.job = job_id.to_string();
            run.at = job.at;
            run.end = job.end;
            run.why = Some("stream".into());
            run.stopped = false;
            self.runs.insert(job_id.to_string(), run);
            return;
        }
        if !finalize {
            run.status = Status::Recording;
            for p in &run.parts {
                if p.device == device && p.epoch == epoch {
                    acts.push(Act::Part(p.clone()));
                }
            }
            self.runs.insert(job_id.to_string(), run);
            return;
        }
        run.parts.retain(|p| p.state != PartState::Going || !p.file.is_empty());
        tidy_parts(&mut run.parts);
        let state = if run.parts.is_empty() {
            JobState::Missed
        } else if run.replay && ending == Ending::Done {
            JobState::Replay
        } else if ending == Ending::Done {
            JobState::Whole
        } else {
            JobState::Part
        };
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
        self.finished.insert(job_id.to_string(), finished.clone());
        self.runs.insert(job_id.to_string(), run);
        if is_mine {
            acts.push(Act::Done(finished));
        } else {
            for p in &self.finished.get(job_id).map(|f| f.parts.clone()).unwrap_or_default() {
                acts.push(Act::Part(p.clone()));
            }
        }
    }

    fn advance(&mut self, now: i64, acts: &mut Vec<Act>) {
        let ids: Vec<String> = self.jobs.keys().cloned().collect();
        for id in ids {
            let Some(job) = self.jobs.get(&id).cloned() else { continue };
            let Some(mut run) = self.runs.remove(&id) else { continue };
            if run.job.is_empty() {
                run.job = id.clone();
                run.at = job.at;
                run.end = job.end;
            }
            if run.status == Status::Done {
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
                let other_may_report = holder.as_ref().is_some_and(|l| l.holder != self.me && run.seen > 0);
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
                    acts.push(Act::Done(finished));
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
                    acts.push(Act::Done(finished));
                    self.runs.insert(id, run);
                    continue;
                }
                if now >= job.end && run.capture_epoch.is_none() && !run.stopped {
                    let login = self.login_of(&job);
                    let used = self.logins.get(&login).is_some_and(|l| !l.viewers.is_empty());
                    let busy = self.recordings_on(&login, &id) > 0;
                    if !used && !busy {
                        let epoch = self.next_epoch(&id);
                        let lease = Lease { job: id.clone(), holder: self.me.clone(), epoch, until: Some(job.until) };
                        self.leases.insert(id.clone(), lease.clone());
                        run.capture_epoch = Some(epoch);
                        run.status = Status::Recording;
                        run.stopped = false;
                        run.beat = now;
                        run.seen = now;
                        run.stop_at = now.saturating_add(job.end.saturating_sub(job.at).max(MIN));
                        run.parts.push(Part { job: id.clone(), index: 0, device: self.me.clone(), epoch, file: String::new(), bytes: 0, started: now, ended: 0, state: PartState::Going, why: None });
                        acts.push(Act::Claim { lease: lease.clone(), until: job.until });
                        acts.push(Act::Heartbeat { lease, at: now, parts: run.parts.clone(), bytes: run.bytes });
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
                let blockers = self.blockers_with(&job, &released);
                let targets = if conflict { self.ask_targets_with(&job, &released) } else { Vec::new() };
                match round {
                    Some(Clash::Soon) => {
                        let fresh: Vec<String> = targets.iter().filter(|t| !run.asked_soon.contains(t)).cloned().collect();
                        if !fresh.is_empty() {
                            run.asked_soon.extend(fresh.iter().cloned());
                            acts.push(Act::Ask { job: id.clone(), to: fresh, round: Clash::Soon, title: job.title.clone(), at: now });
                        }
                    }
                    Some(Clash::Now) => {
                        let fresh: Vec<String> = targets.iter().filter(|t| !run.asked_now.contains(t)).cloned().collect();
                        if !fresh.is_empty() {
                            run.asked_now.extend(fresh.iter().cloned());
                            acts.push(Act::Ask { job: id.clone(), to: fresh, round: Clash::Now, title: job.title.clone(), at: now });
                        }
                        if run.choice == Some(Answer::Keep) && run.choice_at >= job.from.saturating_sub(NOW) {
                            let by = run.choice_by.clone().unwrap_or_default();
                            self.runs.insert(id.clone(), run);
                            self.cancel_airing(now, &job, by, "kept watching", true, false, acts);
                            continue;
                        }
                        let by = run.choice_by.clone().unwrap_or_else(|| self.rule_by(&job));
                        for v in blockers {
                            if v.who.device.is_empty() || run.released.contains(&v.who.device) {
                                continue;
                            }
                            run.released.push(v.who.device.clone());
                            acts.push(Act::Release { job: id.clone(), device: v.who.device, key: stream_key(&job), by: by.clone() });
                        }
                    }
                    _ => {}
                }
            }
            // Follow a same-channel watcher instead of a second stream, once per device.
            let viewers: Vec<Viewer> = self
                .logins
                .get(&self.login_of(&job))
                .map(|l| l.viewers.clone())
                .unwrap_or_default();
            for v in viewers.iter().filter(|v| v.source == job.source && v.stream == job.stream && !v.source.is_empty()) {
                if !v.who.device.is_empty() && !run.followed.contains(&v.who.device) {
                    run.followed.push(v.who.device.clone());
                    acts.push(Act::Follow { job: id.clone(), device: v.who.device.clone() });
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
                                now >= job.from.saturating_add(STALE.saturating_mul(me_pos as i64))
                            }
                        }
                        Some(cur) if cur.holder == self.me => cur.epoch == self.max_epoch.get(&id).copied().unwrap_or(cur.epoch),
                        Some(cur) => {
                            let holder_pos = order.iter().position(|x| x == &cur.holder).unwrap_or(0);
                            silent && me_pos > holder_pos && now.saturating_sub(run.seen) >= STALE.saturating_mul((me_pos - holder_pos) as i64)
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
                let login = self.login_of(&job);
                let blockers = self.blockers_with(&job, &run.released);
                let other = self.recordings_on(&login, &id);
                let allowed = self.logins.get(&login).map_or(1, |l| l.allowed.max(1));
                let slot = !Self::uses_stream(&job) || blockers.len() + other < allowed;
                if slot {
                    let beat_due = run.beat != now;
                    run.status = Status::Recording;
                    run.capture_epoch = Some(epoch);
                    run.stopped = false;
                    run.stop_at = job.until;
                    run.beat = now;
                    run.seen = now;
                    run.choice = None;
                    run.parts.push(Part { job: id.clone(), index: 0, device: self.me.clone(), epoch, file: String::new(), bytes: 0, started: now, ended: 0, state: PartState::Going, why: None });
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

fn ending_why(ending: Ending, why: Option<&str>) -> Option<String> {
    if let Some(why) = why.filter(|w| !w.is_empty()) {
        return Some(why.to_string());
    }
    match ending {
        Ending::Done | Ending::Asked => None,
        Ending::Incomplete | Ending::Lost => Some("network".into()),
        Ending::Full => Some("disk".into()),
        Ending::Refused => Some("stream".into()),
    }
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

static EVENTS: OnceLock<(Mutex<Vec<Input>>, Condvar)> = OnceLock::new();
static RUNNING: AtomicBool = AtomicBool::new(false);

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
    let has = core.link.synced(|s| {
        s.shared.keys().any(|(c, k)| c == "rec" && (k.starts_with("rule|") || k.starts_with("job|")))
    });
    if !has {
        return false;
    }
    if RUNNING.swap(true, Ordering::SeqCst) {
        return true;
    }
    let core = core.clone();
    let spawned = std::thread::Builder::new().name("jasktv-record".into()).spawn(move || {
        run_loop(core);
        RUNNING.store(false, Ordering::SeqCst);
    });
    if spawned.is_err() {
        RUNNING.store(false, Ordering::SeqCst);
        return false;
    }
    true
}

struct Running {
    capture: Option<Capture>,
    stop: Arc<AtomicBool>,
    folder: PathBuf,
    job: Job,
    epoch: u64,
}

struct Machine {
    core: Arc<crate::Core>,
    me: String,
    coord: Coordinator,
    captures: HashMap<(String, u64), Running>,
    active_path: PathBuf,
}

fn me_of(core: &crate::Core) -> String {
    core.link.identity().map(|(id, _)| id).unwrap_or_else(|| "here".into())
}

fn folder_of(core: &crate::Core) -> PathBuf {
    core.library.as_ref().map(|l| l.folder()).unwrap_or_else(|| crate::base_dir().join("recordings"))
}

fn kind_of(core: &crate::Core) -> Device {
    match core.link.device_kind() {
        "phone" | "android" => Device::Phone,
        "tv" => Device::Tv,
        "core" | "server" => Device::Server,
        _ => Device::Desktop,
    }
}

fn run_loop(core: Arc<crate::Core>) {
    let me = me_of(&core);
    let folder = folder_of(&core);
    let _ = std::fs::create_dir_all(&folder);
    let active_path = crate::base_dir().join("recordings").join("active.json");
    let mut coord = Coordinator::new(&me);
    // Recover parts left by an earlier run: they are mended and kept, then a new part is started if still in window.
    if let Some(entries) = crate::link::read_kept::<Vec<ActiveEntry>>(&active_path) {
        let now = crate::link::now_ms();
        for e in entries {
            let mut parts = Vec::new();
            if let Ok(dir) = std::fs::read_dir(&e.folder) {
                for ent in dir.flatten() {
                    let path = ent.path();
                    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
                    if !name.starts_with(&e.name) {
                        continue;
                    }
                    let _ = capture::mend(&path);
                    let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    parts.push(Part { job: e.job.clone(), index: 0, device: me.clone(), epoch: e.lease.epoch, file: name.to_string(), bytes: len, started: e.started, ended: now, state: PartState::Part, why: Some("restart".into()) });
                }
            }
            feed(Input::Recovered { job: e.job, device: me.clone(), lease: Some(e.lease), parts });
        }
    }
    let mut machine = Machine { core, me, coord, captures: HashMap::new(), active_path };
    let mut last_recs: Option<Vec<(String, Value)>> = None;
    let mut last_use = i64::MIN / 2;
    loop {
        let now = crate::link::now_ms();
        let mut inputs = drain_events();
        machine.record_inputs(&mut inputs, &mut last_recs);
        if machine.coord.near_stream(now) && now.saturating_sub(last_use) >= 20_000 {
            last_use = now;
            machine.use_inputs(&mut inputs);
        }
        let active = machine.captures.keys().map(|(j, _)| j.clone()).collect::<Vec<_>>();
        if active.iter().any(|j| machine.coord.run(j).is_some_and(|r| r.capture_epoch.is_some())) {
            let free = crate::library::free_bytes(&machine.active_folder());
            inputs.push(Input::Disk { free });
        }
        let acts = machine.coord.step(now, &inputs);
        for act in acts {
            machine.carry(act);
        }
        if machine.captures.is_empty() && !machine.coord.has_work() {
            break;
        }
        let next = machine.coord.next_wake(now);
        let wait = next.map(|t| Duration::from_millis(t.saturating_sub(now).clamp(1, 60_000) as u64));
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
}

impl Machine {
    fn active_folder(&self) -> PathBuf { folder_of(&self.core) }

    fn record_inputs(&mut self, inputs: &mut Vec<Input>, last: &mut Option<Vec<(String, Value)>>) {
        if !refresh_records(&self.core.link, last) {
            return;
        }
        let last = last.as_ref().map(Vec::as_slice).unwrap_or_default();
        let mut fleet = Fleet::default();
        let mut rules = Vec::new();
        let mut airings = Vec::new();
        let mut done = Vec::new();
        let mut jobs = Vec::new();
        for (key, value) in last {
            if key.as_str() == "fleet" {
                if let Ok(f) = serde_json::from_value::<Fleet>(value.clone()) {
                    fleet = f;
                }
            } else if key.as_str() == "airings" {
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
                if let Ok(d) = serde_json::from_value::<Done>(value.clone()) {
                    done.push(d);
                }
                if let Ok(f) = serde_json::from_value::<Finished>(value.clone()) {
                    inputs.push(Input::Done(f));
                }
            } else if key.starts_with("lease|") {
                if let Ok(l) = serde_json::from_value::<Lease>(value.clone()) {
                    inputs.push(Input::Lease(l));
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
                    inputs.push(Input::Heartbeat {
                        lease: Lease { job: b.job, holder: b.holder, epoch: b.epoch, until: None },
                        at: b.at,
                        parts: b.parts,
                        bytes: b.bytes,
                    });
                }
            } else if key.starts_with("part|") {
                if let Ok(p) = serde_json::from_value::<Part>(value.clone()) {
                    inputs.push(Input::Part(p));
                }
            }
        }
        inputs.push(Input::Fleet(fleet.clone()));
        if !rules.is_empty() {
            inputs.push(Input::Rules { rules, airings, done });
        }
        if !jobs.is_empty() {
            inputs.push(Input::Jobs(jobs));
        }
        let folder = folder_of(&self.core);
        let free = crate::library::free_bytes(&folder).unwrap_or(0);
        let kind = kind_of(&self.core);
        let main = fleet.main.is_empty() || fleet.main == self.me;
        let folder_ok = kind != Device::Tv || self.core.library.is_some();
        inputs.push(Input::Devices(vec![Recorder { id: self.me.clone(), kind, able: true, main, free, folder: folder_ok }]));
    }

    fn use_inputs(&mut self, inputs: &mut Vec<Input>) {
        let info = self.core.provider.logins();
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
                    Some(Viewer {
                        who: Who {
                            device: r["device"].as_str()?.to_string(),
                            name: r["name"].as_str().unwrap_or("").to_string(),
                            profile: r["who"]["id"].as_str().unwrap_or("").to_string(),
                        },
                        source: String::new(),
                        stream: String::new(),
                    })
                })
                .collect();
            inputs.push(Input::Use { login: key.clone(), allowed, viewers });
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
                if device == self.me {
                    self.start_capture(job, epoch, replay);
                }
            }
            Act::Stop { job, epoch, why } => self.stop_capture(&job, epoch, why),
            Act::Ask { job, to, round, title, at } => {
                let round = match round {
                    Clash::Soon => "soon",
                    Clash::Now => "now",
                };
                for device in to {
                    self.core.lan.command(&device, json!({
                        "type": "rec.clash", "job": job, "title": title, "round": round, "at": at
                    }));
                }
            }
            Act::Release { job: _, device, key, by } => {
                let core = self.core.clone();
                std::thread::spawn(move || {
                    let body = json!({ "k": key, "device": device, "by": by });
                    if let Ok(text) = serde_json::to_vec(&body) {
                        let _ = crate::logins::stop(core.as_ref(), Some(text.as_slice()));
                    }
                });
            }
            Act::Follow { job, device } => {
                let msg = json!({ "type": "recording", "job": job, "follow": true });
                if device == self.me {
                    crate::lanpeer::receive(msg);
                } else {
                    self.core.lan.command(&device, msg);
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
                }
            }
            Act::Done(finished) => {
                if let Ok(value) = serde_json::to_value(&finished) {
                    self.core.link.keep("rec", &format!("done|{}", finished.job), Some(value));
                    self.send_near(json!({ "type": "rec.done", "job": finished.job, "parts": finished.parts, "state": finished.state }));
                }
            }
            Act::Control { job, action, holder, by } => {
                if let Some(device) = holder.filter(|d| d != &self.me) {
                    self.core.lan.command(&device, json!({ "type": "rec.control", "job": job, "action": action, "by": by }));
                }
            }
            Act::Unmark { job } => self.unmark(&job),
        }
    }

    fn send_near(&self, msg: Value) {
        for id in self.core.lan.near() {
            self.core.lan.command(&id, msg.clone());
        }
    }

    fn start_capture(&mut self, job: Job, epoch: u64, replay: bool) {
        let key = if replay {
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
        };
        let Some((url, agent)) = self.core.api.upstream(self.core.as_ref(), &key, false) else {
            feed(Input::Ended { job: job.id.clone(), device: self.me.clone(), epoch, ending: Ending::Refused, files: Vec::new(), bytes: 0, why: Some("stream".into()) });
            return;
        };
        let headers: Vec<(String, String)> = if agent.is_empty() { Vec::new() } else { vec![("User-Agent".to_string(), agent)] };
        let folder = folder_of(&self.core);
        let _ = std::fs::create_dir_all(&folder);
        let at_local = job_time(job.at);
        let name = capture::name(&job.title, job.episode.as_deref(), &job.channel, &at_local);
        let stop = Arc::new(AtomicBool::new(false));
        let until = stop.clone();
        let (j, e) = (job.id.clone(), epoch);
        let capture = capture::start(&url, &headers, &folder, &name, move || until.load(Ordering::Acquire), move |p| {
            feed(Input::Progress { job: j.clone(), epoch: e, bytes: p.bytes });
        });
        let lease = Lease { job: job.id.clone(), holder: self.me.clone(), epoch, until: Some(job.until) };
        self.write_active(Some(ActiveEntry { job: job.id.clone(), lease, folder: folder.to_string_lossy().to_string(), name, started: crate::link::now_ms() }));
        self.captures.insert((job.id.clone(), epoch), Running { capture: Some(capture), stop, folder, job, epoch });
    }

    fn stop_capture(&mut self, job: &str, epoch: u64, _why: StopWhy) {
        let Some(mut running) = self.captures.remove(&(job.to_string(), epoch)) else { return };
        running.stop.store(true, Ordering::SeqCst);
        let Some(capture) = running.capture.take() else { return };
        capture.stop();
        let me = self.me.clone();
        let job_id = running.job.id.clone();
        let folder = running.folder.clone();
        let epoch = running.epoch;
        std::thread::spawn(move || {
            let (end, paths, bytes) = capture.wait();
            let ending = match end {
                capture::End::Asked => Ending::Asked,
                capture::End::Done => Ending::Done,
                capture::End::Incomplete(_) => Ending::Incomplete,
                capture::End::Lost(_) => Ending::Lost,
                capture::End::Full => Ending::Full,
                capture::End::Refused(_) => Ending::Refused,
            };
            let files: Vec<(String, u64)> = paths
                .iter()
                .map(|p| {
                    let len = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                    let rel = p.strip_prefix(&folder).map(|r| r.to_string_lossy().to_string()).unwrap_or_else(|_| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
                    (rel, len)
                })
                .collect();
            feed(Input::Ended { job: job_id, device: me, epoch, ending, files, bytes, why: None });
        });
    }

    fn write_active(&mut self, entry: Option<ActiveEntry>) {
        let mut all = crate::link::read_kept::<Vec<ActiveEntry>>(&self.active_path).unwrap_or_default();
        if let Some(e) = entry {
            all.retain(|x| x.job != e.job);
            all.push(e);
        }
        if let Some(parent) = self.active_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if all.is_empty() {
            let _ = std::fs::remove_file(&self.active_path);
        } else if let Ok(text) = serde_json::to_string(&all) {
            let _ = crate::link::write_kept(&self.active_path, &text);
        }
    }

    fn unmark(&mut self, job: &str) {
        let mut all = crate::link::read_kept::<Vec<ActiveEntry>>(&self.active_path).unwrap_or_default();
        all.retain(|x| x.job != job);
        if all.is_empty() {
            let _ = std::fs::remove_file(&self.active_path);
        } else if let Ok(text) = serde_json::to_string(&all) {
            let _ = crate::link::write_kept(&self.active_path, &text);
        }
    }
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
        ]);
        c
    }

    fn used(login: &str, allowed: usize, viewers: Vec<Viewer>) -> Input {
        Input::Use { login: login.into(), allowed, viewers }
    }

    fn watcher(device: &str, source: &str, stream: &str) -> Viewer {
        Viewer { who: who(device, device), source: source.into(), stream: stream.into() }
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
        let end1 = main.step(T0 + 101_000, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e1, ending: Ending::Asked, files: vec![("show.ts".into(), 1880)], bytes: 1880, why: None }]);
        let part1 = end1.iter().find_map(|a| match a { Act::Part(p) => Some(p.clone()), _ => None }).expect("main part listed");
        // phone receives the first part and finishes later; both files are listed in order.
        phone.step(T0 + 102_000, &[Input::Part(part1.clone())]);
        let end2 = phone.step(j.until, &[Input::Ended { job: "j1".into(), device: "phone".into(), epoch: e2, ending: Ending::Done, files: vec![("show.phone.ts".into(), 3760)], bytes: 3760, why: None }]);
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
        let mut main = ready("main", vec![j.clone()], T0 - HOUR);
        let mut phone = ready("phone", vec![j.clone()], T0 - HOUR);
        // Partitioned devices both start at T0 with epoch 1 (phone has no knowledge of main's lease).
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
        let p1 = main.step(T0 + 1000, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e_main, ending: Ending::Done, files: vec![("a.ts".into(), 188)], bytes: 188, why: None }]);
        let part_main = p1.iter().find_map(|x| match x { Act::Part(p) => Some(p.clone()), Act::Done(f) => f.parts.first().cloned(), _ => None }).unwrap();
        let p2 = phone.step(T0 + 2000, &[Input::Ended { job: "j1".into(), device: "phone".into(), epoch: e_phone, ending: Ending::Asked, files: vec![("b.ts".into(), 376)], bytes: 376, why: None }]);
        let part_phone = p2.iter().find_map(|x| match x { Act::Part(p) => Some(p.clone()), _ => None }).unwrap();
        let merged = main.step(T0 + 3000, &[Input::Part(part_phone.clone())]);
        let _ = merged;
        let done = main.finished().get("j1").cloned().or_else(|| p1.iter().find_map(|x| match x { Act::Done(f) => Some(f.clone()), _ => None }));
        // main finished as whole before seeing phone's part; merging an external Done keeps both files in order.
        let f = done.unwrap();
        assert_eq!(f.parts.len(), 1);
        let second = Finished { job: "j1".into(), title: j.title.clone(), at: T0, end: j.end, device: "phone".into(), state: JobState::Part, parts: vec![part_phone], bytes: 376, ..Default::default() };
        main.step(T0 + 4000, &[Input::Done(second)]);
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
        let rel = acts.iter().any(|a| matches!(a, Act::Release { device, .. } if device == "tv"));
        assert!(rel, "no answer releases the watcher");
        let start = c.step(T0, &[]);
        assert!(has_start(&start, "j1").is_some(), "no answer records at the padded start");
        // With a spare stream there is no clash and no ask.
        let mut c2 = ready("main", vec![j.clone()], T0 - HOUR);
        let quiet = c2.step(soon, &[used("src", 2, v)]);
        assert!(quiet.iter().all(|a| !matches!(a, Act::Ask { .. })));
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
        assert!(ans.iter().any(|a| matches!(a, Act::Release { device, .. } if device == "tv")));
        let start = c.step(T0, &[]);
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
        c.step(T0 + 11_000, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e, ending: Ending::Asked, files: vec![("one.ts".into(), 188)], bytes: 188, why: None }]);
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
    fn a_watcher_on_the_recorded_channel_follows_the_file_and_takes_no_second_stream() {
        let j = job("j1", T0, "src", "one");
        let mut c = ready("main", vec![j], T0 - HOUR);
        let same = watcher("tv", "src", "one");
        let acts = c.step(T0, &[used("src", 1, vec![same])]);
        assert!(acts.iter().any(|a| matches!(a, Act::Follow { job, device } if job == "j1" && device == "tv")));
        assert!(has_start(&acts, "j1").is_some(), "the single stream records");
        assert!(acts.iter().all(|a| !matches!(a, Act::Ask { .. })));
        let watch = c.step(T0 + 5000, &[Input::Watch { device: "phone".into(), source: "src".into(), stream: "one".into() }]);
        assert!(watch.iter().any(|a| matches!(a, Act::Follow { job, device } if job == "j1" && device == "phone")));
        // A different channel on the same login is not followed.
        let other = c.step(T0 + 6000, &[Input::Watch { device: "tv".into(), source: "src".into(), stream: "two".into() }]);
        assert!(other.iter().all(|a| !matches!(a, Act::Follow { .. })));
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
        let ended = c.step(T0 + 4000, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e, ending: Ending::Full, files: vec![("one.ts".into(), 376)], bytes: 376, why: None }]);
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
        let end = c.step(j.until, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e, ending: Ending::Done, files: vec![("one.ts".into(), 188)], bytes: 188, why: None }]);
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
        let ended = main.step(T0 + HOUR + 30 * MIN + 1, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e, ending: Ending::Asked, files: vec![("late.ts".into(), 188)], bytes: 188, why: None }]);
        assert!(ended.iter().any(|a| matches!(a, Act::Part(p) if p.file == "late.ts")));
    }

    #[test]
    fn restart_in_the_middle_keeps_the_first_part_and_starts_a_new_one() {
        let j = job("j1", T0, "src", "one");
        let mut first = ready("main", vec![j.clone()], T0 - HOUR);
        let start = first.step(T0, &[]);
        let e1 = has_start(&start, "j1").unwrap();
        let lease = first.leases.get("j1").cloned().unwrap();
        let old_part = Part { job: "j1".into(), index: 1, device: "main".into(), epoch: e1, file: "before.ts".into(), bytes: 1000, started: T0, ended: T0 + 5 * MIN, state: PartState::Part, why: Some("restart".into()) };
        // A new coordinator after a restart at T0 + 10 min recovers the active marker and its part.
        let mut again = ready("main", vec![j.clone()], T0 - HOUR);
        let rec = again.step(T0 + 10 * MIN, &[Input::Recovered { job: "j1".into(), device: "main".into(), lease: Some(lease), parts: vec![old_part.clone()] }]);
        let e2 = has_start(&rec, "j1").expect("new capture after restart");
        assert!(e2 > e1, "restart claims a higher epoch");
        let end = again.step(T0 + 20 * MIN, &[Input::Ended { job: "j1".into(), device: "main".into(), epoch: e2, ending: Ending::Asked, files: vec![("after.ts".into(), 2000)], bytes: 2000, why: None }]);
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
}
