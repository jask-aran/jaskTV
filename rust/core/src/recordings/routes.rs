//! The recording routes: what is scheduled, what is running, what is done, the provider logins in use and the
//! files themselves. Every answer is JSON without a provider address, login or local path; the file route is
//! the only one that sends bytes, from a grown recording that waits for more while it is still being written.

use crate::Core;
use crate::recordings::plan;
use crate::recordings::run::{Answer as Choice, Control, Finished, Fleet, Input, Lease, Part};
use crate::recordings::{Airing, Done, Job, Kind, Rule, Who};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Reply = (u16, Value);
type Query = std::collections::HashMap<String, String>;

const EARLY: i64 = 120_000;
const LATE: i64 = 300_000;
const SPORT_LATE: i64 = 1_800_000;
const SOON: i64 = 5 * 60_000;
const NOW: i64 = 60_000;
const FRESH: u64 = 30;

// ---- records, names and safe JSON ----------------------------------------------------------------------------------

fn rec_map(core: &Core) -> BTreeMap<String, Value> {
    core.link.synced(|s| {
        s.shared
            .iter()
            .filter(|((c, _), _)| c == "rec")
            .map(|((_, k), v)| (k.clone(), v.clone()))
            .collect()
    })
}

fn parsed<T: DeserializeOwned>(rec: &BTreeMap<String, Value>, prefix: &str) -> Vec<T> {
    rec.iter()
        .filter_map(|(k, v)| k.strip_prefix(prefix).and_then(|_| serde_json::from_value::<T>(v.clone()).ok()))
        .collect()
}

fn fleet_of(rec: &BTreeMap<String, Value>) -> Fleet {
    rec.get("fleet").and_then(|v| serde_json::from_value::<Fleet>(v.clone()).ok()).unwrap_or_default()
}

fn rules_of(rec: &BTreeMap<String, Value>) -> BTreeMap<String, Rule> {
    parsed::<Rule>(rec, "rule|").into_iter().map(|r| (r.id.clone(), r)).collect()
}

fn leases_of(rec: &BTreeMap<String, Value>) -> BTreeMap<String, Lease> {
    let mut out = BTreeMap::new();
    for lease in parsed::<Lease>(rec, "lease|") {
        if !lease.job.is_empty() {
            out.insert(lease.job.clone(), lease);
        }
    }
    out
}

fn done_set(rec: &BTreeMap<String, Value>) -> BTreeSet<String> {
    rec.keys().filter_map(|k| k.strip_prefix("done|").map(str::to_string)).collect()
}

/// Both records are `#[serde(default)]`, so an older `Done` would parse as a `Finished` with no parts. Its parts list
/// is what tells them apart; an older one names its single file directly.
fn finished_of(v: &Value) -> Option<Finished> {
    v.get("parts").is_some_and(Value::is_array).then(|| serde_json::from_value(v.clone()).ok()).flatten()
}

fn old_done_of(v: &Value) -> Option<Done> {
    (!v.get("parts").is_some_and(Value::is_array)).then(|| serde_json::from_value(v.clone()).ok()).flatten()
}

fn done_models(rec: &BTreeMap<String, Value>) -> Vec<Done> {
    let mut out = Vec::new();
    for v in rec.iter().filter(|(k, _)| k.starts_with("done|")).map(|(_, v)| v) {
        if let Some(f) = finished_of(v) {
            out.push(Done { job: f.job, title: f.title, episode: f.episode, at: f.at, end: f.end, device: f.device, file: String::new(), bytes: f.bytes, state: f.state, why: f.why, by: f.by });
        } else if let Some(d) = old_done_of(v) {
            out.push(d);
        }
    }
    out
}

fn planned_jobs(rec: &BTreeMap<String, Value>, now: i64) -> (BTreeMap<String, Job>, BTreeMap<String, Rule>) {
    let rules = rules_of(rec);
    let mut jobs: BTreeMap<String, Job> = parsed::<Job>(rec, "job|").into_iter().map(|j| (j.id.clone(), j)).collect();
    if !rules.is_empty() {
        let list: Vec<Rule> = rules.values().cloned().collect();
        let airings: Vec<Airing> = rec.get("airings").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        let done = done_models(rec);
        for j in plan::jobs(&list, &airings, &done, now) {
            jobs.entry(j.id.clone()).or_insert(j);
        }
    }
    (jobs, rules)
}

fn me_of(core: &Core) -> String {
    core.link.identity().map(|(id, _)| id).unwrap_or_else(|| "here".into())
}

fn actor(core: &Core) -> Who {
    Who { device: me_of(core), name: core.link.name(), profile: core.link.profile() }
}

fn who_json(w: &Who) -> Value {
    serde_json::to_value(w).unwrap_or(Value::Null)
}

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Once => "programme",
        Kind::Series => "series",
        Kind::Team => "team",
    }
}

fn why_word(why: Option<&str>) -> Value {
    let s = why.unwrap_or("").to_ascii_lowercase();
    if s.is_empty() {
        return Value::Null;
    }
    for w in ["disk", "stream", "network", "stopped", "missed", "kept watching", "restarted", "taken over", "overruled", "removed", "asked", "incomplete", "lost", "refused"] {
        if s.contains(w) {
            return json!(w);
        }
    }
    Value::Null
}

fn rule_json(rule: &Rule) -> Value {
    json!({
        "id": rule.id,
        "kind": kind_name(rule.kind),
        "key": rule.key,
        "title": rule.title,
        "source": rule.source,
        "channel": rule.channel,
        "at": rule.at,
        "end": rule.end,
        "by": who_json(&rule.by),
        "to": rule.to,
        "off": rule.off,
    })
}

fn job_json(job: &Job, fleet: &Fleet, rules: &BTreeMap<String, Rule>, leases: &BTreeMap<String, Lease>, done: &BTreeSet<String>, now: i64) -> Value {
    let rule = rules.get(&job.rule);
    let by = rule.map(|r| r.by.clone()).unwrap_or_default();
    let kind = rule.map(|r| r.kind).unwrap_or(Kind::Once);
    let state = if done.contains(&job.id) {
        "done"
    } else if leases.get(&job.id).is_some_and(|l| !l.holder.is_empty()) {
        "recording"
    } else if now >= job.until {
        "missed"
    } else if now >= job.from {
        "waiting"
    } else {
        "planned"
    };
    json!({
        "id": job.id,
        "rule": job.rule,
        "title": job.title,
        "episode": job.episode,
        "kind": kind_name(kind),
        "source": job.source,
        "channel": job.channel,
        "at": job.at,
        "end": job.end,
        "from": job.from,
        "until": job.until,
        "by": who_json(&by),
        "state": state,
        "main": fleet.main.is_empty() || job.to.as_deref().is_none_or(|t| t == fleet.main),
        "to": job.to,
        "sport": job.sport,
        "archive": job.archive,
    })
}

fn part_json(p: &Part) -> Value {
    json!({
        "index": p.index,
        "device": p.device,
        "bytes": p.bytes,
        "state": serde_json::to_value(p.state).unwrap_or(Value::Null),
        "started": p.started,
        "ended": p.ended,
        "why": why_word(p.why.as_deref()),
    })
}

fn done_row(v: &Value) -> Value {
    if let Some(f) = finished_of(v) {
        return json!({
            "id": f.job,
            "job": f.job,
            "title": f.title,
            "episode": f.episode,
            "at": f.at,
            "end": f.end,
            "device": f.device,
            "state": serde_json::to_value(f.state).unwrap_or(Value::Null),
            "why": why_word(f.why.as_deref()),
            "bytes": f.bytes,
            "by": who_json(&f.by),
            "parts": f.parts.iter().map(part_json).collect::<Vec<_>>(),
        });
    }
    if let Some(d) = old_done_of(v) {
        let state = serde_json::to_value(d.state).unwrap_or(Value::Null);
        return json!({
            "id": d.job,
            "job": d.job,
            "title": d.title,
            "episode": d.episode,
            "at": d.at,
            "end": d.end,
            "device": d.device,
            "state": state.clone(),
            "why": why_word(d.why.as_deref()),
            "bytes": d.bytes,
            "by": who_json(&d.by),
            "parts": [{
                "index": 1,
                "device": d.device,
                "bytes": d.bytes,
                "state": state,
                "started": d.at,
                "ended": d.end,
                "why": why_word(d.why.as_deref()),
            }],
        });
    }
    Value::Null
}

// ---- snapshot, logins and plan -------------------------------------------------------------------------------------

fn uses_provider(job: &Job) -> bool {
    !job.source.is_empty()
        && !job.stream.is_empty()
        && !job.source.starts_with("own:")
        && !job.source.starts_with("tor|")
        && !job.source.starts_with("add|")
        && !job.source.starts_with("jf-")
        && !job.source.starts_with("jellyfin")
        && !job.stream.starts_with("tor|")
        && !job.stream.starts_with("add|")
        && !job.stream.starts_with("own:")
}

fn folder_of(core: &Core) -> PathBuf {
    core.library.as_ref().map(|l| l.folder()).unwrap_or_else(|| crate::base_dir().join("recordings"))
}

/// Recording is switched off in this version: no recorder starts, nothing is recovered or removed, and its routes answer
/// 404. The app hides it by the same switch (`recordings::enabled`). The tests run with it on.
pub(crate) const ON: bool = cfg!(test);

/// Where this core keeps the marker of its running recordings: in its data folder, beside its state.
pub(crate) fn active_path(core: &Core) -> PathBuf {
    core.link.data_dir().join("active.json")
}

/// The marker's old place inside the data folder; read once so a recording running through an update is still found.
fn old_active_path(core: &Core) -> PathBuf {
    core.link.data_dir().join("recordings").join("active.json")
}

#[derive(Clone, Deserialize)]
struct ActiveEntry {
    #[serde(default)]
    job: String,
    #[serde(default)]
    folder: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    started: i64,
    /// Exact file names this capture created; absent in markers written by older builds.
    #[serde(default)]
    files: Option<Vec<String>>,
}

static ROOTS_LOCK: Mutex<()> = Mutex::new(());

fn roots_path(core: &Core) -> PathBuf {
    core.link.data_dir().join("recordings-roots.json")
}

/// A stable opaque id for a storage folder, so a part knows its owning root after the library folder changes.
pub(crate) fn root_id(folder: &Path) -> String {
    use sha2::{Digest, Sha256};
    let path = folder.canonicalize().unwrap_or_else(|_| folder.to_path_buf());
    let digest = Sha256::digest(path.to_string_lossy().as_bytes());
    format!("root{}", digest.iter().take(8).map(|b| format!("{b:02x}")).collect::<String>())
}

/// Remember where a root id lives in this core's own data folder, never in a shared record.
pub(crate) fn remember_root(core: &Core, folder: &Path) -> String {
    let id = root_id(folder);
    let path = folder.canonicalize().unwrap_or_else(|_| folder.to_path_buf());
    let text = path.to_string_lossy().to_string();
    let _guard = ROOTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut map = crate::link::read_kept::<BTreeMap<String, String>>(&roots_path(core)).unwrap_or_default();
    if map.get(&id) != Some(&text) {
        map.insert(id.clone(), text);
        if let Some(parent) = roots_path(core).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string(&map) {
            let _ = crate::link::write_kept(&roots_path(core), &json);
        }
    }
    id
}

fn root_folder(core: &Core, id: &str) -> Option<PathBuf> {
    if id.is_empty() {
        return None;
    }
    let map = crate::link::read_kept::<BTreeMap<String, String>>(&roots_path(core))?;
    map.get(id).map(PathBuf::from)
}

static OWNED_LOCK: Mutex<()> = Mutex::new(());

/// Where this core remembers the identity of files it made itself, keyed by root id and relative name.
pub(crate) fn owned_path(core: &Core) -> PathBuf {
    core.link.data_dir().join("recordings-owned.json")
}

/// A file's own identity, without following a link: inode pair where the system has one, creation time elsewhere.
pub(crate) fn file_id_of(meta: &std::fs::Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        format!("u:{}:{}", meta.dev(), meta.ino())
    }
    #[cfg(not(unix))]
    {
        meta.created()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| format!("t:{}:{}", d.as_secs(), d.subsec_nanos()))
            .unwrap_or_default()
    }
}

/// The identity of a regular file at `path`, or None for a missing file, directory or symbolic link.
pub(crate) fn file_id_at(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    Some(file_id_of(&meta))
}

fn owned_key(root: &str, rel: &str) -> String {
    format!("{root}|{rel}")
}

pub(crate) fn remember_owned_at(map: &Path, root: &str, rel: &str, id: &str) {
    if root.is_empty() || rel.is_empty() || id.is_empty() {
        return;
    }
    let _guard = OWNED_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = crate::link::read_kept::<BTreeMap<String, String>>(map).unwrap_or_default();
    if all.get(&owned_key(root, rel)) == Some(&id.to_string()) {
        return;
    }
    all.insert(owned_key(root, rel), id.to_string());
    if let Some(parent) = map.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string(&all) {
        let _ = crate::link::write_kept(map, &json);
    }
}

pub(crate) fn remember_owned(core: &Core, root: &str, rel: &str, id: &str) {
    remember_owned_at(&owned_path(core), root, rel, id);
}

fn owned_id_at(map: &Path, root: &str, rel: &str) -> Option<String> {
    if root.is_empty() || rel.is_empty() {
        return None;
    }
    let map = crate::link::read_kept::<BTreeMap<String, String>>(map)?;
    map.get(&owned_key(root, rel)).cloned().filter(|s| !s.is_empty())
}

pub(crate) fn owned_id(core: &Core, root: &str, rel: &str) -> Option<String> {
    owned_id_at(&owned_path(core), root, rel)
}

fn forget_owned_at(map: &Path, root: &str, rel: &str) {
    let _guard = OWNED_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut all) = crate::link::read_kept::<BTreeMap<String, String>>(map) else { return };
    if all.remove(&owned_key(root, rel)).is_some() {
        if let Ok(json) = serde_json::to_string(&all) {
            let _ = crate::link::write_kept(map, &json);
        }
    }
}

/// A path under `root` whose directory entry is still the regular file this core recorded, with no link followed.
pub(crate) fn owned_file_path(root: &Path, rel: &str, id: &str) -> Option<PathBuf> {
    if rel.is_empty() || id.is_empty() {
        return None;
    }
    let p = Path::new(rel);
    if p.is_absolute() || p.components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    let root = root.canonicalize().ok()?;
    let full = root.join(p);
    if !full.parent()?.canonicalize().ok()?.starts_with(&root) {
        return None;
    }
    let meta = std::fs::symlink_metadata(&full).ok()?;
    if !meta.file_type().is_file() || file_id_of(&meta) != id {
        return None;
    }
    Some(full)
}

/// A validated path under a root, whether or not the file still exists.
pub(crate) fn safe_path(root: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() {
        return None;
    }
    let p = Path::new(rel);
    if p.is_absolute() || p.components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    let root = root.canonicalize().ok()?;
    let full = root.join(p);
    match full.canonicalize() {
        Ok(can) => can.starts_with(&root).then_some(can),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(full),
        Err(_) => None,
    }
}

#[cfg(test)]
thread_local! { static ACTIVE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// Takes over a pre-update marker from its old place once, moving it beside state.
fn take_old_active<T: DeserializeOwned>(core: &Core) -> Option<T> {
    let new = active_path(core);
    let old = old_active_path(core);
    let bytes = std::fs::read(&old).ok()?;
    let entries: T = serde_json::from_slice(&bytes).ok()?;
    if let Some(parent) = new.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Move, not copy: the old place is read once. If a new marker was written meanwhile, it stays the truth.
    if std::fs::hard_link(&old, &new).is_ok() || new.exists() {
        let _ = std::fs::remove_file(&old);
    } else {
        let text = String::from_utf8_lossy(&bytes);
        if crate::link::write_kept(&new, text.as_ref()).is_ok() {
            let _ = std::fs::remove_file(&old);
        }
    }
    Some(entries)
}

/// The running recordings of this core, taking over a pre-update marker from its old place once. For the recorder's
/// own recovery, so a damaged marker is kept as .bad and the recorder can start again from nothing.
pub(crate) fn read_active<T: DeserializeOwned>(core: &Core) -> Option<T> {
    #[cfg(test)]
    ACTIVE_READS.with(|c| c.set(c.get() + 1));
    let new = active_path(core);
    if let Some(entries) = crate::link::read_kept::<T>(&new) {
        return Some(entries);
    }
    take_old_active(core)
}

/// The marker as a reader sees it: a plain read, so a damaged or busy marker is left for the recorder to recover.
fn read_active_plain<T: DeserializeOwned>(core: &Core) -> Option<T> {
    #[cfg(test)]
    ACTIVE_READS.with(|c| c.set(c.get() + 1));
    let new = active_path(core);
    match std::fs::read(&new) {
        Ok(bytes) => return serde_json::from_slice(&bytes).ok(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    take_old_active(core)
}

fn active_entries(core: &Core) -> Vec<ActiveEntry> {
    read_active_plain::<Vec<ActiveEntry>>(core).unwrap_or_default()
}

fn active_file(e: &ActiveEntry) -> Option<PathBuf> {
    if e.folder.is_empty() || e.name.is_empty() {
        return None;
    }
    let root = Path::new(&e.folder);
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let mut consider = |path: PathBuf| {
        let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
        if ext != "ts" && ext != "mp4" {
            return;
        }
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(t, _)| modified >= *t) {
            best = Some((modified, path));
        }
    };
    match &e.files {
        Some(files) => {
            for file in files {
                if let Some(path) = safe_path(root, file).filter(|p| p.is_file()) {
                    consider(path);
                }
            }
        }
        None => {
            // Markers written before exact file names were kept can still be served, but never repaired or adopted.
            if let Ok(dir) = std::fs::read_dir(root) {
                for ent in dir.flatten() {
                    let path = ent.path();
                    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
                    if name.starts_with(&e.name) {
                        consider(path);
                    }
                }
            }
        }
    }
    drop(consider);
    best.map(|(_, p)| p)
}

fn active_job_in(entries: &[ActiveEntry], job: &str) -> Option<(ActiveEntry, PathBuf)> {
    entries.iter().find_map(|e| {
        if e.job == job {
            active_file(e).map(|p| (e.clone(), p))
        } else {
            None
        }
    })
}

fn active_for_job(core: &Core, job: &str) -> Option<(ActiveEntry, PathBuf)> {
    active_job_in(&active_entries(core), job)
}

fn active_job_path(entries: &[ActiveEntry], job: &str) -> Option<PathBuf> {
    entries.iter().find_map(|e| if e.job == job { active_file(e) } else { None })
}

/// The provider side of a snapshot's clashes: the logins and this core's table are read at most once however many
/// jobs are running now.
struct Clashes<'a> {
    core: &'a Core,
    logins: Option<Vec<(String, String, Vec<String>)>>,
    table: Option<Value>,
}

impl<'a> Clashes<'a> {
    fn new(core: &'a Core) -> Self { Clashes { core, logins: None, table: None } }

    fn json(&mut self, job: &Job, now: i64) -> Value {
        if !uses_provider(job) {
            return Value::Null;
        }
        let core = self.core;
        let allowed = {
            let logins = self.logins.get_or_insert_with(|| core.provider.logins());
            let Some((key, ..)) = logins.iter().find(|(_, _, ps)| ps.iter().any(|p| p == &job.source)) else {
                return Value::Null;
            };
            core.provider.streams_allowed(key).max(1)
        };
        if self.table.is_none() {
            let logins = self.logins.as_deref().unwrap_or(&[]);
            self.table = Some(crate::logins::snapshot_local_with(core, logins));
        }
        let view = self.table.as_ref().unwrap();
        let Some(rows) = view["logins"].as_array() else { return Value::Null };
        let Some(row) = rows.iter().find(|r| r["playlists"].as_array().is_some_and(|ps| ps.iter().any(|p| p.as_str() == Some(job.source.as_str())))) else {
            return Value::Null;
        };
        let row_allowed = row["allowed"].as_u64().map(|n| n as usize).unwrap_or(0).max(allowed);
        let watchers: Vec<Who> = row["ours"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| r["blocks"].as_bool() == Some(true) || matches!(r["kind"].as_str(), Some("play" | "preview")))
            .map(|r| Who {
                device: r["device"].as_str().unwrap_or("").to_string(),
                name: r["name"].as_str().unwrap_or("").to_string(),
                profile: r["who"]["id"].as_str().unwrap_or("").to_string(),
            })
            .collect();
        if watchers.len() < row_allowed {
            return Value::Null;
        }
        let soon = job.from.saturating_sub(SOON);
        let at = if now < soon { soon } else if now < job.from.saturating_sub(NOW) { job.from.saturating_sub(NOW) } else { job.from };
        json!({ "at": at, "watchers": watchers.iter().map(who_json).collect::<Vec<_>>() })
    }
}

fn run_json(core: &Core, job: &Job, fleet: &Fleet, rules: &BTreeMap<String, Rule>, leases: &BTreeMap<String, Lease>, active: &[ActiveEntry], rec: &BTreeMap<String, Value>, now: i64, clashes: &mut Clashes<'_>) -> Value {
    let lease = leases.get(&job.id);
    let local = active.iter().any(|e| e.job == job.id);
    let device = lease.map(|l| l.holder.clone()).filter(|s| !s.is_empty()).or_else(|| job.to.clone()).unwrap_or_else(|| me_of(core));
    let state = if local || lease.is_some() { "recording" } else { "waiting" };
    let mut parts: Vec<Part> = Vec::new();
    for v in rec.iter().filter(|(k, _)| k.starts_with("part|")).map(|(_, v)| v) {
        if let Ok(p) = serde_json::from_value::<Part>(v.clone()) {
            if p.job == job.id {
                parts.push(p);
            }
        }
    }
    if let Some(hb) = rec.get(&format!("hb|{}", job.id)) {
        if let Some(arr) = hb["parts"].as_array() {
            for v in arr {
                if let Ok(p) = serde_json::from_value::<Part>(v.clone()) {
                    if p.job == job.id {
                        parts.push(p);
                    }
                }
            }
        }
    }
    parts.sort_by(|a, b| (a.started, a.epoch, a.index).cmp(&(b.started, b.epoch, b.index)));
    parts.dedup_by(|a, b| !a.file.is_empty() && a.file == b.file);
    let bytes: u64 = parts.iter().map(|p| p.bytes).sum();
    let span = job.until.saturating_sub(job.from);
    let percent = if span > 0 && now >= job.from {
        (now.saturating_sub(job.from).saturating_mul(100) / span).clamp(0, 99)
    } else {
        0
    };
    let _ = fleet;
    let _ = rules;
    json!({
        "job": job.id,
        "state": state,
        "device": device,
        "parts": parts.iter().map(part_json).collect::<Vec<_>>(),
        "bytes": bytes,
        "percent": percent,
        "clash": clashes.json(job, now),
        "why": Value::Null,
    })
}

fn snapshot(core: &Core, now: i64) -> Value {
    let rec = rec_map(core);
    let fleet = fleet_of(&rec);
    let (jobs, rules) = planned_jobs(&rec, now);
    let leases = leases_of(&rec);
    let done = done_set(&rec);
    let active = active_entries(core);
    let mut upcoming: Vec<Value> = jobs
        .values()
        .filter(|j| !done.contains(&j.id))
        .map(|j| job_json(j, &fleet, &rules, &leases, &done, now))
        .collect();
    upcoming.sort_by(|a, b| (a["at"].as_i64(), a["id"].as_str()).cmp(&(b["at"].as_i64(), b["id"].as_str())));
    let mut clashes = Clashes::new(core);
    // A pending clash question is itself enough to list the job under Now, before any file or lease exists.
    let now_rows: Vec<Value> = jobs
        .values()
        .filter(|j| !done.contains(&j.id))
        .filter_map(|j| {
            let row = run_json(core, j, &fleet, &rules, &leases, &active, &rec, now, &mut clashes);
            let active_now = active.iter().any(|e| e.job == j.id)
                || leases.get(&j.id).is_some_and(|l| !l.holder.is_empty())
                || (now >= j.from && now < j.until)
                || row["clash"].is_object();
            active_now.then_some(row)
        })
        .collect();
    let done_rows: Vec<Value> = rec
        .iter()
        .filter(|(k, _)| k.starts_with("done|"))
        .map(|(_, v)| done_row(v))
        .filter(|v| !v.is_null())
        .collect();
    let me = me_of(core);
    let kind = crate::recordings::Device::of_kind(core.link.device_kind()).kind_name();
    let mine = crate::recordings::run::recorder_fields(core);
    let mut devices = vec![json!({
        "id": me,
        "name": core.link.name(),
        "kind": kind,
        "canRecord": mine["canRecord"],
        "place": mine["place"],
        "free": mine["free"],
        "main": fleet.main.is_empty() || fleet.main == me,
    })];
    let mut seen = BTreeSet::from([me.clone()]);
    for d in core.lan.recording_devices_cached().as_array().into_iter().flatten() {
        let id = d["id"].as_str().unwrap_or("");
        if id.is_empty() || !seen.insert(id.to_string()) { continue; }
        let kind = crate::recordings::Device::of_kind(d["kind"].as_str().unwrap_or("")).kind_name();
        let p = &d["presence"];
        let able = p["canRecord"].as_bool().or_else(|| p["able"].as_bool().map(|a| a && p["folder"].as_bool().unwrap_or(true)));
        let place = p["place"].as_str().filter(|s| !s.is_empty()).or_else(|| p["folder"].as_bool().map(|f| if f { "Recordings folder" } else { "No folder chosen" }))
            .unwrap_or(if kind == "tv" { "No folder chosen" } else { "Recordings folder" });
        devices.push(json!({
            "id": id,
            "name": d["name"].as_str().unwrap_or(""),
            "kind": kind,
            "canRecord": able.unwrap_or(kind != "tv"),
            "place": place,
            "free": p["free"].as_u64().unwrap_or(0),
            "main": fleet.main.as_str() == id,
        }));
    }
    json!({
        "fleet": serde_json::to_value(&fleet).unwrap_or(Value::Null),
        "upcoming": upcoming,
        "now": now_rows,
        "done": done_rows,
        "devices": devices,
        "server": core.link.serves(),
    })
}

fn logins_view(core: &Core, now: i64) -> Value {
    let rec = rec_map(core);
    let (jobs, _) = planned_jobs(&rec, now);
    let leases = leases_of(&rec);
    let done = done_set(&rec);
    let logins = core.provider.logins();
    let table = crate::logins::snapshot_local_with(core, &logins);
    let rows = table["logins"].as_array();
    let mut out = Vec::new();
    let me = me_of(core);
    for (key, name, uids) in logins {
        let row = rows.and_then(|rows| rows.iter().find(|r| {
            r["playlists"].as_array().is_some_and(|ps| ps.iter().any(|p| p.as_str().is_some_and(|p| uids.iter().any(|u| u == p))))
        }));
        let due: Vec<Value> = {
            let mut list: Vec<&Job> = jobs
                .values()
                .filter(|j| !done.contains(&j.id) && j.until >= now && uids.iter().any(|u| u == &j.source))
                .collect();
            list.sort_by(|a, b| (a.from, &a.id).cmp(&(b.from, &b.id)));
            list.into_iter()
                .map(|j| {
                    let device = leases.get(&j.id).map(|l| l.holder.clone()).filter(|s| !s.is_empty()).or_else(|| j.to.clone()).unwrap_or_else(|| me.clone());
                    json!({ "job": j.id, "at": j.from, "title": j.title, "device": device })
                })
                .collect()
        };
        let uses: Vec<Value> = row
            .and_then(|r| r["ours"].as_array())
            .into_iter()
            .flatten()
            .map(|r| {
                let device = r["device"].as_str().unwrap_or("").to_string();
                let job = due.iter().find(|d| d["device"].as_str() == Some(device.as_str())).map(|d| d["job"].clone()).unwrap_or(Value::Null);
                json!({
                    "device": device,
                    "name": r["name"],
                    "profile": r["who"]["id"].as_str().unwrap_or(""),
                    "kind": r["kind"].as_str().unwrap_or("play"),
                    "title": r["title"],
                    "live": r["live"].as_bool().unwrap_or(false),
                    "job": job,
                })
            })
            .collect();
        let counted = row.and_then(|r| r.get("streams")).cloned().unwrap_or(Value::Null);
        let fresh = row.and_then(|r| r["asked"].as_u64()).is_some_and(|s| s <= FRESH);
        out.push(json!({
            "playlist": uids.first().cloned().unwrap_or_default(),
            "name": name,
            "allowed": core.provider.streams_allowed(&key),
            "counted": counted,
            "fresh": fresh,
            "uses": uses,
            "due": due,
        }));
    }
    json!({ "logins": out })
}

fn plan_view(core: &Core, query: &Query, now: i64) -> Value {
    let _own = query.get("own");
    let rec = rec_map(core);
    let fleet = fleet_of(&rec);
    let (jobs, _) = planned_jobs(&rec, now);
    let leases = leases_of(&rec);
    let done = done_set(&rec);
    let me = me_of(core);
    let mut rows: Vec<(i64, String, Value)> = Vec::new();
    for j in jobs.values().filter(|j| !done.contains(&j.id) && j.until >= now) {
        let lease = leases.get(&j.id);
        let device = lease.map(|l| l.holder.clone()).filter(|s| !s.is_empty()).or_else(|| if fleet.main.is_empty() { None } else { Some(fleet.main.clone()) }).or_else(|| j.to.clone()).unwrap_or_else(|| me.clone());
        let epoch = lease.map(|l| l.epoch).unwrap_or(0);
        let check = j.from.saturating_sub(SOON);
        if check > now {
            rows.push((check, j.id.clone(), json!({ "id": j.id, "at": check, "end": j.until, "action": "check", "device": device, "epoch": epoch })));
        }
        if j.from > now {
            rows.push((j.from, j.id.clone(), json!({ "id": j.id, "at": j.from, "end": j.until, "action": "start", "device": device, "epoch": epoch })));
        }
    }
    rows.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    json!({
        "profile": core.link.profile(),
        "now": now,
        "jobs": rows.into_iter().map(|(_, _, v)| v).collect::<Vec<_>>(),
    })
}

// ---- changing things -----------------------------------------------------------------------------------------------

fn rule_id(kind: Kind, key: &str, source: &str, stream: &str, at: i64, end: i64) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(kind_name(kind).as_bytes());
    h.update(b"|");
    h.update(key.as_bytes());
    h.update(b"|");
    h.update(source.as_bytes());
    h.update(b"|");
    h.update(stream.as_bytes());
    h.update(format!("|{at}|{end}").as_bytes());
    let d = h.finalize();
    format!("r{}", d.iter().take(8).map(|b| format!("{b:02x}")).collect::<String>())
}

fn rule_post(core: &Core, body: &[u8], now: i64) -> Reply {
    let v: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return (400, json!({ "error": "expected JSON" })),
    };
    if v.get("by").is_some() || v.get("actor").is_some() {
        return (400, json!({ "error": "the actor comes from the connection" }));
    }
    let kind = match v["kind"].as_str() {
        Some("programme" | "once") => Kind::Once,
        Some("series") => Kind::Series,
        Some("team" | "game") => Kind::Team,
        _ => return (400, json!({ "error": "expected kind programme, series, team or game" })),
    };
    if let Some(pad) = v.get("pad").filter(|p| !p.is_null()) {
        let num = |k: &str, d: i64| pad[k].as_i64().unwrap_or(d);
        if num("early_ms", EARLY) != EARLY || num("late_ms", LATE) != LATE || num("sport_late_ms", SPORT_LATE) != SPORT_LATE {
            return (400, json!({ "error": "that padding isn't supported" }));
        }
    }
    let title = v["title"].as_str().unwrap_or("").trim().to_string();
    if title.is_empty() {
        return (400, json!({ "error": "title is needed" }));
    }
    let mut key = v["key"].as_str().unwrap_or("").trim().to_string();
    if key.is_empty() && kind != Kind::Once {
        key = title.clone();
    }
    if key.is_empty() && kind == Kind::Team {
        return (400, json!({ "error": "key is needed" }));
    }
    let source = v["source"].as_str().unwrap_or("").to_string();
    let stream = v["stream"].as_str().unwrap_or("").to_string();
    let channel = v["channel"].as_str().unwrap_or("").to_string();
    let at = v["at"].as_i64().unwrap_or(0);
    let end = v["end"].as_i64().unwrap_or(0);
    if at < 0 || end < 0 {
        return (400, json!({ "error": "bad time" }));
    }
    if kind == Kind::Once && (at == 0 || end < at) {
        return (400, json!({ "error": "a programme needs at and end" }));
    }
    let by = actor(core);
    let id = rule_id(kind, &key, &source, &stream, at, end);
    let rule = Rule { id: id.clone(), kind, key, title, source, stream, channel, at, end, by, to: None, off: false };
    let rec = rec_map(core);
    let mut rules = rules_of(&rec);
    rules.insert(rule.id.clone(), rule.clone());
    let list: Vec<Rule> = rules.values().cloned().collect();
    let airings: Vec<Airing> = rec.get("airings").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
    let done = done_models(&rec);
    let mine: Vec<Job> = plan::jobs(&list, &airings, &done, now).into_iter().filter(|j| j.rule == rule.id).collect();
    if let Ok(value) = serde_json::to_value(&rule) {
        core.link.keep("rec", &format!("rule|{}", rule.id), Some(value));
    }
    for job in &mine {
        if let Ok(value) = serde_json::to_value(job) {
            core.link.keep("rec", &format!("job|{}", job.id), Some(value));
        }
    }
    if let Some(arc) = core.api.core() {
        crate::recordings::run::start(&arc);
        crate::recordings::run::feed(Input::Wake);
    }
    let fleet = fleet_of(&rec);
    let leases = leases_of(&rec);
    let done = done_set(&rec);
    let jobs_json: Vec<Value> = mine.iter().map(|j| job_json(j, &fleet, &rules, &leases, &done, now)).collect();
    (200, json!({ "rule": rule_json(&rule), "jobs": jobs_json }))
}

fn holder_wins(fleet: &Fleet, a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let pos = |id: &str| -> usize {
        if !fleet.main.is_empty() && id == fleet.main {
            0
        } else {
            fleet.order.iter().position(|x| x == id).map(|i| i + 1).unwrap_or(usize::MAX)
        }
    };
    match pos(a).cmp(&pos(b)) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Greater => false,
        std::cmp::Ordering::Equal => a < b,
    }
}

fn lease_post(core: &Core, body: &[u8], _now: i64) -> Reply {
    let v: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return (400, json!({ "error": "expected JSON" })),
    };
    let Some(job) = v["job"].as_str().filter(|s| !s.is_empty()) else { return (400, json!({ "error": "job is needed" })) };
    let Some(holder) = v["holder"].as_str().filter(|s| !s.is_empty()) else { return (400, json!({ "error": "holder is needed" })) };
    let Some(epoch) = v["epoch"].as_u64() else { return (400, json!({ "error": "epoch is needed" })) };
    let until = match v.get("until") {
        None | Some(Value::Null) => None,
        Some(n) => match n.as_i64() {
            Some(t) => Some(t),
            None => return (400, json!({ "error": "bad until" })),
        },
    };
    let rec = rec_map(core);
    let fleet = fleet_of(&rec);
    let current = rec.get(&format!("lease|{}", job)).and_then(|v| serde_json::from_value::<Lease>(v.clone()).ok());
    let accept = match &current {
        None => true,
        Some(c) => epoch > c.epoch || (epoch == c.epoch && holder_wins(&fleet, holder, &c.holder)),
    };
    let lease = Lease { job: job.to_string(), holder: holder.to_string(), epoch, until };
    if accept {
        let value = serde_json::to_value(&lease).unwrap_or(Value::Null);
        core.link.keep("rec", &format!("lease|{}", job), Some(value));
        if core.api.core().is_some() {
            crate::recordings::run::feed(Input::Lease(lease.clone()));
        }
    }
    let answer = if accept { lease.clone() } else { current.unwrap_or(lease) };
    (200, json!({ "accepted": accept, "lease": serde_json::to_value(&answer).unwrap_or(Value::Null) }))
}

fn feed(core: &Core, input: Input) {
    if core.api.core().is_some() {
        crate::recordings::run::feed(input);
    }
}

fn action_reply(core: &Core, job: &Job, action: &str, by: &Who, rec: &BTreeMap<String, Value>, now: i64) -> Reply {
    let fleet = fleet_of(rec);
    let (_, rules) = planned_jobs(rec, now);
    let leases = leases_of(rec);
    let done = done_set(rec);
    let active = active_entries(core);
    let mut clashes = Clashes::new(core);
    let run = run_json(core, job, &fleet, &rules, &leases, &active, rec, now, &mut clashes);
    (200, json!({
        "job": job.id,
        "action": action,
        "by": who_json(by),
        "accepted": true,
        "row": job_json(job, &fleet, &rules, &leases, &done, now),
        "run": run,
    }))
}

// ---- files and the media library -----------------------------------------------------------------------------------

fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
    safe_path(root, rel).filter(|p| p.is_file())
}

fn part_file(core: &Core, me: &str, folder: &Path, part: &Part) -> Option<PathBuf> {
    if !(part.device.is_empty() || part.device == me) || part.file.is_empty() {
        return None;
    }
    let root = if part.root.is_empty() { folder.to_path_buf() } else { root_folder(core, &part.root)? };
    safe_path(&root, &part.file).filter(|p| p.is_file())
}

fn done_path(core: &Core, id: &str, query: &Query) -> Option<PathBuf> {
    let rec = rec_map(core);
    let v = rec.get(&format!("done|{}", id))?;
    let folder = folder_of(core);
    let me = me_of(core);
    if let Some(f) = finished_of(v) {
        if let Some(n) = query.get("part").and_then(|p| p.parse::<u32>().ok()) {
            return f.parts.iter().find(|p| p.index == n).and_then(|p| part_file(core, &me, &folder, p));
        }
        return f.parts.iter().find_map(|p| part_file(core, &me, &folder, p));
    }
    if let Some(d) = old_done_of(v) {
        if !d.device.is_empty() && d.device != me {
            return None;
        }
        return safe_join(&folder, &d.file);
    }
    None
}

/// The job whose growing file is at `path` among already-read active entries.
fn growing_job_in(entries: &[ActiveEntry], path: &Path) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let path = path.canonicalize().ok()?;
    entries.iter().find_map(|e| {
        let p = active_file(e)?.canonicalize().ok()?;
        (p.as_path() == path).then(|| e.job.clone())
    })
}

/// The job whose growing file is at `path`, reading the marker once for the caller.
fn growing_job(core: &Core, path: &Path) -> Option<String> {
    growing_job_in(&active_entries(core), path)
}

static READERS: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());
static REMOVALS: Mutex<()> = Mutex::new(());

pub(crate) struct Reading(PathBuf);

impl Drop for Reading {
    fn drop(&mut self) {
        let mut map = READERS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = map.get_mut(&self.0) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                map.remove(&self.0);
            }
        }
    }
}

#[cfg(test)]
fn being_played(path: &Path) -> bool {
    let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    READERS.lock().unwrap_or_else(|e| e.into_inner()).get(&key).is_some_and(|n| *n > 0)
}

struct Served {
    file: std::fs::File,
    _reading: Reading,
}

/// Opens a file under the same guard as a served recording, so removal waits until every reader has closed it.
pub(crate) fn open_reader(path: &Path) -> std::io::Result<(std::fs::File, Reading)> {
    let mut readers = READERS.lock().unwrap_or_else(|e| e.into_inner());
    let file = std::fs::File::open(path)?;
    let key = path.canonicalize()?;
    *readers.entry(key.clone()).or_insert(0) += 1;
    Ok((file, Reading(key)))
}

impl Served {
    fn open(path: &Path) -> std::io::Result<Self> {
        let (file, reading) = open_reader(path)?;
        Ok(Served { file, _reading: reading })
    }
}

impl Read for Served {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(buf)
    }
}

fn serve_closed(request: tiny_http::Request, path: &Path) {
    let Ok(mut served) = Served::open(path) else {
        let _ = request.respond(tiny_http::Response::empty(404));
        return;
    };
    let len = served.file.metadata().map(|m| m.len()).unwrap_or(0);
    crate::library::serve_from(request, path, len, move |start| {
        served.file.seek(SeekFrom::Start(start)).ok().map(|_| served)
    });
}

#[derive(Debug, PartialEq, Eq)]
enum Growth {
    Whole,
    Bytes { start: u64, count: u64 },
    Outside,
}

/// What a Range header asks of a recording still being written. Its end is unknown, so len is u64::MAX as in
/// `serve_from`; a suffix range is the last bytes already written and does not follow later growth.
fn growth(asked: Option<&str>, current: u64) -> Growth {
    let len = u64::MAX;
    let Some(range) = asked else { return Growth::Whole };
    let number = |s: &str| (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<u64>().unwrap_or(u64::MAX));
    let Some((first, last)) = range
        .trim()
        .split_once('=')
        .filter(|(unit, _)| unit.eq_ignore_ascii_case("bytes"))
        .and_then(|(_, r)| r.trim().split_once('-'))
    else {
        return Growth::Whole;
    };
    let (start, end) = match (first, number(first), last, number(last)) {
        ("", _, _, Some(0)) => return Growth::Outside,
        ("", _, _, Some(_)) if current == 0 => return Growth::Outside,
        ("", _, _, Some(n)) => (current.saturating_sub(n), current - 1),
        (_, Some(a), "", _) => (a, u64::MAX),
        (_, Some(a), _, Some(b)) if b >= a => (a, b),
        _ => return Growth::Whole,
    };
    if start >= len || (start > end && end != u64::MAX) {
        return Growth::Outside;
    }
    Growth::Bytes { start, count: end.min(len - 1) - start + 1 }
}

fn serve_growing(request: tiny_http::Request, path: &Path, job: &str, active: &Path) {
    let p = path.to_path_buf();
    let job = job.to_string();
    let active = active.to_path_buf();
    crate::library::on_its_own(request, move |request| stream_growing(request, &p, &job, &active));
}

/// A growing file read by the response's own thread: while it waits at the end for more it checks, on the reader's
/// own loop, whether the job has left active.json. No monitor thread outlives the response.
struct Growing {
    file: Served,
    job: String,
    active: PathBuf,
    checked: Instant,
    done: bool,
}

impl Growing {
    fn open(path: &Path, start: u64, job: &str, active: &Path) -> std::io::Result<Growing> {
        let mut file = Served::open(path)?;
        file.file.seek(SeekFrom::Start(start))?;
        Ok(Growing { file, job: job.to_string(), active: active.to_path_buf(), checked: Instant::now(), done: false })
    }
}

impl Read for Growing {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let n = self.file.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            if !self.done {
                if self.checked.elapsed() >= Duration::from_millis(100) {
                    self.checked = Instant::now();
                    // Plain read: this is a reader, and a damaged or busy marker must not be renamed away from the recorder.
                    let still = std::fs::read(&self.active)
                        .ok()
                        .and_then(|bytes| serde_json::from_slice::<Vec<ActiveEntry>>(&bytes).ok())
                        .is_some_and(|list| list.iter().any(|e| e.job == self.job));
                    if !still {
                        self.done = true;
                    }
                }
                if !self.done {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
            }
            // One last read after seeing the marker gone, in case the last write landed after the read above.
            return self.file.read(buf);
        }
    }
}

/// Writes headers and each piece as it arrives. tiny_http's response buffers a small first piece and flushes only when
/// the reader ends, which would hold both headers and every pause's packets while the recording goes on.
fn stream_growing(request: tiny_http::Request, path: &Path, job: &str, active: &Path) {
    let head_only = request.method() == &tiny_http::Method::Head;
    let (major, minor) = {
        let v = request.http_version();
        (v.0, v.1)
    };
    let asked = request.headers().iter().find(|h| h.field.equiv("Range")).map(|h| h.value.as_str().to_string());
    let current = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let (status, start, count) = match growth(asked.as_deref(), current) {
        Growth::Whole => (200u16, 0, u64::MAX),
        Growth::Bytes { start, count } => (206, start, count),
        Growth::Outside => {
            let value = "bytes */*";
            let h = tiny_http::Header::from_bytes(b"Content-Range", value.as_bytes()).unwrap();
            let _ = request.respond(tiny_http::Response::empty(416).with_header(h));
            return;
        }
    };
    let Ok(mut reader) = Growing::open(path, start, job, active) else {
        let _ = request.respond(tiny_http::Response::empty(500));
        return;
    };
    let kind = match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "mkv" => "video/x-matroska",
        "ts" => "video/mp2t",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        _ => "video/mp4",
    };
    // A growing response never has a fixed length: HTTP/1.1 chunks it to EOF, HTTP/1.0 closes at EOF.
    let chunked = (major, minor) > (1, 0);
    let last = if count == u64::MAX {
        current.saturating_sub(1).max(start)
    } else {
        start.saturating_add(count).saturating_sub(1)
    };
    let mut head = format!("HTTP/{major}.{minor} {status} {}\r\nContent-Type: {kind}\r\nAccept-Ranges: bytes\r\n", if status == 206 { "Partial Content" } else { "OK" });
    if status == 206 {
        head.push_str(&format!("Content-Range: bytes {start}-{last}/*\r\n"));
    }
    if chunked {
        head.push_str("Transfer-Encoding: chunked\r\n");
    } else {
        head.push_str("Connection: close\r\n");
    }
    head.push_str("\r\n");
    let mut out = request.into_writer();
    if out.write_all(head.as_bytes()).is_err() || out.flush().is_err() {
        return;
    }
    if head_only {
        return;
    }
    let mut left = count;
    let mut buf = vec![0u8; 64 * 1024];
    while left > 0 {
        let want = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let n = match reader.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        let wrote = if chunked {
            write!(out, "{n:x}\r\n").is_ok() && out.write_all(&buf[..n]).is_ok() && out.write_all(b"\r\n").is_ok() && out.flush().is_ok()
        } else {
            out.write_all(&buf[..n]).is_ok() && out.flush().is_ok()
        };
        if !wrote {
            break;
        }
        left -= n as u64;
    }
    if chunked {
        // Terminate a chunked response even after an early EOF or read error, so the client isn't left waiting.
        let _ = out.write_all(b"0\r\n\r\n");
        let _ = out.flush();
    }
}

pub(crate) fn file(core: &Core, request: tiny_http::Request, id: &str, query: &Query) {
    let active = active_entries(core);
    if let Some(path) = active_job_path(&active, id) {
        serve_growing(request, &path, id, &active_path(core));
        return;
    }
    let Some(path) = done_path(core, id, query) else {
        let _ = request.respond(tiny_http::Response::empty(404));
        return;
    };
    if let Some(job) = growing_job_in(&active, &path) {
        serve_growing(request, &path, &job, &active_path(core));
    } else {
        serve_closed(request, &path);
    }
}

/// Serves a media-library file: from the same stream as `/api/recordings/file` while it is a recording growing
/// right now, otherwise as a finished file. The marker is read once.
pub(crate) fn serve_media(core: &Core, request: tiny_http::Request, path: &PathBuf) {
    if let Some(job) = growing_job(core, path) {
        serve_growing(request, path, &job, &active_path(core));
    } else {
        serve_closed(request, path);
    }
}

fn confirm_file(core: &Core, root: &Path, root_id: &str, file: &str, bytes: u64, readers: &BTreeMap<PathBuf, usize>) -> Result<PathBuf, Reply> {
    let unowned = || (409, json!({ "error": "the recording's original file cannot be confirmed; keeping its record, or forget it without deleting a file" }));
    if root_id.is_empty() {
        return Err(unowned());
    }
    let id = owned_id(core, root_id, file).ok_or_else(unowned)?;
    let path = owned_file_path(root, file, &id).ok_or_else(|| (409, json!({ "error": "that file does not match the recording; keeping its record" })))?;
    let meta = std::fs::symlink_metadata(&path).map_err(|_| (409, json!({ "error": "the recording file cannot be found; keeping its record" })))?;
    if !meta.file_type().is_file() || bytes == 0 || meta.len() != bytes {
        return Err((409, json!({ "error": "that file does not match the recording; keeping its record" })));
    }
    let key = path.canonicalize().unwrap_or_else(|_| path.clone());
    if readers.contains_key(&key) || readers.contains_key(&path) {
        return Err((409, json!({ "error": "the recording is being played; stop playback and try again" })));
    }
    Ok(path)
}

fn delete_error(e: std::io::Error) -> Reply {
    if e.kind() == std::io::ErrorKind::NotFound {
        return (409, json!({ "error": "the recording file cannot be found; keeping its record" }));
    }
    (500, json!({ "error": "couldn't delete the recording file" }))
}

fn remove_action(core: &Core, id: &str, job: Option<&Job>, rec: &BTreeMap<String, Value>, by: &Who, now: i64, mut unlink: impl FnMut(&Path) -> std::io::Result<()>) -> Reply {
    // A second request may have read the same record before the first finished removing it.
    let _one = REMOVALS.lock().unwrap_or_else(|e| e.into_inner());
    if active_for_job(core, id).is_some() {
        return (400, json!({ "error": "the recording is still running" }));
    }
    let key = format!("done|{id}");
    let Some(v) = core.link.shared("rec", &key) else {
        // A planned job with a live lease is still recording, not missing. A done record means capture finished, so
        // its leftover lease is stale even when until is still ahead (stopped early, or within the padded tail).
        let leases = leases_of(rec);
        let still_holding = leases.get(id).is_some_and(|l| match job {
            Some(j) => now < j.until,
            None => l.until.is_some_and(|until| now < until),
        });
        if still_holding {
            return (400, json!({ "error": "the recording is still running" }));
        }
        return (404, json!({ "error": "nothing recorded for that job" }));
    };
    let folder = folder_of(core);
    let me = me_of(core);
    let foreign = || (501, json!({ "error": "removing a recording on another device isn't available here" }));
    let deleted;
    let mut failed = None;
    let readers = READERS.lock().unwrap_or_else(|e| e.into_inner());
    let remaining = if let Some(mut f) = finished_of(&v) {
        let mut remove = Vec::new();
        let mut remote = false;
        for (i, p) in f.parts.iter().enumerate() {
            if !p.device.is_empty() && p.device != me {
                remote = true;
                continue;
            }
            if p.file.is_empty() {
                continue;
            }
            let (root_id, root) = if p.root.is_empty() {
                (root_id(&folder), folder.clone())
            } else {
                match root_folder(core, &p.root) {
                    Some(r) => (p.root.clone(), r),
                    None => return (409, json!({ "error": "couldn't confirm where the recording is" })),
                }
            };
            match confirm_file(core, &root, &root_id, &p.file, p.bytes, &readers) {
                Ok(path) => remove.push((i, path, root_id, p.file.clone())),
                Err(reply) => return reply,
            }
        }
        if remove.is_empty() && remote {
            return foreign();
        }
        // Check every part before the first unlink. A retry must see only the parts still on disk.
        let mut gone = BTreeSet::new();
        for (i, path, root_id, rel) in remove {
            if let Err(e) = unlink(&path) {
                if gone.is_empty() { return delete_error(e); }
                failed = Some(delete_error(e));
                break;
            }
            forget_owned_at(&owned_path(core), &root_id, &rel);
            gone.insert(i);
        }
        deleted = gone.len();
        let mut index = 0;
        f.parts.retain(|p| {
            let removed = gone.contains(&index);
            index += 1;
            !removed && (!p.file.is_empty() || (!p.device.is_empty() && p.device != me))
        });
        f.bytes = f.parts.iter().fold(0u64, |n, p| n.saturating_add(p.bytes));
        (!f.parts.is_empty()).then(|| json!(f))
    } else if let Some(old) = old_done_of(&v) {
        if !old.device.is_empty() && old.device != me { return foreign(); }
        return (409, json!({ "error": "this older recording's original file cannot be confirmed; keeping its record, or forget it without deleting a file" }));
    } else {
        return (404, json!({ "error": "nothing recorded for that job" }));
    };
    drop(readers);
    let done = remaining.as_ref().map_or(Value::Null, done_row);
    core.link.keep("rec", &key, remaining);
    if done.is_null() {
        core.link.keep("rec", &format!("lease|{}", id), None);
    }
    core.keep_downloads();
    if let Some(reply) = failed { return reply; }
    (200, json!({
        "job": id,
        "action": "remove",
        "by": who_json(by),
        "accepted": true,
        "removed": deleted,
        "done": done,
    }))
}

/// Drops a finished entry this device cannot verify, or its local parts, without touching any file.
fn forget_action(core: &Core, id: &str, _rec: &BTreeMap<String, Value>, by: &Who) -> Reply {
    let _one = REMOVALS.lock().unwrap_or_else(|e| e.into_inner());
    if active_for_job(core, id).is_some() {
        return (400, json!({ "error": "the recording is still running" }));
    }
    let key = format!("done|{id}");
    let Some(v) = core.link.shared("rec", &key) else {
        return (404, json!({ "error": "nothing recorded for that job" }));
    };
    let me = me_of(core);
    let (forgotten, remaining) = if let Some(f) = finished_of(&v) {
        let mut f = f;
        let before = f.parts.len();
        f.parts.retain(|p| !p.device.is_empty() && p.device != me);
        let forgotten = before - f.parts.len();
        if forgotten == 0 {
            return (409, json!({ "error": "this recording has no local entry to forget" }));
        }
        f.bytes = f.parts.iter().fold(0u64, |n, p| n.saturating_add(p.bytes));
        (forgotten, (!f.parts.is_empty()).then(|| json!(f)))
    } else if let Some(d) = old_done_of(&v) {
        if !d.device.is_empty() && d.device != me {
            return (501, json!({ "error": "forgetting a recording on another device isn't available here" }));
        }
        (1, None)
    } else {
        return (404, json!({ "error": "nothing recorded for that job" }));
    };
    let done = remaining.as_ref().map_or(Value::Null, done_row);
    core.link.keep("rec", &key, remaining);
    if done.is_null() {
        core.link.keep("rec", &format!("lease|{}", id), None);
    }
    core.keep_downloads();
    (200, json!({
        "job": id,
        "action": "forget",
        "by": who_json(by),
        "accepted": true,
        "forgotten": forgotten,
        "done": done,
    }))
}

fn action_post(core: &Core, owned: Option<&Arc<Core>>, id: &str, action: &str, body: Option<&[u8]>, post: bool, now: i64) -> Reply {
    if !post {
        return (405, json!({ "error": "POST is needed for this action" }));
    }
    if !matches!(action, "stop" | "keep" | "record" | "cancel" | "send" | "remove" | "forget") {
        return (404, json!({ "error": "not found" }));
    }
    let v: Value = match body {
        Some(b) if !b.is_empty() => match serde_json::from_slice(b) {
            Ok(v @ Value::Object(_)) => v,
            Ok(_) => return (400, json!({ "error": "expected a JSON object" })),
            Err(_) => return (400, json!({ "error": "expected JSON" })),
        },
        _ => return (400, json!({ "error": "an action needs a JSON body" })),
    };
    if v.get("by").is_some() || v.get("actor").is_some() {
        return (400, json!({ "error": "the actor comes from the connection" }));
    }
    let rec = rec_map(core);
    let (jobs, _) = planned_jobs(&rec, now);
    let by = actor(core);
    let done = done_set(&rec);
    if action == "remove" {
        let job = jobs.get(id);
        if job.is_none() && !rec.contains_key(&format!("done|{}", id)) {
            return (404, json!({ "error": "no such job" }));
        }
        return remove_action(core, id, job, &rec, &by, now, |path| std::fs::remove_file(path));
    }
    if action == "forget" {
        if !rec.contains_key(&format!("done|{}", id)) {
            return (404, json!({ "error": "no such job" }));
        }
        return forget_action(core, id, &rec, &by);
    }
    let Some(job) = jobs.get(id).cloned() else { return (404, json!({ "error": "no such job" })) };
    match action {
        "keep" | "record" => {
            if done.contains(id) {
                return (400, json!({ "error": "the job has already finished" }));
            }
            let Some(arc) = owned.cloned().or_else(|| core.api.core()) else {
                return (503, json!({ "error": "the recorder isn't running" }));
            };
            if !crate::recordings::run::start(&arc) {
                return (503, json!({ "error": "the recorder isn't running" }));
            }
            let choice = if action == "keep" { Choice::Keep } else { Choice::Record };
            crate::recordings::run::feed(Input::Answer { job: id.to_string(), device: by.device.clone(), choice, by: by.clone() });
            action_reply(core, &job, action, &by, &rec, now)
        }
        "stop" | "cancel" => {
            let Some(arc) = owned.cloned().or_else(|| core.api.core()) else {
                return (503, json!({ "error": "the recorder isn't running" }));
            };
            if !crate::recordings::run::start(&arc) {
                return (503, json!({ "error": "the recorder isn't running" }));
            }
            crate::recordings::run::feed(Input::Control { job: id.to_string(), action: Control::Stop, by: by.clone() });
            action_reply(core, &job, action, &by, &rec, now)
        }
        "send" => {
            let Some(to) = v["to"].as_str().filter(|s| !s.is_empty()) else {
                return (400, json!({ "error": "to is needed" }));
            };
            if to == by.device {
                return (400, json!({ "error": "that is this device" }));
            }
            if !done.contains(id) {
                return (404, json!({ "error": "nothing recorded for that job" }));
            }
            (501, json!({ "error": "Sending recordings to another device isn't available on this core." }))
        }
        _ => (404, json!({ "error": "not found" })),
    }
}

// ---- routes --------------------------------------------------------------------------------------------------------

pub(crate) fn answer(core: &Arc<Core>, parts: &[&str], query: &Query, body: Option<&[u8]>) -> Reply {
    routes(core.as_ref(), Some(core), parts, query, body, body.is_some())
}

/// The HTTP method comes from the request, so a read can never reach an action that changes state.
pub(crate) fn answer_method(core: &Arc<Core>, parts: &[&str], query: &Query, body: Option<&[u8]>, method: &tiny_http::Method) -> Reply {
    routes(core.as_ref(), Some(core), parts, query, body, *method == tiny_http::Method::Post)
}

/// The same routes for callers that hold only `&Core`: reads need no `Arc`, and an action can still find the core
/// through the API when it was recorded at start.
pub(crate) fn answer_core(core: &Core, parts: &[&str], query: &Query, body: Option<&[u8]>) -> Reply {
    let owned = core.api.core();
    routes(core, owned.as_ref(), parts, query, body, body.is_some())
}

pub(crate) fn answer_core_method(core: &Core, parts: &[&str], query: &Query, body: Option<&[u8]>, method: &tiny_http::Method) -> Reply {
    let owned = core.api.core();
    routes(core, owned.as_ref(), parts, query, body, *method == tiny_http::Method::Post)
}

fn routes(core: &Core, owned: Option<&Arc<Core>>, parts: &[&str], query: &Query, body: Option<&[u8]>, post: bool) -> Reply {
    let now = crate::link::now_ms();
    match (parts, body) {
        ([], None) => (200, snapshot(core, now)),
        (["logins"], None) => (200, logins_view(core, now)),
        (["plan"], None) => (200, plan_view(core, query, now)),
        (["rule"], Some(b)) if post => rule_post(core, b, now),
        (["lease"], Some(b)) if post => lease_post(core, b, now),
        (["rule"], Some(_)) | (["lease"], Some(_)) => (405, json!({ "error": "POST is needed" })),
        ([id, action], action_body) if !id.is_empty() && !action.is_empty() => action_post(core, owned, id, action, action_body, post, now),
        _ => (404, json!({ "error": "not found" })),
    }
}

/// At startup: only when the account has recording records does anything get registered or start.
pub(crate) fn start(core: &Arc<Core>) {
    if !ON { return; }
    crate::recordings::run::remember_core(core);
    let any = core.link.synced(|s| s.shared.keys().any(|(c, _)| c == "rec"));
    if !any {
        return;
    }
    core.keep_downloads();
    crate::recordings::run::start(core);
}

/// The finished and running recording files, as the library's own files. No folder is made and no file is opened
/// unless a recording record already names one.
pub(crate) fn kept(core: &Core) -> Vec<crate::library::Kept> {
    let rec = rec_map(core);
    if rec.is_empty() {
        return Vec::new();
    }
    let (jobs, _) = planned_jobs(&rec, crate::link::now_ms());
    let folder = folder_of(core);
    let me = me_of(core);
    let mut out: Vec<crate::library::Kept> = Vec::new();
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut add = |path: PathBuf, root: PathBuf, title: String, episode: Option<String>, added: i64, size: u64, id: String| {
        if !seen.insert(path.clone()) {
            return;
        }
        out.push(crate::library::Kept {
            root,
            path,
            item: crate::library::Item {
                id,
                kind: if episode.is_some() { "episode".into() } else { "movie".into() },
                title,
                episode_title: episode,
                label: "Recording".into(),
                state: "done".into(),
                size,
                added,
                ..Default::default()
            },
        });
    };
    for e in active_entries(core) {
        let Some(path) = active_file(&e) else { continue };
        let meta = std::fs::metadata(&path).ok();
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let title = jobs.get(&e.job).map(|j| j.title.clone()).unwrap_or_else(|| "Recording".into());
        add(path, PathBuf::from(&e.folder), title, None, e.started, size, format!("rec:{}:active", e.job));
    }
    for v in rec.iter().filter(|(k, _)| k.starts_with("done|")).map(|(_, v)| v) {
        if let Some(f) = finished_of(v) {
            for p in f.parts {
                let Some(path) = part_file(core, &me, &folder, &p) else { continue };
                let root = if p.root.is_empty() { folder.clone() } else { root_folder(core, &p.root).unwrap_or_else(|| folder.clone()) };
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(p.bytes);
                add(path, root, f.title.clone(), f.episode.clone(), p.started.max(f.at), size, format!("rec:{}:{}", f.job, p.index));
            }
        } else if let Some(d) = old_done_of(v) {
            if !d.device.is_empty() && d.device != me { continue; }
            let Some(path) = safe_join(&folder, &d.file).filter(|x| x.is_file()) else { continue };
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(d.bytes);
            add(path, folder.clone(), d.title.clone(), d.episode.clone(), d.at, size, format!("rec:{}", d.job));
        }
    }
    // Parts already finished while their job goes on: the done record is authoritative once it lands, so only
    // jobs without one are listed here, in the order they were made.
    let mut parts: Vec<Part> = rec
        .iter()
        .filter(|(k, _)| k.starts_with("part|"))
        .filter_map(|(_, v)| serde_json::from_value::<Part>(v.clone()).ok())
        .filter(|p| !rec.contains_key(&format!("done|{}", p.job)))
        .collect();
    parts.sort_by(|a, b| (a.started, a.epoch, a.index, &a.device).cmp(&(b.started, b.epoch, b.index, &b.device)));
    for p in parts {
        let Some(path) = part_file(core, &me, &folder, &p) else { continue };
        let root = if p.root.is_empty() { folder.clone() } else { root_folder(core, &p.root).unwrap_or_else(|| folder.clone()) };
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(p.bytes);
        let title = jobs.get(&p.job).map(|j| j.title.clone()).unwrap_or_else(|| "Recording".into());
        let episode = jobs.get(&p.job).and_then(|j| j.episode.clone());
        add(path, root, title, episode, p.started, size, format!("rec:{}:{}", p.job, p.index));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::atomic::AtomicU64;

    static NEXT: AtomicU64 = AtomicU64::new(0);
    const ACCOUNT: &str = "https://account.example.invalid";

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jasktv-rec-routes-{tag}-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn who(name: &str) -> Who {
        Who { device: "device-1".into(), name: name.into(), profile: "main".into() }
    }

    fn core_at(dir: &Path, signed: bool, shared: Vec<Value>, playlists: Option<Value>) -> Arc<Core> {
        core_at_id(dir, signed, "device-1", shared, playlists)
    }

    fn core_at_id(dir: &Path, signed: bool, device_id: &str, shared: Vec<Value>, playlists: Option<Value>) -> Arc<Core> {
        if signed {
            let saved = json!({
                "access_secret": "test-secret",
                "server": ACCOUNT,
                "token": "jt1.test.token",
                "device_id": device_id,
                "email": "tv@example.invalid",
                "account_key": jasktv_engine::crypto::key_to_text(&[7u8; 32]),
                "record_rev": 0,
                "tag": "tagtag12"
            });
            std::fs::write(dir.join("state.json"), saved.to_string()).unwrap();
            let mut synced = json!({ "profiles": true, "reminders": true, "shared": shared });
            if let Some(pl) = playlists {
                synced["pl"] = pl;
            }
            std::fs::write(dir.join("synced.json"), synced.to_string()).unwrap();
        }
        let link = if signed {
            crate::link::Link::load(dir.join("state.json"), ACCOUNT, 7000, "full", vec![])
        } else {
            crate::link::Link::load(dir.join("state.json"), "", 7000, "full", vec![])
        };
        let provider = crate::provider::Provider::new(dir.join("cache/provider"), link.clone(), false);
        let matcher = crate::matcher::Matcher::new(dir.join("cache/core.db"), link.clone(), provider.clone(), false).unwrap();
        let shared = crate::shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), dir.join("cache"));
        let guides = crate::guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), dir.join("cache/guides"));
        let services = Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
        let lan = crate::lanpeer::LanPeer::new(link.clone(), matcher.clone(), None);
        let images = Arc::new(crate::images::Images::new(dir.join("cache/images"), 0));
        let search = crate::search::Search::new(crate::Config::default(), services.clone());
        let core = Arc::new(crate::Core {
            account_panel: String::new(), listen: "127.0.0.1:0".into(), tickets: Default::default(), hosts: vec![],
            shared, guides, status_now: std::sync::atomic::AtomicBool::new(false), search, link, provider, matcher,
            services, lan, tv: Default::default(), images,
            meta: Arc::new(crate::meta::Meta::new(dir.join("cache/meta"))),
            anime: crate::anime::Anime::nobody(&dir.join("cache/meta/anilist")),
            library: Some(Arc::new(crate::library::Library::new(dir.join("library")))),
            media: Some(Arc::new(crate::media::Media::new(&dir.join("media")))),
            api: crate::api::Api::new(dir.join("cache/api")),
        });
        core.api.hold(&core);
        core
    }

    fn call(core: &Arc<Core>, parts: &[&str], q: &Query, body: Option<&str>) -> (u16, Value) {
        answer(core, parts, q, body.map(|b| b.as_bytes()))
    }

    fn job(id: &str, title: &str, at: i64, end: i64, source: &str, stream: &str) -> Value {
        serde_json::to_value(Job {
            id: id.into(), rule: "r1".into(), title: title.into(), source: source.into(), stream: stream.into(),
            channel: "Channel".into(), at, end, from: at - EARLY, until: end + LATE, ..Default::default()
        }).unwrap()
    }

    #[test]
    fn the_snapshot_lists_fleet_jobs_done_and_devices_without_addresses_logins_or_paths() {
        let dir = temp("snapshot");
        let now = crate::link::now_ms();
        let t0 = now + 3_600_000;
        let secret_stream = "http://user:pass@provider.example/live/token-secret";
        let rule = serde_json::to_value(Rule { id: "r1".into(), kind: Kind::Series, key: "Show".into(), title: "Show".into(), source: "p1".into(), stream: secret_stream.into(), channel: "Channel".into(), by: who("Sam"), ..Default::default() }).unwrap();
        let done = serde_json::to_value(Finished {
            job: "d1".into(), title: "Earlier".into(), at: now - 2 * 3_600_000, end: now - 3_600_000, device: "device-1".into(),
            state: crate::recordings::State::Whole, by: who("Sam"), bytes: 188,
            parts: vec![Part { job: "d1".into(), index: 1, device: "device-1".into(), epoch: 1, root: String::new(), file: "Show.ts".into(), bytes: 188, started: now - 2 * 3_600_000, ended: now - 3_600_000, state: crate::recordings::run::PartState::Whole, why: None }],
            ..Default::default()
        }).unwrap();
        let shared = vec![
            json!(["rec", "fleet", { "main": "device-1", "order": ["device-1"], "lowBytes": 1234567890 }]),
            json!(["rec", "rule|r1", rule]),
            json!(["rec", "job|j1", job("j1", "Show", t0, t0 + 3_600_000, "p1", secret_stream)]),
            json!(["rec", "done|d1", done]),
        ];
        let core = core_at(&dir, true, shared, None);
        let (code, v) = call(&core, &[], &Query::new(), None);
        assert_eq!(code, 200);
        assert_eq!(v["fleet"]["main"].as_str(), Some("device-1"));
        assert_eq!(v["fleet"]["lowBytes"].as_u64(), Some(1_234_567_890));
        assert!(v["upcoming"].as_array().is_some_and(|a| a.iter().any(|j| j["id"] == "j1")));
        assert!(v["done"].as_array().is_some_and(|a| a.iter().any(|d| d["id"] == "d1")));
        assert!(v["devices"].as_array().is_some_and(|a| a.iter().any(|d| d["id"] == "device-1")));
        assert_eq!(v["server"].as_bool(), Some(true));
        let text = v.to_string();
        for bad in [secret_stream, "provider.example", "user:pass", "token-secret", "Show.ts", dir.to_str().unwrap()] {
            assert!(!text.contains(bad), "{bad} leaked in {text}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_snapshot_lists_the_accounts_other_recording_devices() {
        let dir = temp("devices");
        let shared = vec![json!(["rec", "fleet", { "main": "device-1", "order": ["device-1", "phone-1"], "lowBytes": 0 }])];
        let core = core_at(&dir, true, shared, None);
        core.lan.test_set_devices(vec![
            json!({ "id": "device-1", "name": "This PC", "kind": "desktop", "lastSeen": 1 }),
            json!({ "id": "phone-1", "name": "Alice’s phone", "kind": "phone", "lastSeen": 2 }),
        ]);
        let (code, v) = call(&core, &[], &Query::new(), None);
        assert_eq!(code, 200);
        let devices = v["devices"].as_array().unwrap();
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0]["id"].as_str(), Some("device-1"));
        assert_eq!(devices[1]["id"].as_str(), Some("phone-1"));
        assert_eq!(devices[1]["name"].as_str(), Some("Alice’s phone"));
        assert_eq!(devices[1]["kind"].as_str(), Some("phone"));
        assert_eq!(devices[1]["canRecord"].as_bool(), Some(true));
        assert_eq!(devices[1]["place"].as_str(), Some("Recordings folder"));
        assert_eq!(devices[1]["free"].as_u64(), Some(0));
        assert_eq!(devices[1]["main"].as_bool(), Some(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_snapshot_lists_a_home_server_as_a_recording_device() {
        let dir = temp("server");
        let server_dir = temp("server-core");
        let shared = vec![json!(["rec", "fleet", { "main": "server-1", "order": ["server-1", "device-1"], "lowBytes": 0 }])];
        let core = core_at(&dir, true, shared, None);
        let server = core_at_id(&server_dir, true, "server-1", vec![], None);
        let frame = server.lan.state("server-1");
        let p = &frame["presence"];
        let free = crate::library::free_bytes_kept(&server.library.as_ref().unwrap().folder()).unwrap_or(0);
        assert_eq!(p["device"].as_str(), Some("server-1"), "a headless server still says who it is");
        assert_eq!(p["deviceKind"].as_str(), Some("core"));
        assert_eq!(p["place"].as_str(), Some("Library folder"));
        assert_eq!(p["canRecord"].as_bool(), Some(true));
        assert_eq!(p["free"].as_u64(), Some(free));
        assert!(free > 0, "the test folder's disk has room");
        core.lan.test_set_devices(vec![
            json!({ "id": "device-1", "name": "This PC", "kind": "desktop", "lastSeen": 1 }),
            json!({ "id": "server-1", "name": "Home server", "kind": "core", "lastSeen": 2 }),
        ]);
        core.lan.clone().take("device-1", "server-1", &frame, false);
        let (code, v) = call(&core, &[], &Query::new(), None);
        assert_eq!(code, 200);
        let devices = v["devices"].as_array().unwrap();
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[1]["id"].as_str(), Some("server-1"));
        assert!(devices[1]["name"].as_str().is_some_and(|n| !n.is_empty()));
        assert_eq!(devices[1]["kind"].as_str(), Some("server"));
        assert_eq!(devices[1]["canRecord"].as_bool(), Some(true));
        assert_eq!(devices[1]["place"].as_str(), Some("Library folder"));
        assert_eq!(devices[1]["free"].as_u64(), Some(free));
        assert_eq!(devices[1]["main"].as_bool(), Some(true));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&server_dir);
    }

    #[test]
    fn a_devices_presence_carries_its_real_recorder_state_into_the_snapshot() {
        let dir = temp("device-presence");
        let other_dir = temp("other-device");
        let core = core_at(&dir, true, vec![], None);
        let other = core_at_id(&other_dir, true, "device-2", vec![], None);
        other.link.set_in_app("test".into());
        let frame = other.lan.state("device-2");
        let p = &frame["presence"];
        let free = crate::library::free_bytes_kept(&other.library.as_ref().unwrap().folder()).unwrap_or(0);
        assert_eq!(p["place"].as_str(), Some("Library folder"));
        assert_eq!(p["canRecord"].as_bool(), Some(true));
        assert_eq!(p["free"].as_u64(), Some(free));
        assert!(free > 0, "the test folder's disk has room");
        core.lan.test_set_devices(vec![
            json!({ "id": "device-1", "name": "This PC", "kind": "desktop", "lastSeen": 1 }),
            json!({ "id": "device-2", "name": "Upstairs PC", "kind": "desktop", "lastSeen": 2 }),
        ]);
        core.lan.clone().take("device-1", "device-2", &frame, false);
        let (code, v) = call(&core, &[], &Query::new(), None);
        assert_eq!(code, 200);
        let d = &v["devices"][1];
        assert_eq!(d["id"].as_str(), Some("device-2"));
        assert!(d["name"].as_str().is_some_and(|n| !n.is_empty()));
        assert_eq!(d["kind"].as_str(), Some("desktop"));
        assert_eq!(d["canRecord"].as_bool(), Some(true));
        assert_eq!(d["place"].as_str(), Some("Library folder"));
        assert_eq!(d["free"].as_u64(), Some(free));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other_dir);
    }

    #[test]
    fn a_tv_that_reports_a_folder_is_shown_as_able_to_record() {
        let dir = temp("tv-device");
        let core = core_at(&dir, true, vec![], None);
        core.lan.test_set_devices(vec![json!({ "id": "tv-1", "name": "Living room TV", "kind": "tv", "lastSeen": 2 })]);
        core.lan.clone().take("device-1", "tv-1", &json!({ "presence": {
            "device": "tv-1", "deviceKind": "tv", "name": "Living room TV",
            "canRecord": true, "place": "Library folder", "free": 900_000_000u64
        } }), false);
        let (_, v) = call(&core, &[], &Query::new(), None);
        let d = &v["devices"][1];
        assert_eq!(d["kind"].as_str(), Some("tv"));
        assert_eq!(d["canRecord"].as_bool(), Some(true), "a TV with a folder can record");
        assert_eq!(d["place"].as_str(), Some("Library folder"));
        assert_eq!(d["free"].as_u64(), Some(900_000_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rule_post_rejects_a_spoofed_actor_and_returns_the_rule_and_planned_jobs_without_urls() {
        let _one = crate::recordings::run::test_serial();
        crate::recordings::run::test_drain();
        let dir = temp("rule");
        let core = core_at(&dir, false, vec![], None);
        let now = crate::link::now_ms();
        let t0 = now + 3_600_000;
        let body = json!({ "kind": "programme", "key": "", "source": "p1", "stream": "http://user:pass@provider.example/live?token=secret", "channel": "Channel", "at": t0, "end": t0 + 3_600_000, "title": "Film" });
        let mut spoof = body.clone();
        spoof["by"] = json!({ "device": "evil", "name": "Mallory", "profile": "x" });
        let (code, v) = call(&core, &["rule"], &Query::new(), Some(&spoof.to_string()));
        assert_eq!(code, 400);
        assert!(v["error"].as_str().is_some_and(|e| e.contains("connection")));
        let mut bad_pad = body.clone();
        bad_pad["pad"] = json!({ "early_ms": 1 });
        assert_eq!(call(&core, &["rule"], &Query::new(), Some(&bad_pad.to_string())).0, 400);
        let (code, v) = call(&core, &["rule"], &Query::new(), Some(&body.to_string()));
        assert_eq!(code, 200);
        assert_eq!(v["rule"]["title"].as_str(), Some("Film"));
        assert_eq!(v["rule"]["kind"].as_str(), Some("programme"));
        assert_eq!(v["rule"]["by"]["device"].as_str(), Some("here"));
        assert_eq!(v["rule"]["by"]["name"].as_str(), Some(core.link.name().as_str()));
        let jobs = v["jobs"].as_array().unwrap();
        assert_eq!(jobs.len(), 1);
        assert!(jobs[0]["id"].as_str().unwrap().starts_with("once|"));
        assert_eq!(jobs[0]["from"].as_i64(), Some(t0 - EARLY));
        assert_eq!(jobs[0]["until"].as_i64(), Some(t0 + 3_600_000 + LATE));
        let text = v.to_string();
        for bad in ["provider.example", "user:pass", "token=secret", "Mallory"] {
            assert!(!text.contains(bad), "{bad} leaked in {text}");
        }
        assert!(v["rule"].get("stream").is_none() && jobs[0].get("stream").is_none());
        let keys: Vec<String> = rec_map(&core).into_keys().filter(|k| k.starts_with("rule|") || k.starts_with("job|")).collect();
        for key in keys {
            core.link.keep("rec", &key, None);
        }
        let end = Instant::now() + Duration::from_secs(5);
        while crate::recordings::run::test_running() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!crate::recordings::run::test_running(), "the runner did not rest after its rule was removed");
        crate::recordings::run::test_drain();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_records_gives_empty_lists_and_an_empty_plan_and_writes_nothing() {
        let dir = temp("empty");
        let core = core_at(&dir, false, vec![], None);
        let (code, v) = call(&core, &[], &Query::new(), None);
        assert_eq!(code, 200);
        for k in ["upcoming", "now", "done"] {
            assert_eq!(v[k].as_array().map(Vec::len), Some(0), "{k}");
        }
        assert_eq!(v["fleet"]["lowBytes"].as_u64(), Some(2_000_000_000));
        assert_eq!(v["devices"].as_array().map(Vec::len), Some(1));
        let mut q = Query::new();
        q.insert("own".into(), "1".into());
        let (code, plan) = call(&core, &["plan"], &q, None);
        assert_eq!(code, 200);
        assert_eq!(plan["profile"].as_str(), Some("main"));
        assert_eq!(plan["jobs"].as_array().map(Vec::len), Some(0));
        let written: Vec<String> = core.link.synced(|s| s.shared.keys().filter(|(c, _)| c == "rec").map(|(_, k)| k.clone()).collect());
        assert!(written.is_empty(), "a read started or wrote recording records: {written:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_provider_login_view_joins_limits_and_due_jobs_without_addresses_or_logins() {
        let dir = temp("logins");
        let now = crate::link::now_ms();
        let t0 = now + 3_600_000;
        let playlists = json!({
            "p1": { "kind": "XTREAM", "url": "http://user:pass@provider.example:8080", "username": "bob", "password": "secret-pw", "name": "Home TV", "enabled": true }
        });
        let shared = vec![json!(["rec", "job|j1", job("j1", "Show", t0, t0 + 3_600_000, "p1", "http://provider.example/stream-secret")])];
        let core = core_at(&dir, true, shared, Some(playlists));
        let (code, v) = call(&core, &["logins"], &Query::new(), None);
        assert_eq!(code, 200);
        let rows = v["logins"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"].as_str(), Some("Home TV"));
        assert_eq!(rows[0]["allowed"].as_u64(), Some(1));
        assert_eq!(rows[0]["counted"], Value::Null);
        assert_eq!(rows[0]["fresh"].as_bool(), Some(false));
        let due = rows[0]["due"].as_array().unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0]["job"].as_str(), Some("j1"));
        assert_eq!(due[0]["device"].as_str(), Some("device-1"));
        let text = v.to_string();
        for bad in ["provider.example", "user:pass", "bob", "secret-pw", "stream-secret"] {
            assert!(!text.contains(bad), "{bad} leaked in {text}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A logins reply reads the provider's playlists once, not once for its table and once for its rows.
    #[test]
    fn a_logins_view_reads_the_provider_logins_once() {
        let dir = temp("logins-once");
        let now = crate::link::now_ms();
        let t0 = now + 3_600_000;
        let playlists = json!({
            "p1": { "kind": "XTREAM", "url": "http://127.0.0.1:9", "username": "u", "password": "p", "name": "Home TV", "enabled": true }
        });
        let shared = vec![json!(["rec", "job|j1", job("j1", "Show", t0, t0 + 3_600_000, "p1", "s1")])];
        let core = core_at(&dir, true, shared, Some(playlists));
        crate::provider::reset_login_reads();
        let (code, v) = call(&core, &["logins"], &Query::new(), None);
        assert_eq!(code, 200);
        assert_eq!(v["logins"].as_array().map(Vec::len), Some(1), "the login row is still listed");
        assert_eq!(crate::provider::login_reads(), 1, "the logins reply read the provider's playlists more than once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A snapshot with several provider recordings running reads the clash logins once for the request, not per job.
    #[test]
    fn a_snapshot_reads_the_clash_logins_once_for_every_running_job() {
        let dir = temp("clash-once");
        let now = crate::link::now_ms();
        let playlists = json!({
            "p1": { "kind": "XTREAM", "url": "http://127.0.0.1:9", "username": "u", "password": "p", "name": "Home TV", "enabled": true }
        });
        let shared = vec![
            json!(["rec", "job|j1", job("j1", "Show One", now - 60_000, now + 3_600_000, "p1", "s1")]),
            json!(["rec", "job|j2", job("j2", "Show Two", now - 60_000, now + 3_600_000, "p1", "s2")]),
        ];
        let core = core_at(&dir, true, shared, Some(playlists));
        crate::logins::reset_snapshot_local_calls();
        crate::provider::reset_login_reads();
        let (code, v) = call(&core, &[], &Query::new(), None);
        assert_eq!(code, 200);
        assert_eq!(v["now"].as_array().map(Vec::len), Some(2), "both running jobs are in the snapshot");
        assert_eq!(crate::logins::snapshot_local_calls(), 1, "the logins table was built once for both running jobs");
        assert_eq!(crate::provider::login_reads(), 1, "one provider login read for both the clash lookup and its table");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lease_with_a_higher_epoch_is_kept_a_stale_one_is_refused_and_a_tie_uses_the_fleet_order() {
        let _one = crate::recordings::run::test_serial();
        crate::recordings::run::test_drain();
        let dir = temp("lease-old");
        let now = crate::link::now_ms();
        let shared = vec![
            json!(["rec", "fleet", { "main": "main", "order": ["main", "phone"], "lowBytes": 2_000_000_000u64 }]),
            json!(["rec", "lease|j1", { "job": "j1", "holder": "main", "epoch": 2, "until": now + 3_600_000 }]),
        ];
        let core = core_at(&dir, true, shared, None);
        let stale = json!({ "job": "j1", "holder": "phone", "epoch": 1, "until": null });
        let (code, v) = call(&core, &["lease"], &Query::new(), Some(&stale.to_string()));
        assert_eq!(code, 200);
        assert_eq!(v["accepted"].as_bool(), Some(false));
        assert_eq!(v["lease"]["holder"].as_str(), Some("main"));
        let tie = json!({ "job": "j1", "holder": "phone", "epoch": 2, "until": null });
        let (_, v) = call(&core, &["lease"], &Query::new(), Some(&tie.to_string()));
        assert_eq!(v["accepted"].as_bool(), Some(false));
        assert!(!v.to_string().contains("provider.example"));
        let dir2 = temp("lease-new");
        let core2 = core_at(&dir2, false, vec![], None);
        let fresh = json!({ "job": "j2", "holder": "phone", "epoch": 1, "until": null, "by": { "device": "x", "name": "Mallory", "profile": "p" } });
        let (code, v) = call(&core2, &["lease"], &Query::new(), Some(&fresh.to_string()));
        assert_eq!(code, 200);
        assert_eq!(v["accepted"].as_bool(), Some(true));
        assert_eq!(v["lease"]["holder"].as_str(), Some("phone"));
        assert_eq!(v["lease"]["epoch"].as_u64(), Some(1));
        assert!(!v.to_string().contains("Mallory"));
        crate::recordings::run::test_drain();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn stopping_any_job_uses_the_connection_profile_and_reaches_the_runner() {
        let _one = crate::recordings::run::test_serial();
        crate::recordings::run::test_drain();
        let dir = temp("stop");
        let now = crate::link::now_ms();
        let t0 = now + 3_600_000;
        let shared = vec![
            json!(["pr", "p2", { "name": "Ann" }]),
            json!(["rec", "rule|r1", serde_json::to_value(Rule { id: "r1".into(), kind: Kind::Once, title: "Show".into(), source: "p1".into(), stream: "s1".into(), at: t0, end: t0 + 3_600_000, by: who("Sam"), ..Default::default() }).unwrap()]),
            json!(["rec", "job|j1", job("j1", "Show", t0, t0 + 3_600_000, "p1", "s1")]),
        ];
        let core = core_at(&dir, true, shared, None);
        core.link.set_profile("p2");
        let spoof = json!({ "by": { "device": "evil", "name": "Mallory", "profile": "x" } });
        let (spoof_code, spoof_v) = call(&core, &["j1", "stop"], &Query::new(), Some(&spoof.to_string()));
        let (code, v) = call(&core, &["j1", "stop"], &Query::new(), Some("{}"));
        let (missing_code, missing_v) = call(&core, &["missing", "stop"], &Query::new(), Some("{}"));
        let end = Instant::now() + Duration::from_secs(5);
        let mut acted = false;
        while Instant::now() < end {
            let rec = rec_map(&core);
            if rec.iter().any(|(k, value)| k.starts_with("act|") && value["job"] == "j1" && value["action"] == "stop") {
                acted = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let keys: Vec<String> = rec_map(&core).into_keys().filter(|k| k.starts_with("act|") || k.starts_with("done|") || k.as_str() == "rule|r1" || k.as_str() == "job|j1").collect();
        for key in keys {
            core.link.keep("rec", &key, None);
        }
        let end = Instant::now() + Duration::from_secs(5);
        while crate::recordings::run::test_running() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        let stopped = !crate::recordings::run::test_running();
        crate::recordings::run::test_drain();
        assert_eq!(spoof_code, 400);
        assert!(!spoof_v.to_string().contains("Mallory"));
        assert_eq!(code, 200);
        assert_eq!(v["accepted"].as_bool(), Some(true));
        assert_eq!(v["action"].as_str(), Some("stop"));
        assert_eq!(v["by"]["device"].as_str(), Some("device-1"));
        assert_eq!(v["by"]["profile"].as_str(), Some("p2"));
        assert_eq!(v["by"]["name"].as_str(), Some(core.link.name().as_str()));
        assert!(acted, "the runner never applied the stop and recorded who did it");
        assert!(stopped, "the runner did not rest after the stop");
        assert_eq!(missing_code, 404);
        assert!(missing_v["error"].is_string());
        let _ = std::fs::remove_dir_all(&dir);
    }

    const CLIENT_PATIENCE: Duration = Duration::from_secs(10);
    const CLIENT_POLL: Duration = Duration::from_millis(200);

    /// Sends one raw request and reads until the server closes the connection. One deadline covers the whole
    /// exchange, so a stalled server fails the client instead of spinning on read timeouts; `seen` runs on each piece.
    fn ask_http(port: u16, request: &str, budget: Duration, mut seen: impl FnMut(&[u8])) -> std::io::Result<Vec<u8>> {
        let until = Instant::now() + budget;
        let expired = || std::io::Error::new(std::io::ErrorKind::TimedOut, format!("the response did not finish within {budget:?}"));
        let left = || until.saturating_duration_since(Instant::now());
        let first = left();
        if first.is_zero() {
            return Err(expired());
        }
        let addr = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, port));
        let mut c = std::net::TcpStream::connect_timeout(&addr, first)?;
        let left_write = left();
        if left_write.is_zero() {
            return Err(expired());
        }
        c.set_write_timeout(Some(left_write))?;
        c.write_all(request.as_bytes())?;
        let mut all = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let wait = left();
            if wait.is_zero() {
                return Err(expired());
            }
            c.set_read_timeout(Some(wait.min(CLIENT_POLL).max(Duration::from_millis(1))))?;
            match c.read(&mut buf) {
                Ok(0) => return Ok(all),
                Ok(n) => {
                    all.extend_from_slice(&buf[..n]);
                    seen(&all);
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
                Err(e) => return Err(e),
            }
        }
    }

    fn ask_file(core: &Arc<Core>, id: &str, range: Option<&str>) -> (String, Vec<u8>) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let id2 = id.to_string();
        let range = range.map(str::to_string);
        let client = std::thread::spawn(move || {
            let range = range.map(|r| format!("Range: {r}\r\n")).unwrap_or_default();
            let req = format!("GET /api/recordings/file/{id2} HTTP/1.1\r\nHost: x\r\n{range}Connection: close\r\n\r\n");
            ask_http(port, &req, CLIENT_PATIENCE, |_| {}).unwrap()
        });
        let request = server.recv().unwrap();
        file(core, request, id, &Query::new());
        let all = client.join().unwrap();
        let at = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (String::from_utf8(all[..at].to_vec()).unwrap(), all[at + 4..].to_vec())
    }

    fn ask_media(core: &Arc<Core>, id: &str, name: &str, range: Option<&str>) -> (String, Vec<u8>) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let path = format!("/s/{}/media/{id}/{name}", core.link.access_secret());
        let range = range.map(str::to_string);
        let client = std::thread::spawn(move || {
            let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            let range = range.map(|r| format!("Range: {r}\r\n")).unwrap_or_default();
            write!(c, "GET {path} HTTP/1.1\r\nHost: x\r\n{range}Connection: close\r\n\r\n").unwrap();
            let mut all = Vec::new();
            c.read_to_end(&mut all).unwrap();
            all
        });
        let request = server.recv().unwrap();
        core.handle(request, false);
        let all = client.join().unwrap();
        let at = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (String::from_utf8(all[..at].to_vec()).unwrap(), all[at + 4..].to_vec())
    }

    fn own_file(core: &Core, folder: &Path, rel: &str) -> String {
        let root = remember_root(core, folder);
        let id = file_id_at(&folder.join(rel)).expect("a regular recorded file");
        remember_owned(core, &root, rel, &id);
        root
    }

    fn done_record(id: &str, file: &str, bytes: u64, at: i64) -> Value {
        serde_json::to_value(Finished {
            job: id.into(), title: "Show".into(), at, end: at + 3_600_000, device: "device-1".into(),
            state: crate::recordings::State::Whole, by: who("Sam"), bytes,
            parts: vec![Part { job: id.into(), index: 1, device: "device-1".into(), epoch: 1, root: String::new(), file: file.into(), bytes, started: at, ended: at + 3_600_000, state: crate::recordings::run::PartState::Whole, why: None }],
            ..Default::default()
        }).unwrap()
    }

    #[test]
    fn a_finished_recording_plays_with_byte_ranges_and_no_path_is_echoed() {
        let dir = temp("range");
        let now = crate::link::now_ms();
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let bytes: Vec<u8> = (0..100u8).collect();
        std::fs::write(folder.join("Show.ts"), &bytes).unwrap();
        let core = core_at(&dir, true, vec![json!(["rec", "done|d1", done_record("d1", "Show.ts", 100, now - 3_600_000)])], None);
        let (head, body) = ask_file(&core, "d1", Some("bytes=10-19"));
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert!(head.contains("Content-Range: bytes 10-19/100"), "{head}");
        assert_eq!(body, bytes[10..20].to_vec());
        assert!(!head.contains(dir.to_str().unwrap()) && !head.contains("Show.ts"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_finished_recording_file_reads_the_active_marker_once() {
        let dir = temp("range-once");
        let now = crate::link::now_ms();
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let bytes: Vec<u8> = (0..100u8).collect();
        std::fs::write(folder.join("Show.ts"), &bytes).unwrap();
        let core = core_at(&dir, true, vec![json!(["rec", "done|d1", done_record("d1", "Show.ts", 100, now - 3_600_000)])], None);
        ACTIVE_READS.with(|c| c.set(0));
        let (head, body) = ask_file(&core, "d1", Some("bytes=10-19"));
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert_eq!(body, bytes[10..20].to_vec());
        assert_eq!(ACTIVE_READS.with(|c| c.get()), 1, "the recording file route read the active marker more than once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_recording_being_written_streams_past_its_first_end_and_waits_for_more() {
        let dir = temp("grow");
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("grow.ts");
        std::fs::write(&path, vec![0x47u8; 188 * 2]).unwrap();
        let job_id = format!("grow-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let ap = dir.join("active.json");
        let _ = std::fs::create_dir_all(ap.parent().unwrap());
        let old = std::fs::read_to_string(&ap).unwrap_or_default();
        let entry = json!({ "job": job_id, "folder": folder.to_string_lossy(), "name": "grow", "started": crate::link::now_ms() });
        crate::link::write_kept(&ap, &serde_json::to_string(&vec![entry]).unwrap()).unwrap();
        let core = core_at(&dir, false, vec![], None);
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel::<u8>();
        let path2 = path.clone();
        let job2 = job_id.clone();
        let client = std::thread::spawn(move || {
            let extra: Vec<u8> = std::iter::once(0x47u8).chain(std::iter::repeat(0xABu8).take(187)).collect();
            let mut told_head = false;
            let mut told_more = false;
            let req = format!("GET /api/recordings/file/{job2} HTTP/1.1\r\nHost: x\r\nRange: bytes=0-\r\nConnection: close\r\n\r\n");
            ask_http(port, &req, CLIENT_PATIENCE, |all| {
                if !told_head && all.windows(4).any(|w| w == b"\r\n\r\n") {
                    told_head = true;
                    let _ = tx.send(1);
                }
                if told_head && !told_more && all.windows(extra.len()).any(|w| w == extra.as_slice()) {
                    told_more = true;
                    let _ = tx.send(2);
                }
            }).unwrap()
        });
        let request = server.recv().unwrap();
        file(&core, request, &job_id, &Query::new());
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).ok(), Some(1), "headers did not arrive");
        let mut extra = vec![0x47u8; 188];
        for b in extra.iter_mut().skip(1) { *b = 0xAB; }
        {
            let mut f = std::fs::OpenOptions::new().append(true).open(&path2).unwrap();
            f.write_all(&extra).unwrap();
        }
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).ok(), Some(2), "the grown bytes did not stream");
        if old.is_empty() {
            let _ = std::fs::remove_file(&ap);
        } else {
            let _ = crate::link::write_kept(&ap, &old);
        }
        let all = client.join().unwrap();
        let head_end = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&all[..head_end]);
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert!(all.windows(extra.len()).any(|w| w == extra.as_slice()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_growing_suffix_range_is_only_the_bytes_already_written() {
        assert_eq!(super::growth(Some("bytes=-500"), 10_000), Growth::Bytes { start: 9_500, count: 500 });
        assert_eq!(super::growth(Some("bytes=-500"), 100), Growth::Bytes { start: 0, count: 100 });
        assert!(matches!(super::growth(Some("bytes=-500"), 0), Growth::Outside));
        assert!(matches!(super::growth(Some("bytes=-0"), 100), Growth::Outside));
        assert!(matches!(super::growth(Some("bytes=0-"), 100), Growth::Bytes { start: 0, count: u64::MAX }));
        assert_eq!(super::growth(Some("bytes=0-999"), 100), Growth::Bytes { start: 0, count: 1_000 });
    }

    #[test]
    fn a_growing_finite_range_uses_chunked_framing_and_ends_at_eof() {
        let dir = temp("grow-finite");
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("grow.ts");
        std::fs::write(&path, vec![0x47u8; 188]).unwrap();
        let job_id = format!("growf-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let ap = dir.join("active.json");
        let _ = std::fs::create_dir_all(ap.parent().unwrap());
        let old = std::fs::read_to_string(&ap).unwrap_or_default();
        let entry = json!({ "job": job_id, "folder": folder.to_string_lossy(), "name": "grow", "started": crate::link::now_ms() });
        crate::link::write_kept(&ap, &serde_json::to_string(&vec![entry]).unwrap()).unwrap();
        let core = core_at(&dir, false, vec![], None);
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel::<u8>();
        let job2 = job_id.clone();
        let client = std::thread::spawn(move || {
            let mut told_head = false;
            let req = format!("GET /api/recordings/file/{job2} HTTP/1.1\r\nHost: x\r\nRange: bytes=0-999\r\nConnection: close\r\n\r\n");
            ask_http(port, &req, CLIENT_PATIENCE, |all| {
                if !told_head && all.windows(4).any(|w| w == b"\r\n\r\n") {
                    told_head = true;
                    let _ = tx.send(1);
                }
            }).unwrap()
        });
        let request = server.recv().unwrap();
        file(&core, request, &job_id, &Query::new());
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).ok(), Some(1), "headers did not arrive while the job was active");
        // End the job only after the response has started, so its marker is still there when the route looks it up.
        crate::link::write_kept(&ap, "[]").unwrap();
        let all = client.join().unwrap();
        if old.is_empty() {
            let _ = std::fs::remove_file(&ap);
        } else {
            let _ = crate::link::write_kept(&ap, &old);
        }
        let at = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&all[..at]);
        let body = &all[at + 4..];
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert!(!head.contains("Content-Length"), "a growing response has no fixed length: {head}");
        assert!(head.contains("Transfer-Encoding: chunked"), "{head}");
        assert!(body.ends_with(b"0\r\n\r\n"), "the chunked response ends cleanly at EOF");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_an_old_done_record_from_another_device_keeps_it_shared() {
        let dir = temp("done-old-foreign");
        let now = crate::link::now_ms();
        let old = serde_json::to_value(Done {
            job: "d1".into(), title: "Show".into(), episode: None, at: now - 7_200_000, end: now - 3_600_000,
            device: "phone".into(), file: "Show.ts".into(), bytes: 50, state: crate::recordings::State::Whole,
            why: None, by: who("Sam"),
        }).unwrap();
        let shared = vec![
            json!(["rec", "job|d1", job("d1", "Show", now - 7_200_000, now - 3_600_000, "p1", "s1")]),
            json!(["rec", "done|d1", old]),
        ];
        let core = core_at(&dir, true, shared, None);
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 501, "{v}");
        assert!(v["error"].as_str().is_some(), "{v}");
        assert!(core.link.shared("rec", "done|d1").is_some(), "the shared finished record stays for its device");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_suffix_range_on_a_growing_recording_starts_at_its_last_bytes_and_names_no_total() {
        let dir = temp("grow-suffix");
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("grow.ts");
        let data: Vec<u8> = (0..400u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &data).unwrap();
        let job_id = format!("grow-suffix-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let ap = dir.join("active.json");
        let _ = std::fs::create_dir_all(ap.parent().unwrap());
        let old = std::fs::read_to_string(&ap).unwrap_or_default();
        let entry = json!({ "job": job_id, "folder": folder.to_string_lossy(), "name": "grow", "started": crate::link::now_ms() });
        crate::link::write_kept(&ap, &serde_json::to_string(&vec![entry]).unwrap()).unwrap();
        let core = core_at(&dir, false, vec![], None);
        let (head, body) = ask_file(&core, &job_id, Some("bytes=-100"));
        if old.is_empty() {
            let _ = std::fs::remove_file(&ap);
        } else {
            let _ = crate::link::write_kept(&ap, &old);
        }
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert!(head.contains("Content-Range: bytes 300-399/*"), "{head}");
        assert!(!head.contains(&u64::MAX.to_string()), "{head}");
        assert!(body.windows(100).any(|w| w == &data[300..400]), "the suffix did not start at the current end");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_growing_recording_sends_its_headers_before_any_media_arrives() {
        let dir = temp("grow-empty");
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("grow.ts");
        std::fs::write(&path, Vec::<u8>::new()).unwrap();
        let job_id = format!("grow-empty-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let ap = dir.join("active.json");
        let _ = std::fs::create_dir_all(ap.parent().unwrap());
        let old = std::fs::read_to_string(&ap).unwrap_or_default();
        let entry = json!({ "job": job_id, "folder": folder.to_string_lossy(), "name": "grow", "started": crate::link::now_ms() });
        crate::link::write_kept(&ap, &serde_json::to_string(&vec![entry]).unwrap()).unwrap();
        let core = core_at(&dir, false, vec![], None);
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel::<u8>();
        let job2 = job_id.clone();
        let client = std::thread::spawn(move || {
            let extra: Vec<u8> = std::iter::once(0x47u8).chain(std::iter::repeat(0xABu8).take(187)).collect();
            let mut told_head = false;
            let mut told_more = false;
            let req = format!("GET /api/recordings/file/{job2} HTTP/1.1\r\nHost: x\r\nRange: bytes=0-\r\nConnection: close\r\n\r\n");
            ask_http(port, &req, CLIENT_PATIENCE, |all| {
                if !told_head && all.windows(4).any(|w| w == b"\r\n\r\n") {
                    told_head = true;
                    let _ = tx.send(1);
                }
                if told_head && !told_more && all.windows(extra.len()).any(|w| w == extra.as_slice()) {
                    told_more = true;
                    let _ = tx.send(2);
                }
            }).unwrap()
        });
        let request = server.recv().unwrap();
        file(&core, request, &job_id, &Query::new());
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).ok(), Some(1), "headers waited for media");
        let extra: Vec<u8> = std::iter::once(0x47u8).chain(std::iter::repeat(0xABu8).take(187)).collect();
        {
            let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
            f.write_all(&extra).unwrap();
        }
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).ok(), Some(2), "the first packets did not arrive");
        if old.is_empty() {
            let _ = std::fs::remove_file(&ap);
        } else {
            let _ = crate::link::write_kept(&ap, &old);
        }
        let all = client.join().unwrap();
        assert!(all.windows(extra.len()).any(|w| w == extra.as_slice()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_growing_reader_stops_when_its_job_leaves_the_active_marker() {
        let dir = temp("grow-reader");
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("grow.ts");
        std::fs::write(&path, vec![0x47u8; 188]).unwrap();
        let job_id = format!("grow-reader-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let ap = dir.join("active.json");
        let _ = std::fs::create_dir_all(ap.parent().unwrap());
        let old = std::fs::read_to_string(&ap).unwrap_or_default();
        let entry = json!({ "job": job_id, "folder": folder.to_string_lossy(), "name": "grow", "started": crate::link::now_ms() });
        crate::link::write_kept(&ap, &serde_json::to_string(&vec![entry]).unwrap()).unwrap();
        let mut reader = Growing::open(&path, 0, &job_id, &dir.join("active.json")).unwrap();
        let mut buf = [0u8; 256];
        assert_eq!(reader.read(&mut buf).unwrap(), 188);
        let (tx, rx) = std::sync::mpsc::channel();
        let poll = std::thread::spawn(move || {
            let mut one = [0u8; 1];
            let r = reader.read(&mut one);
            let _ = tx.send(r);
        });
        let waited = rx.recv_timeout(Duration::from_millis(150));
        if old.is_empty() {
            let _ = std::fs::remove_file(&ap);
        } else {
            let _ = crate::link::write_kept(&ap, &old);
        }
        let got = rx.recv_timeout(Duration::from_secs(5));
        let ended = matches!(&got, Ok(Ok(0)));
        if ended {
            let _ = poll.join();
        }
        assert!(waited.is_err(), "the reader returned while the job was still active");
        assert!(ended, "the reader did not end when the job left active.json: {got:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_done_recording_can_be_removed_without_a_planned_job() {
        let dir = temp("done-only");
        let now = crate::link::now_ms();
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("Show.ts");
        std::fs::write(&file, vec![0x47u8; 50]).unwrap();
        let shared = vec![
            json!(["rec", "done|d1", done_record("d1", "Show.ts", 50, now - 7_200_000)]),
            json!(["rec", "lease|d1", { "job": "d1", "holder": "device-1", "epoch": 1, "until": now + 3_600_000 }]),
        ];
        let core = core_at(&dir, true, shared, None);
        own_file(&core, &folder, "Show.ts");
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["removed"].as_u64(), Some(1));
        assert!(v["done"].is_null());
        assert!(core.link.shared("rec", "lease|d1").is_none(), "the stale lease stayed after removing");
        assert!(!file.exists(), "the file was kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_older_done_record_still_plays_and_can_only_be_forgotten() {
        let dir = temp("done-old");
        let now = crate::link::now_ms();
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let bytes: Vec<u8> = (0..50u8).collect();
        let file = folder.join("Show.ts");
        std::fs::write(&file, &bytes).unwrap();
        let old = serde_json::to_value(Done {
            job: "d1".into(), title: "Show".into(), episode: None, at: now - 7_200_000, end: now - 3_600_000,
            device: "device-1".into(), file: "Show.ts".into(), bytes: 50, state: crate::recordings::State::Whole,
            why: None, by: who("Sam"),
        }).unwrap();
        let shared = vec![
            json!(["rec", "job|d1", job("d1", "Show", now - 7_200_000, now - 3_600_000, "p1", "s1")]),
            json!(["rec", "done|d1", old]),
        ];
        let core = core_at(&dir, true, shared, None);
        core.keep_downloads();
        let list = core.media.as_ref().unwrap().list();
        assert!(list["files"].as_array().is_some_and(|fs| fs.iter().any(|f| f["filename"] == "Show.ts")), "legacy recording not in the library: {list}");
        let (head, body) = ask_file(&core, "d1", None);
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert_eq!(body, bytes);
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 409, "an old record without an original location deleted a file: {v}");
        assert!(file.exists() && core.link.shared("rec", "done|d1").is_some());
        let (code, v) = call(&core, &["d1", "forget"], &Query::new(), Some("{}"));
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["forgotten"].as_u64(), Some(1));
        assert!(v["done"].is_null());
        assert!(file.exists(), "forgetting deleted the file");
        assert!(core.link.shared("rec", "done|d1").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_finished_recording_is_an_own_file_in_the_media_library_and_remove_deletes_only_that_file() {
        let dir = temp("own");
        let now = crate::link::now_ms();
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("Show.ts");
        std::fs::write(&file, vec![0x47u8; 376]).unwrap();
        let shared = vec![
            json!(["rec", "job|d1", job("d1", "Show", now - 7_200_000, now - 3_600_000, "p1", "s1")]),
            json!(["rec", "done|d1", done_record("d1", "Show.ts", 376, now - 7_200_000)]),
        ];
        let core = core_at(&dir, true, shared, None);
        own_file(&core, &folder, "Show.ts");
        core.keep_downloads();
        let list = core.media.as_ref().unwrap().list();
        let found = list["files"].as_array().is_some_and(|fs| fs.iter().any(|f| f["filename"] == "Show.ts"));
        assert!(found, "recording not in the library: {list}");
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["removed"].as_u64(), Some(1));
        assert!(v["done"].is_null());
        assert!(!file.exists(), "the file was kept");
        let text = v.to_string();
        assert!(!text.contains("Show.ts") && !text.contains(dir.to_str().unwrap()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_cores_keep_their_own_active_markers() {
        let dir1 = temp("own-one");
        let dir2 = temp("own-two");
        let mut bodies = Vec::new();
        for (dir, tag, byte) in [(&dir1, "one", 0x11u8), (&dir2, "two", 0x22u8)] {
            let folder = dir.join("library");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("grow.ts"), vec![byte; 188]).unwrap();
            let job = format!("grow-own-{tag}-{}", std::process::id());
            let entry = json!({ "job": job, "folder": folder.to_string_lossy(), "name": "grow", "started": crate::link::now_ms() });
            crate::link::write_kept(&dir.join("active.json"), &serde_json::to_string(&vec![entry]).unwrap()).unwrap();
            let core = core_at(dir, false, vec![], None);
            let (head, body) = ask_file(&core, &job, Some("bytes=0-187"));
            assert!(head.starts_with("HTTP/1.1 206"), "{head}");
            bodies.push(body);
        }
        assert!(bodies[0].windows(188).any(|w| w.iter().all(|b| *b == 0x11)), "the first core served another core's marker");
        assert!(bodies[1].windows(188).any(|w| w.iter().all(|b| *b == 0x22)), "the second core served another core's marker");
        let _ = std::fs::remove_dir_all(&dir1);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn an_active_marker_in_the_old_place_is_read_once_and_moved() {
        let dir = temp("old-marker");
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let data: Vec<u8> = (0..300u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(folder.join("grow.ts"), &data).unwrap();
        let job = format!("grow-old-{}", std::process::id());
        let old = dir.join("recordings").join("active.json");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        let entry = json!({ "job": job, "folder": folder.to_string_lossy(), "name": "grow", "started": crate::link::now_ms() });
        crate::link::write_kept(&old, &serde_json::to_string(&vec![entry]).unwrap()).unwrap();
        let core = core_at(&dir, false, vec![], None);
        let (head, body) = ask_file(&core, &job, Some("bytes=-100"));
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert!(body.windows(100).any(|w| w == &data[200..]), "the old marker's bytes did not stream");
        assert!(!old.exists(), "the old marker was left to be read again");
        assert!(dir.join("active.json").exists(), "the old marker was not taken over by this core");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stalled_response_client_gives_up_at_its_overall_deadline() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || listener.accept().unwrap().0);
        let (tx, rx) = std::sync::mpsc::channel();
        let client = std::thread::spawn(move || {
            let started = Instant::now();
            let outcome = ask_http(port, "GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n", Duration::from_millis(150), |_| {});
            let _ = tx.send((started.elapsed(), outcome.map_err(|e| (e.kind(), e.to_string()))));
        });
        let got = rx.recv_timeout(Duration::from_secs(3)).expect("the client did not give up at its deadline");
        let _held = server.join().unwrap();
        client.join().unwrap();
        let (took, outcome) = got;
        let (kind, message) = outcome.unwrap_err();
        assert_eq!(kind, std::io::ErrorKind::TimedOut, "{message}");
        assert!(message.contains("150ms"), "{message}");
        assert!(took >= Duration::from_millis(150), "gave up before its deadline: {took:?}");
        assert!(took < Duration::from_secs(3), "did not give up promptly: {took:?}");
    }

    #[test]
    fn a_reset_response_client_fails_at_once_instead_of_retrying_read_errors() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut one = [0u8; 1];
            let _ = s.read(&mut one);
            std::thread::sleep(Duration::from_millis(20));
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let client = std::thread::spawn(move || {
            let started = Instant::now();
            let outcome = ask_http(port, "GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n", Duration::from_secs(5), |_| {});
            let _ = tx.send((started.elapsed(), outcome.map_err(|e| (e.kind(), e.to_string()))));
        });
        let got = rx.recv_timeout(Duration::from_secs(2)).expect("the client retried a reset connection");
        server.join().unwrap();
        client.join().unwrap();
        let (took, outcome) = got;
        let (kind, message) = outcome.unwrap_err();
        assert_ne!(kind, std::io::ErrorKind::TimedOut, "{message}");
        assert!(took < Duration::from_secs(2), "the client waited instead of failing: {took:?}");
    }

    #[test]
    fn a_growing_reader_leaves_a_damaged_active_marker_for_the_recorder() {
        let dir = temp("grow-bad-marker");
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("grow.ts");
        std::fs::write(&path, vec![0x47u8; 188]).unwrap();
        let job_id = format!("grow-bad-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let ap = dir.join("active.json");
        let _ = std::fs::create_dir_all(ap.parent().unwrap());
        let old = std::fs::read_to_string(&ap).unwrap_or_default();
        std::fs::write(&ap, b"{broken").unwrap();
        let mut reader = Growing::open(&path, 0, &job_id, &dir.join("active.json")).unwrap();
        let mut buf = [0u8; 256];
        assert_eq!(reader.read(&mut buf).unwrap(), 188);
        assert_eq!(reader.read(&mut buf).unwrap(), 0, "the damaged marker ended the stream");
        let kept = std::fs::read(&ap).ok();
        let mut bad = ap.as_os_str().to_owned();
        bad.push(".bad");
        let _ = std::fs::remove_file(PathBuf::from(bad));
        if old.is_empty() {
            let _ = std::fs::remove_file(&ap);
        } else {
            let _ = crate::link::write_kept(&ap, &old);
        }
        assert_eq!(kept.as_deref(), Some(&b"{broken"[..]), "the reader renamed or changed the damaged marker");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_media_request_for_a_growing_recording_reads_its_marker_once() {
        let dir = temp("media-growing-once");
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("grow.ts");
        std::fs::write(&path, vec![0x47u8; 188]).unwrap();
        std::fs::create_dir_all(dir.join("media")).unwrap();
        let media = json!({ "files": [{ "id": "m1", "path": path.to_string_lossy().to_string() }] });
        std::fs::write(dir.join("media/media.json"), media.to_string()).unwrap();
        let job = format!("grow-media-{}", std::process::id());
        let entry = json!({ "job": job, "folder": folder.to_string_lossy(), "name": "grow", "started": crate::link::now_ms() });
        crate::link::write_kept(&dir.join("active.json"), &serde_json::to_string(&vec![entry]).unwrap()).unwrap();
        let core = core_at(&dir, false, vec![], None);
        ACTIVE_READS.with(|c| c.set(0));
        let (head, body) = ask_media(&core, "m1", "grow.ts", Some("bytes=0-187"));
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert!(head.contains("Content-Range: bytes 0-187/*"), "served as a growing recording: {head}");
        assert!(body.windows(188).any(|w| w.iter().all(|&b| b == 0x47)), "the growing bytes were served");
        assert_eq!(ACTIVE_READS.with(|c| c.get()), 1, "the media route read the recording marker per step instead of once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn routes_leave_a_damaged_active_marker_for_the_recorder() {
        let dir = temp("routes-bad-marker");
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("grow.ts"), vec![0x47u8; 188]).unwrap();
        let ap = dir.join("active.json");
        std::fs::write(&ap, b"{broken").unwrap();
        let core = core_at(&dir, false, vec![], None);
        let (code, _) = call(&core, &[], &Query::new(), None);
        assert_eq!(code, 200);
        let (head, _) = ask_file(&core, "grow-bad", None);
        assert!(head.starts_with("HTTP/1.1 404"), "{head}");
        let mut bad = ap.as_os_str().to_owned();
        bad.push(".bad");
        assert!(!PathBuf::from(bad).exists(), "a route kept a .bad copy of the damaged marker");
        assert_eq!(std::fs::read(&ap).ok().as_deref(), Some(&b"{broken"[..]), "a route renamed or changed the damaged marker");
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn a_read_cannot_remove_a_recording_and_bad_action_bodies_change_nothing() {
        let dir = temp("read-remove");
        let now = crate::link::now_ms();
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("Show.ts");
        std::fs::write(&file, vec![0x47u8; 188]).unwrap();
        let shared = vec![
            json!(["rec", "job|d1", job("d1", "Show", now - 7_200_000, now - 3_600_000, "p1", "s1")]),
            json!(["rec", "done|d1", done_record("d1", "Show.ts", 188, now - 7_200_000)]),
        ];
        let core = core_at(&dir, true, shared, None);
        own_file(&core, &folder, "Show.ts");
        let (code, _) = call(&core, &["d1", "remove"], &Query::new(), None);
        assert_eq!(code, 405, "a GET reached the remove action");
        let (code, _) = call(&core, &["d1", "remove"], &Query::new(), Some(""));
        assert_eq!(code, 400, "an empty body reached the remove action");
        let (code, _) = call(&core, &["d1", "remove"], &Query::new(), Some("{bad"));
        assert_eq!(code, 400);
        assert!(file.exists() && core.link.shared("rec", "done|d1").is_some(), "a rejected action changed state");
        let (code, v) = core.api.handle_method(&core, &tiny_http::Method::Get, &["integrations", "trakt", "disconnect"], &Query::new(), None).unwrap();
        assert_eq!(code, 405, "{v}");
        let (code, _) = core.api.handle_method(&core, &tiny_http::Method::Post, &["integrations", "trakt", "disconnect"], &Query::new(), Some(&b"not-json"[..])).unwrap();
        assert_eq!(code, 400);
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 200, "{v}");
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_moved_folder_deletes_the_recorded_root_not_a_same_named_file_there() {
        let dir = temp("moved-root");
        let now = crate::link::now_ms();
        let old = dir.join("old-library");
        let new = dir.join("library");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        let old_file = old.join("Show.ts");
        let new_file = new.join("Show.ts");
        std::fs::write(&old_file, vec![0x47u8; 188]).unwrap();
        std::fs::write(&new_file, vec![0x47u8; 376]).unwrap();
        let root = root_id(&old);
        let part = Part { job: "d1".into(), index: 1, device: "device-1".into(), epoch: 1, root: root.clone(), file: "Show.ts".into(), bytes: 188, started: now - 7_200_000, ended: now - 3_600_000, state: crate::recordings::run::PartState::Whole, why: None };
        let done = serde_json::to_value(Finished { job: "d1".into(), title: "Show".into(), at: now - 7_200_000, end: now - 3_600_000, device: "device-1".into(), state: crate::recordings::State::Whole, parts: vec![part], bytes: 188, ..Default::default() }).unwrap();
        let core = core_at(&dir, true, vec![json!(["rec", "done|d1", done])], None);
        own_file(&core, &old, "Show.ts");
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 200, "{v}");
        assert!(!old_file.exists(), "the recording's own old file stayed");
        assert!(new_file.exists(), "a same-named file in the new folder was deleted");
        assert!(core.link.shared("rec", "done|d1").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unconfirmed_root_keeps_the_record_and_its_file() {
        let dir = temp("unknown-root");
        let now = crate::link::now_ms();
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("Show.ts");
        std::fs::write(&file, vec![0x47u8; 188]).unwrap();
        let part = Part { job: "d1".into(), index: 1, device: "device-1".into(), epoch: 1, root: "rootmissing".into(), file: "Show.ts".into(), bytes: 188, started: now - 7_200_000, ended: now - 3_600_000, state: crate::recordings::run::PartState::Whole, why: None };
        let done = serde_json::to_value(Finished { job: "d1".into(), title: "Show".into(), at: now - 7_200_000, end: now - 3_600_000, device: "device-1".into(), state: crate::recordings::State::Whole, parts: vec![part], bytes: 188, ..Default::default() }).unwrap();
        let core = core_at(&dir, true, vec![json!(["rec", "done|d1", done])], None);
        let (code, _) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 409);
        assert!(file.exists() && core.link.shared("rec", "done|d1").is_some(), "an unconfirmed removal discarded the record or file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_a_recording_while_it_is_read_keeps_it_for_the_player() {
        let dir = temp("being-played");
        let now = crate::link::now_ms();
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("Show.ts");
        std::fs::write(&file, vec![0x47u8; 188]).unwrap();
        let shared = vec![json!(["rec", "done|d1", done_record("d1", "Show.ts", 188, now - 7_200_000)])];
        let core = core_at(&dir, true, shared, None);
        own_file(&core, &folder, "Show.ts");
        let reading = Served::open(&file).unwrap();
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 409, "{v}");
        assert!(file.exists() && core.link.shared("rec", "done|d1").is_some(), "an in-use recording was removed");
        drop(reading);
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 200, "{v}");
        assert!(!file.exists() && core.link.shared("rec", "done|d1").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mixed_device_recording_removes_local_parts_and_keeps_the_remote_ones() {
        let dir = temp("mixed-devices");
        let now = crate::link::now_ms();
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let local = folder.join("here.ts");
        std::fs::write(&local, vec![0x47u8; 188]).unwrap();
        let parts = vec![
            Part { job: "d1".into(), index: 1, device: "device-1".into(), epoch: 1, root: String::new(), file: "here.ts".into(), bytes: 188, started: now - 7_200_000, ended: now - 3_600_000, state: crate::recordings::run::PartState::Whole, why: None },
            Part { job: "d1".into(), index: 2, device: "phone".into(), epoch: 2, root: String::new(), file: "there.ts".into(), bytes: 376, started: now - 3_600_000, ended: now - 1_800_000, state: crate::recordings::run::PartState::Whole, why: None },
        ];
        let done = serde_json::to_value(Finished { job: "d1".into(), title: "Show".into(), at: now - 7_200_000, end: now - 1_800_000, device: "device-1".into(), state: crate::recordings::State::Whole, parts, bytes: 564, ..Default::default() }).unwrap();
        let core = core_at(&dir, true, vec![json!(["rec", "done|d1", done])], None);
        own_file(&core, &folder, "here.ts");
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["removed"].as_u64(), Some(1));
        assert!(!local.exists(), "the local part stayed");
        let row = v["done"].clone();
        assert_eq!(row["parts"].as_array().map(Vec::len), Some(1), "{row}");
        assert_eq!(row["parts"][0]["device"].as_str(), Some("phone"));
        assert_eq!(row["bytes"].as_u64(), Some(376));
        assert!(core.link.shared("rec", "done|d1").is_some(), "the remote part was dropped from the record");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_old_record_whose_file_is_missing_or_differs_keeps_its_record_and_other_file() {
        let dir = temp("old-identity");
        let now = crate::link::now_ms();
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let same_name = folder.join("Show.ts");
        std::fs::write(&same_name, vec![0x47u8; 188]).unwrap();
        let old = serde_json::to_value(Done {
            job: "d1".into(), title: "Show".into(), episode: None, at: now - 7_200_000, end: now - 3_600_000,
            device: "device-1".into(), file: "Show.ts".into(), bytes: 376, state: crate::recordings::State::Whole,
            why: None, by: who("Sam"),
        }).unwrap();
        let shared = vec![json!(["rec", "done|d1", old])];
        let core = core_at(&dir, true, shared, None);
        let (code, _) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 409, "a same-named file of another size was treated as the recording");
        assert!(same_name.exists() && core.link.shared("rec", "done|d1").is_some());
        std::fs::remove_file(&same_name).unwrap();
        let (code, _) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 409, "a missing file discarded the record");
        assert!(core.link.shared("rec", "done|d1").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_active_marker_with_an_empty_file_list_serves_no_unrelated_prefix_file() {
        let dir = temp("empty-files");
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let unrelated = folder.join("Show.ts");
        std::fs::write(&unrelated, vec![0x47u8; 188]).unwrap();
        let job_id = format!("empty-files-{}", std::process::id());
        let entry = json!({ "job": job_id, "folder": folder.to_string_lossy(), "name": "Show", "started": crate::link::now_ms(), "files": [] });
        let core = core_at(&dir, false, vec![], None);
        let ap = active_path(&core);
        let _ = std::fs::create_dir_all(ap.parent().unwrap());
        let _ = crate::link::write_kept(&ap, &serde_json::to_string(&vec![entry]).unwrap());
        let (head, _) = ask_file(&core, &job_id, None);
        assert!(head.starts_with("HTTP/1.1 404"), "an unrelated prefix file was served for a new capture: {head}");
        let legacy = json!({ "job": job_id, "folder": folder.to_string_lossy(), "name": "Show", "started": crate::link::now_ms() });
        let _ = crate::link::write_kept(&ap, &serde_json::to_string(&vec![legacy]).unwrap());
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel::<u8>();
        let job2 = job_id.clone();
        let client = std::thread::spawn(move || {
            let mut told_head = false;
            let req = format!("GET /api/recordings/file/{job2} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
            ask_http(port, &req, CLIENT_PATIENCE, |all| {
                if !told_head && all.windows(4).any(|w| w == b"\r\n\r\n") {
                    told_head = true;
                    let _ = tx.send(1);
                }
            }).unwrap()
        });
        let request = server.recv().unwrap();
        file(&core, request, &job_id, &Query::new());
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).ok(), Some(1), "a legacy marker's headers did not arrive");
        // The capture is still running, so the response stays open until its marker goes: end it before joining.
        let _ = crate::link::write_kept(&ap, "[]");
        let all = client.join().unwrap();
        let at = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&all[..at]);
        let body = &all[at + 4..];
        assert!(head.starts_with("HTTP/1.1 200"), "a legacy marker no longer serves its prefix file: {head}");
        assert!(head.contains("Transfer-Encoding: chunked"), "a growing legacy response must be chunked: {head}");
        assert!(body.windows(188).any(|w| w.iter().all(|&b| b == 0x47)), "a legacy marker's prefix file did not stream: {body:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_a_recording_while_the_library_serves_it_keeps_it_for_the_player() {
        use std::net::TcpStream;
        let dir = temp("media-played");
        let now = crate::link::now_ms();
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("Show.ts");
        std::fs::write(&file, vec![0x47u8; 8 << 20]).unwrap();
        let shared = vec![json!(["rec", "done|d1", done_record("d1", "Show.ts", 8 << 20, now - 7_200_000)])];
        let core = core_at(&dir, true, shared, None);
        own_file(&core, &folder, "Show.ts");
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let client = std::thread::spawn(move || {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let request = format!("GET /api/media/d1/Show.ts HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
            stream.write_all(request.as_bytes()).unwrap();
            stream.flush().unwrap();
            let _ = go_rx.recv();
            let mut sink = Vec::new();
            let _ = stream.read_to_end(&mut sink);
        });
        let request = server.recv().unwrap();
        serve_media(&core, request, &file);
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 409, "a library playback did not stop removal: {v}");
        assert!(file.exists() && core.link.shared("rec", "done|d1").is_some());
        let _ = go_tx.send(());
        let _ = client.join();
        let until = Instant::now() + Duration::from_secs(5);
        while being_played(&file) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 200, "{v}");
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pending_clash_question_is_listed_in_now_before_the_job_has_a_file_or_lease() {
        let dir = temp("clash-pending");
        let now = crate::link::now_ms();
        let at = now + 4 * 60_000;
        let playlists = json!({
            "p1": { "kind": "XTREAM", "url": "http://127.0.0.1:9", "username": "u", "name": "Home TV", "enabled": true }
        });
        let shared = vec![json!(["rec", "job|j1", job("j1", "Show", at, at + 3_600_000, "p1", "s1")])];
        let core = core_at(&dir, true, shared, Some(playlists));
        crate::logins::heard_far(&core, "device-2", &json!({
            "name": "TV", "title": "Other", "kind": "live", "playing": true,
            "mediaKey": "live|p1|other", "who": { "id": "main", "name": "Sam" }, "received": now
        }));
        let (code, v) = call(&core, &[], &Query::new(), None);
        crate::logins::heard_far(&core, "device-2", &json!({ "name": "TV" }));
        assert_eq!(code, 200);
        let now_rows = v["now"].as_array().unwrap();
        let row = now_rows.iter().find(|r| r["job"] == "j1").expect("the pending clash job is in Now");
        assert_eq!(row["clash"]["watchers"][0]["device"].as_str(), Some("device-2"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_remote_only_recording_refuses_removal_without_rewriting_the_record() {
        let dir = temp("remote-only");
        let mut done = done_record("d1", "Show.ts", 188, crate::link::now_ms() - 7_200_000);
        done["parts"][0]["device"] = json!("phone");
        done["device"] = json!("phone");
        done["extra"] = json!(true);
        let core = core_at(&dir, true, vec![json!(["rec", "done|d1", done])], None);
        let (code, _) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 501);
        assert_eq!(core.link.shared("rec", "done|d1"), Some(done));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zero_or_missing_sizes_keep_both_the_record_and_the_same_named_file() {
        let dir = temp("unknown-size");
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("Show.ts");
        let at = crate::link::now_ms() - 7_200_000;
        let mut missing = done_record("d1", "Show.ts", 188, at);
        missing["parts"][0].as_object_mut().unwrap().remove("bytes");
        let old = json!({ "job": "d2", "device": "device-1", "file": "Show.ts", "bytes": 0 });
        let legacy = json!({ "job": "d3", "device": "device-1", "file": "Show.ts" });
        let shared = vec![json!(["rec", "done|d1", missing]), json!(["rec", "done|d2", old]), json!(["rec", "done|d3", legacy])];
        let core = core_at(&dir, true, shared, None);
        for size in [188, 0] {
            std::fs::write(&file, vec![0x47u8; size]).unwrap();
            for id in ["d1", "d2", "d3"] {
                let key = format!("done|{id}");
                let before = core.link.shared("rec", &key).unwrap();
                let (code, _) = call(&core, &[id, "remove"], &Query::new(), Some("{}"));
                assert_eq!(code, 409, "{id} with {size} bytes on disk");
                assert_eq!(core.link.shared("rec", &key), Some(before));
                assert_eq!(std::fs::metadata(&file).unwrap().len(), size as u64);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_second_unlink_keeps_only_the_remaining_part_and_a_retry_removes_it() {
        let dir = temp("partial-remove");
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let first = folder.join("first.ts");
        let second = folder.join("second.ts");
        std::fs::write(&first, vec![0x47u8; 188]).unwrap();
        std::fs::write(&second, vec![0x47u8; 376]).unwrap();
        let now = crate::link::now_ms();
        let mut done = done_record("d1", "first.ts", 188, now - 7_200_000);
        let mut part = done["parts"][0].clone();
        part["index"] = json!(2);
        part["file"] = json!("second.ts");
        part["bytes"] = json!(376);
        done["parts"].as_array_mut().unwrap().push(part.clone());
        done["bytes"] = json!(564);
        let core = core_at(&dir, true, vec![json!(["rec", "done|d1", done])], None);
        own_file(&core, &folder, "first.ts");
        own_file(&core, &folder, "second.ts");
        let (code, _) = remove_action(&core, "d1", None, &rec_map(&core), &actor(&core), now, |path| {
            // A player must be unable to enter between the last check and either unlink.
            assert!(matches!(READERS.try_lock(), Err(std::sync::TryLockError::WouldBlock)));
            if path.ends_with("second.ts") { return Err(std::io::ErrorKind::PermissionDenied.into()); }
            std::fs::remove_file(path)
        });
        assert_eq!(code, 500);
        assert!(!first.exists() && second.exists());
        let saved = core.link.shared("rec", "done|d1").unwrap();
        assert_eq!(saved["parts"], json!([part]));
        assert_eq!(saved["bytes"], 376);
        let (code, reply) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 200, "{reply}");
        assert_eq!(reply["removed"], 1);
        assert!(!second.exists() && core.link.shared("rec", "done|d1").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn an_old_record_with_an_unowned_same_sized_file_keeps_it_and_can_be_forgotten() {
        let dir = temp("old-unowned");
        let now = crate::link::now_ms();
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("Show.ts");
        std::fs::write(&file, vec![0x47u8; 188]).unwrap();
        let done = done_record("d1", "Show.ts", 188, now - 7_200_000);
        let core = core_at(&dir, true, vec![json!(["rec", "done|d1", done.clone()])], None);
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 409, "an unowned same-sized file was deleted: {v}");
        assert!(file.exists() && core.link.shared("rec", "done|d1") == Some(done));
        let (code, v) = call(&core, &["d1", "forget"], &Query::new(), Some("{}"));
        assert_eq!(code, 200, "{v}");
        assert!(file.exists() && core.link.shared("rec", "done|d1").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn removing_a_recorded_file_refuses_a_link_or_replacement_at_its_old_name() {
        let dir = temp("symlink-remove");
        let now = crate::link::now_ms();
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let recorded = folder.join("Show.ts");
        let other = folder.join("Other.ts");
        std::fs::write(&recorded, vec![0x47u8; 188]).unwrap();
        std::fs::write(&other, vec![0x48u8; 188]).unwrap();
        let done = done_record("d1", "Show.ts", 188, now - 7_200_000);
        let core = core_at(&dir, true, vec![json!(["rec", "done|d1", done.clone()])], None);
        own_file(&core, &folder, "Show.ts");
        std::fs::remove_file(&recorded).unwrap();
        std::os::unix::fs::symlink(&other, &recorded).unwrap();
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 409, "a symbolic link let removal reach another file: {v}");
        assert!(std::fs::symlink_metadata(&recorded).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(&other).unwrap(), vec![0x48u8; 188]);
        assert!(core.link.shared("rec", "done|d1") == Some(done.clone()));
        std::fs::remove_file(&recorded).unwrap();
        std::fs::write(&recorded, vec![0x49u8; 188]).unwrap();
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 409, "a replacement of the same size was deleted: {v}");
        assert_eq!(std::fs::read(&recorded).unwrap(), vec![0x49u8; 188]);
        assert!(core.link.shared("rec", "done|d1") == Some(done));
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn a_room_guest_reader_and_a_growing_reader_keep_the_file_from_being_removed() {
        let dir = temp("room-guard");
        let now = crate::link::now_ms();
        let folder = dir.join("library");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("Show.ts");
        std::fs::write(&file, vec![0x47u8; 188]).unwrap();
        let done = done_record("d1", "Show.ts", 188, now - 7_200_000);
        let core = core_at(&dir, true, vec![json!(["rec", "done|d1", done])], None);
        own_file(&core, &folder, "Show.ts");
        let room = crate::rooms::share::open_file(&file, None).unwrap();
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 409, "a room guest's open file was removed: {v}");
        drop(room);
        let active = active_path(&core);
        let growing = Growing::open(&file, 0, "d1", &active).unwrap();
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 409, "a growing reader's file was removed: {v}");
        drop(growing);
        let (code, v) = call(&core, &["d1", "remove"], &Query::new(), Some("{}"));
        assert_eq!(code, 200, "{v}");
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
