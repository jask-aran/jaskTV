//! Per-profile history-sync state in the account's "st" records, with a one-owner lease and a one-shot worker.
//! No connection means no scan work and no thread; pending plays are kept before any network call and removed only
//! after the service acknowledged them or a later pull already contains them.

use super::{reconcile, Ack, HistoryService, Play, Pull, Service};
use crate::link::Link;
use crate::Core;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

const LEASE_MS: i64 = 5 * 60_000;
static MUTATE: Mutex<BTreeMap<(usize, Service, String), Arc<Mutex<()>>>> = Mutex::new(BTreeMap::new());
static RUNNING: Mutex<(BTreeSet<(usize, Service, String)>, BTreeSet<(usize, Service, String)>)> = Mutex::new((BTreeSet::new(), BTreeSet::new()));
static EPOCHS: Mutex<BTreeMap<(usize, Service, String), u64>> = Mutex::new(BTreeMap::new());
static WRITE_LOCKS: Mutex<BTreeMap<(usize, Service, String), Arc<Mutex<()>>>> = Mutex::new(BTreeMap::new());

/// One lock per store, service and profile, so another store's writes never queue behind this one's.
fn scoped_lock(all: &Mutex<BTreeMap<(usize, Service, String), Arc<Mutex<()>>>>, scope: usize, service: Service, profile: &str) -> Arc<Mutex<()>> {
    let mut all = all.lock().unwrap_or_else(|e| e.into_inner());
    all.entry((scope, service, profile.to_string())).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
}

fn write_lock(scope: usize, service: Service, profile: &str) -> Arc<Mutex<()>> {
    scoped_lock(&WRITE_LOCKS, scope, service, profile)
}

fn mutate_lock(scope: usize, service: Service, profile: &str) -> Arc<Mutex<()>> {
    scoped_lock(&MUTATE, scope, service, profile)
}

/// The scope of a link's account store, matching [LinkStore::scope] for callers holding the link itself.
fn link_scope(link: &Link) -> usize {
    link as *const Link as usize
}

/// One store's connection and worker generation, so another store's disconnect or sign-in never stops its worker.
fn epoch(store: &dyn Store, service: Service, profile: &str) -> u64 {
    EPOCHS.lock().unwrap_or_else(|e| e.into_inner()).get(&(store.scope(), service, profile.to_string())).copied().unwrap_or(0)
}

fn bump_scope(scope: usize, service: Service, profile: &str) {
    let mut all = EPOCHS.lock().unwrap_or_else(|e| e.into_inner());
    let n = all.entry((scope, service, profile.to_string())).or_insert(0);
    *n = n.wrapping_add(1);
}

fn bump_epoch(store: &dyn Store, service: Service, profile: &str) {
    bump_scope(store.scope(), service, profile);
}

/// Stop workers already running for this link, profile and service; the next one starts from the new connection.
pub(crate) fn invalidate(link: &Link, service: Service, profile: &str) {
    let lock = write_lock(link_scope(link), service, profile);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    bump_scope(link_scope(link), service, profile);
}

fn alive(store: &dyn Store, service: Service, profile: &str, seen: u64) -> bool {
    epoch(store, service, profile) == seen && read_connection(store, service, profile).is_some()
}

/// What a media key resolves to: show flag, TMDB id, season and episode for a show.
pub(crate) type Target = (bool, i64, Option<i32>, Option<i32>);

/// A profile's connection to one service.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Connection {
    pub token: String,
    pub refresh: String,
    #[serde(rename = "expiresAt")]
    pub expires_at: i64,
    pub user: String,
}

/// One local event waiting to be sent. Removals stay local until `confirm` is true.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Pending {
    pub id: String,
    pub tmdb: i64,
    pub show: bool,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub at_ms: i64,
    pub remove: bool,
    pub confirm: bool,
}

impl Default for Pending {
    fn default() -> Self {
        Pending { id: String::new(), tmdb: 0, show: false, season: None, episode: None, at_ms: 0, remove: false, confirm: false }
    }
}

impl Pending {
    fn of(play: &Play, remove: bool, confirm: bool) -> Self {
        Pending { id: play.identity(), tmdb: play.tmdb, show: play.show, season: play.season, episode: play.episode, at_ms: play.at_ms, remove, confirm }
    }

    fn play(&self) -> Play {
        Play { tmdb: self.tmdb, show: self.show, season: self.season, episode: self.episode, at_ms: self.at_ms }
    }

    fn key(&self) -> String {
        self.play().key()
    }
}

/// The synced state of one profile and service.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct State {
    pub cursor: Option<Value>,
    pub sent: BTreeMap<String, bool>,
    pub pending: Vec<Pending>,
    #[serde(rename = "lastError")]
    pub last_error: Option<String>,
    #[serde(rename = "lastSync")]
    pub last_sync: Option<i64>,
    /// Entries the service did not recognise on the last push; they stay pending for a retry.
    #[serde(default)]
    pub unresolved: Vec<Play>,
}

/// Per-event settings to write and remove together; puts go first so an acknowledged play's mark lands before its
/// pending record goes.
pub(crate) struct SettingBatch {
    pub puts: Vec<(String, Value)>,
    pub removes: Vec<String>,
}

/// What the worker needs from core, apart from the service's own HTTP. A fake implementation drives the tests
/// without a Core, account server or network.
pub(crate) trait Store: Send + Sync {
    /// Distinguishes stores sharing a process, so one link's disconnect doesn't cancel another link's worker.
    fn scope(&self) -> usize {
        0
    }
    fn setting(&self, key: &str) -> Option<Value>;
    fn settings_with_prefix(&self, prefix: &str) -> Vec<(String, Value)>;
    fn put_setting(&self, key: &str, value: Value) -> Result<(), String>;
    fn remove_setting(&self, key: &str) -> Result<(), String>;
    fn change_settings(&self, batch: SettingBatch) -> Result<(), String> {
        for (key, value) in batch.puts {
            self.put_setting(&key, value)?;
        }
        for key in batch.removes {
            self.remove_setting(&key)?;
        }
        Ok(())
    }
    fn shared(&self, coll: &str, key: &str) -> Option<Value>;
    fn put_shared(&self, coll: &str, key: &str, value: Value) -> Result<(), String>;
    fn wp_for(&self, profile: &str) -> Vec<(String, Value)>;
    fn put_watched(&self, profile: &str, plays: &[Play]) -> Result<(), String>;
    fn now(&self) -> i64;
    fn device(&self) -> String;
    fn rank(&self) -> i64;
    fn account(&self) -> bool;
    fn profile_exists(&self, profile: &str) -> bool;
    /// Read the account now so leases and shared state reflect writes from other devices. False when it can't be read.
    fn catch_up(&self) -> bool;
    /// Resolve an ordinary playlist or own-file media key to its TMDB identity, through the catalogue or owned files.
    fn target(&self, _key: &str) -> Option<Target> {
        None
    }
    /// Resolve many keys in one pass so a cached provider list is parsed once, not once per position.
    fn resolve_all(&self, keys: &[String]) -> BTreeMap<String, Target> {
        keys.iter().filter_map(|k| self.target(k).map(|t| (k.clone(), t))).collect()
    }
    /// Only the matching finished position may be put back as unfinished.
    fn put_unwatched(&self, profile: &str, plays: &[Play]) -> Result<(), String>;
}

/// Core's link as the worker's store: "st" records for connections/state/cursors, "lease" for the owner, "wp" for
/// the union. Reads never wait for the account; writes keep working offline through Link's pending records.
pub(crate) struct LinkStore {
    link: Arc<Link>,
    core: Option<Arc<Core>>,
    /// Core's base folder, where cached provider lists, series answers and media-server catalogues sit.
    base: std::path::PathBuf,
}

impl LinkStore {
    pub(crate) fn new(core: &Arc<Core>) -> Self {
        LinkStore { link: core.link.clone(), core: Some(core.clone()), base: crate::base_dir() }
    }

    pub(crate) fn from_link(link: Arc<Link>) -> Self {
        LinkStore { link, core: None, base: crate::base_dir() }
    }

    #[cfg(test)]
    fn with_base(core: &Arc<Core>, base: std::path::PathBuf) -> Self {
        LinkStore { link: core.link.clone(), core: Some(core.clone()), base }
    }
}

fn slot_key(n: Option<i32>) -> String {
    n.map_or_else(|| "-".to_string(), |n| n.to_string())
}

fn slot_value(part: &str) -> Option<Option<i32>> {
    if part == "-" {
        Some(None)
    } else {
        Some(Some(part.parse().ok()?))
    }
}

fn wp_key(play: &Play) -> String {
    if play.show {
        format!("ep|tmdb|{}|{}|{}", play.tmdb, slot_key(play.season), slot_key(play.episode))
    } else {
        format!("movie|tmdb|{}", play.tmdb)
    }
}

#[cfg(test)]
thread_local! {
    static SETTING_KEYS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn reset_setting_keys_read() { SETTING_KEYS_READ.with(|c| c.set(0)); }

#[cfg(test)]
fn setting_keys_read() -> usize { SETTING_KEYS_READ.with(|c| c.get()) }

impl Store for LinkStore {
    fn scope(&self) -> usize {
        link_scope(&self.link)
    }

    fn setting(&self, key: &str) -> Option<Value> {
        self.link.synced(|s| s.settings.get(key).cloned())
    }

    fn settings_with_prefix(&self, prefix: &str) -> Vec<(String, Value)> {
        self.link.synced(|s| {
            let mut out = Vec::new();
            for (k, v) in s.settings.range(prefix.to_string()..) {
                #[cfg(test)]
                SETTING_KEYS_READ.with(|c| c.set(c.get() + 1));
                if !k.starts_with(prefix) { break; }
                out.push((k.clone(), v.clone()));
            }
            out
        })
    }

    fn put_setting(&self, key: &str, value: Value) -> Result<(), String> {
        self.link.put_record("st", key, value)
    }

    fn remove_setting(&self, key: &str) -> Result<(), String> {
        self.link.remove_and_share("st", key, |_| {})
    }

    fn change_settings(&self, batch: SettingBatch) -> Result<(), String> {
        // Link::put_many seals and sends fifty per request, so a first sync doesn't make one account request per mark.
        if !batch.puts.is_empty() {
            let rows: Vec<(String, Option<Value>)> = batch.puts.into_iter().map(|(k, v)| (k, Some(v))).collect();
            self.link.put_many("st", rows, |_| {})?;
        }
        if !batch.removes.is_empty() {
            let rows: Vec<(String, Option<Value>)> = batch.removes.into_iter().map(|k| (k, None)).collect();
            self.link.put_many("st", rows, |_| {})?;
        }
        Ok(())
    }

    fn shared(&self, coll: &str, key: &str) -> Option<Value> {
        self.link.shared(coll, key)
    }

    fn put_shared(&self, coll: &str, key: &str, value: Value) -> Result<(), String> {
        self.link.put_record(coll, key, value)?;
        // Two devices may claim at once; read back which write won before acting as owner.
        if coll == "lease" && self.link.catch_up_now() {
            return Ok(());
        }
        if coll == "lease" {
            return Err("couldn't read the lease back".into());
        }
        Ok(())
    }

    fn wp_for(&self, profile: &str) -> Vec<(String, Value)> {
        let prefix = format!("{profile}|");
        self.link.synced(|s| {
            s.positions.iter().filter_map(|(k, v)| Some((k.strip_prefix(&prefix)?.to_string(), v.clone()))).collect()
        })
    }

    fn put_watched(&self, profile: &str, plays: &[Play]) -> Result<(), String> {
        let batch: Vec<(String, Value)> = plays.iter().filter_map(|play| {
            let full = format!("{profile}|{}", wp_key(play));
            if self.link.synced(|s| s.positions.get(&full).and_then(|p| p["t"].as_i64()).unwrap_or(0) >= play.at_ms) {
                return None;
            }
            Some((full, json!({ "p": 1, "d": 1, "t": play.at_ms })))
        }).collect();
        if batch.is_empty() {
            return Ok(());
        }
        self.link.put_positions(batch, |_| {});
        Ok(())
    }

    fn now(&self) -> i64 {
        self.link.server_now()
    }

    fn device(&self) -> String {
        self.link.identity().map(|(id, _)| id).unwrap_or_else(|| "local".into())
    }

    fn rank(&self) -> i64 {
        if self.link.role() == "helper" {
            1
        } else if self.link.in_app() {
            2
        } else {
            3
        }
    }

    fn account(&self) -> bool {
        self.link.has_account()
    }

    fn profile_exists(&self, profile: &str) -> bool {
        profile == "main" || self.link.profile() == profile || self.link.shared("pr", profile).is_some()
    }

    fn catch_up(&self) -> bool {
        if !self.link.has_account() {
            return true;
        }
        self.link.catch_up_now()
    }

    fn target(&self, key: &str) -> Option<Target> {
        resolve_media(self.core.as_deref()?, key, &self.base)
    }

    fn resolve_all(&self, keys: &[String]) -> BTreeMap<String, Target> {
        let Some(core) = self.core.as_deref() else { return BTreeMap::new(); };
        let mut cache = MediaCache::default();
        keys.iter().filter_map(|k| cache.resolve(core, k, &self.base).map(|t| (k.clone(), t))).collect()
    }

    fn put_unwatched(&self, profile: &str, plays: &[Play]) -> Result<(), String> {
        let batch: Vec<(String, Value)> = plays.iter().filter_map(|play| {
            let full = format!("{profile}|{}", wp_key(play));
            let held = self.link.synced(|s| s.positions.get(&full).cloned())?;
            if held["t"].as_i64() != Some(play.at_ms) || !finished(&held) {
                return None;
            }
            let d = held["d"].as_i64().filter(|d| *d > 0).unwrap_or(1);
            Some((full, json!({ "p": 0, "d": d, "t": play.at_ms.saturating_add(1) })))
        }).collect();
        if batch.is_empty() {
            return Ok(());
        }
        self.link.put_positions(batch, |_| {});
        Ok(())
    }
}

fn finished(p: &Value) -> bool {
    let d = p["d"].as_i64().unwrap_or(0);
    d > 0 && p["p"].as_i64().unwrap_or(0) as f64 / d as f64 > 0.95
}

fn parse_play(part: &str, at_ms: i64) -> Option<Play> {
    let mut n = part.split(':');
    let show = match n.next()? {
        "movie" => false,
        "show" => true,
        _ => return None,
    };
    let tmdb: i64 = n.next()?.parse().ok()?;
    let nums: Vec<Option<i32>> = n.map(slot_value).collect::<Option<_>>()?;
    let play = match (show, nums.as_slice()) {
        (false, []) => Play { tmdb, show: false, season: None, episode: None, at_ms },
        (true, [s, e]) => Play { tmdb, show: true, season: *s, episode: *e, at_ms },
        _ => return None,
    };
    (play.tmdb > 0 && play.at_ms >= 0).then_some(play)
}

/// Whether a position key falls through to [Store::target] rather than naming its TMDB id inline.
fn needs_resolve(key: &str) -> bool {
    let parts: Vec<&str> = key.split('|').collect();
    let inline = matches!(parts.as_slice(), ["movie", "tmdb", _])
        || parts.iter().any(|p| {
            let p = p.strip_prefix("add|").or_else(|| p.strip_prefix("tor|")).map_or(*p, |rest| rest);
            (p.starts_with("movie:") || p.starts_with("show:")) && parse_play(p, 0).is_some()
        });
    !inline && (key.starts_with("own:") || matches!(parts.as_slice(), ["movie", _, _] | ["ep", _, _]))
}

/// The sent-mark identity remembering that a finished position key was resolved at a time; `pos|` keeps it apart from play identities.
fn position_id(key: &str) -> String {
    format!("pos|{key}")
}

/// The sent mark written once a resolved position is in the local union, so the next sync skips the catalogue.
fn position_mark(key: &str, at_ms: i64) -> String {
    format!("{}|{at_ms}", position_id(key))
}

fn wp_play(key: &str, value: &Value, resolve: &dyn Fn(&str) -> Option<Target>) -> Option<Play> {
    if !finished(value) {
        return None;
    }
    let at_ms = value["t"].as_i64().filter(|t| *t >= 0)?;
    let parts: Vec<&str> = key.split('|').collect();
    match parts.as_slice() {
        ["movie", "tmdb", id] => Some(Play { tmdb: id.parse().ok()?, show: false, season: None, episode: None, at_ms }),
        ["ep", "tmdb", id, s, e] | ["show", "tmdb", id, s, e] => Some(Play {
            tmdb: id.parse().ok()?,
            show: true,
            season: slot_value(s)?,
            episode: slot_value(e)?,
            at_ms,
        }),
        _ => {
            if let Some(play) = parts.iter().find_map(|p| {
                let p = p.strip_prefix("add|").or_else(|| p.strip_prefix("tor|")).map_or(*p, |rest| rest);
                if !p.starts_with("movie:") && !p.starts_with("show:") {
                    return None;
                }
                parse_play(p, at_ms)
            }) {
                return Some(play);
            }
            let playlist = matches!(parts.as_slice(), ["movie", _, _] | ["ep", _, _]);
            if !key.starts_with("own:") && !playlist {
                return None;
            }
            let (show, tmdb, season, episode) = resolve(key)?;
            (tmdb > 0).then_some(Play {
                tmdb,
                show,
                season: if show { season } else { None },
                episode: if show { episode } else { None },
                at_ms,
            })
        }
    }
}

fn local_plays(store: &dyn Store, profile: &str, state: &State) -> (Vec<Play>, BTreeMap<String, BTreeSet<String>>) {
    let marks = super::Marks::of(state.sent.keys());
    let mut out: Vec<Play> = state.pending.iter().filter(|p| !p.remove).map(Pending::play).collect();
    let removed: BTreeSet<String> = state.pending.iter().filter(|p| p.remove).map(Pending::key).collect();
    let positions = store.wp_for(profile);
    // Resolve each position that needs the catalogue once per sync pass; marks from a previous pass skip the rest.
    let needs: Vec<String> = positions.iter().filter_map(|(key, value)| {
        let at = value["t"].as_i64()?;
        let marked = marks.watermark(&position_id(key)).is_some_and(|t| t >= at);
        (finished(value) && at >= 0 && !marked && needs_resolve(key)).then(|| key.clone())
    }).collect();
    let resolved = store.resolve_all(&needs);
    let resolve = |key: &str| resolved.get(key).copied();
    let mut fresh: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (key, value) in positions {
        let Some(play) = wp_play(&key, &value, &resolve) else { continue };
        if resolved.contains_key(&key) {
            fresh.entry(play.key()).or_default().insert(position_mark(&key, play.at_ms));
        }
        out.push(play);
    }
    // A pending request only hides its own watch. Only an acknowledged removal leaves a tombstone.
    out.retain(|play| {
        !removed.contains(&play.key()) && !marks.tombstone(&play.identity()).is_some_and(|t| play.at_ms <= t)
    });
    (out, fresh)
}

fn target_of_file(f: &crate::media::MediaFile) -> Option<Target> {
    let tmdb = f.tmdb.filter(|t| *t > 0)?;
    let show = f.kind == "episode";
    Some((show, tmdb, if show { f.season } else { None }, if show { f.episode } else { None }))
}

/// A media-server file from the cached catalogue by its `own:<id>` key.
fn target_of_cached_file(f: &Value, id: &str) -> Option<Target> {
    if f["id"].as_str() != Some(id) {
        return None;
    }
    let tmdb = f["tmdb"].as_i64().filter(|t| *t > 0)?;
    let show = f["kind"].as_str() == Some("episode");
    let season = f["season"].as_i64().and_then(|n| i32::try_from(n).ok());
    let episode = f["episode"].as_i64().and_then(|n| i32::try_from(n).ok());
    Some((show, tmdb, if show { season } else { None }, if show { episode } else { None }))
}

/// Every provider episode id in a cached `get_series_info` answer, with its season and episode number.
fn episodes_in_answer(answer: &Value) -> BTreeMap<String, (i32, i32)> {
    let mut out = BTreeMap::new();
    let seasons: Vec<(i32, &Value)> = match &answer["episodes"] {
        Value::Object(m) => m.iter().map(|(k, v)| (k.parse::<i32>().unwrap_or(0), v)).collect(),
        Value::Array(a) => a.iter().enumerate().map(|(i, v)| (i as i32 + 1, v)).collect(),
        _ => return out,
    };
    let number = |v: &Value| v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()));
    for (season, list) in seasons {
        for e in list.as_array().into_iter().flatten() {
            let id = match &e["id"] {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => continue,
            };
            let s = e["season"].as_i64().filter(|n| *n > 0).or_else(|| number(&e["season"]).filter(|n| *n > 0)).unwrap_or(i64::from(season));
            let Some(n) = number(&e["episode_num"]) else { continue };
            if let (Ok(s), Ok(n)) = (i32::try_from(s), i32::try_from(n)) {
                out.entry(id).or_insert((s, n));
            }
        }
    }
    out
}

/// The season and episode number of provider episode [id] in a cached `get_series_info` answer.
#[cfg(test)]
fn episode_in_answer(answer: &Value, id: &str) -> Option<(i32, i32)> {
    let seasons: Vec<(i32, &Value)> = match &answer["episodes"] {
        Value::Object(m) => m.iter().map(|(k, v)| (k.parse::<i32>().unwrap_or(0), v)).collect(),
        Value::Array(a) => a.iter().enumerate().map(|(i, v)| (i as i32 + 1, v)).collect(),
        _ => return None,
    };
    let number = |v: &Value| v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()));
    for (season, list) in seasons {
        for e in list.as_array().into_iter().flatten() {
            let same = match &e["id"] {
                Value::String(s) => s == id,
                Value::Number(n) => n.to_string() == id,
                _ => false,
            };
            if !same {
                continue;
            }
            let s = e["season"].as_i64().filter(|n| *n > 0).or_else(|| number(&e["season"]).filter(|n| *n > 0)).unwrap_or(i64::from(season));
            let n = number(&e["episode_num"])?;
            return Some((i32::try_from(s).ok()?, i32::try_from(n).ok()?));
        }
    }
    None
}

fn playlist_source(core: &Core, uid: &str) -> Option<String> {
    let (kind, url, username) = core.link.synced(|s| {
        let p = s.playlists.get(uid)?;
        let text = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let kind = text("kind");
        (!kind.is_empty()).then(|| (kind, text("url"), text("username")))
    })?;
    Some(crate::provider::source_key(&kind, &url, &username))
}

/// A provider's own TMDB hint, accepted only when it is a positive number.
fn positive_tmdb(hint: Option<String>) -> Option<i64> {
    let tmdb: i64 = hint?.trim().parse().ok()?;
    (tmdb > 0).then_some(tmdb)
}

#[cfg(test)]
thread_local! {
    static LIST_BYTES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
struct CountedList(std::fs::File);

#[cfg(test)]
impl std::io::Read for CountedList {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = <std::fs::File as std::io::Read>::read(&mut self.0, buf)?;
        LIST_BYTES_READ.with(|c| c.set(c.get() + n));
        Ok(n)
    }
}

#[cfg(test)]
fn reset_list_bytes_read() { LIST_BYTES_READ.with(|c| c.set(0)); }

#[cfg(test)]
fn list_bytes_read() -> usize { LIST_BYTES_READ.with(|c| c.get()) }

/// A cached provider list's map from stream/series id to positive TMDB id, and a stamp that changes when the file
/// does, so one sync pass parses each list once and reads each series side file once.
#[derive(Default)]
struct MediaCache {
    vod: BTreeMap<String, (Option<(u64, u64)>, BTreeMap<String, i64>)>,
    series: BTreeMap<String, (Option<(u64, u64)>, BTreeMap<String, i64>)>,
    episodes: BTreeMap<(String, String), BTreeMap<String, (i32, i32)>>,
}

fn file_stamp(path: &std::path::Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos() as u64;
    Some((meta.len(), mtime))
}

fn open_counted(path: &std::path::Path) -> Option<Box<dyn std::io::Read>> {
    let file = std::fs::File::open(path).ok()?;
    #[cfg(test)]
    {
        Some(Box::new(CountedList(file)))
    }
    #[cfg(not(test))]
    {
        Some(Box::new(file))
    }
}

fn list_map(path: &std::path::Path, series_list: bool) -> BTreeMap<String, i64> {
    let Some(reader) = open_counted(path) else { return BTreeMap::new(); };
    if series_list {
        match jasktv_engine::xtream::series_rows(reader) {
            Ok(rows) => rows.into_iter().filter_map(|r| Some((r.series_id, positive_tmdb(r.tmdb_id)?))).collect(),
            Err(_) => BTreeMap::new(),
        }
    } else {
        match jasktv_engine::xtream::vod_rows(reader) {
            Ok(rows) => rows.into_iter().filter_map(|r| Some((r.stream_id, positive_tmdb(r.tmdb_id)?))).collect(),
            Err(_) => BTreeMap::new(),
        }
    }
}

impl MediaCache {
    fn vod_tmdb(&mut self, core: &Core, source: &str, stream: &str) -> Option<i64> {
        let file = core.provider.cached_file(source, crate::provider::ACTIONS[3])?;
        let stamp = file_stamp(&file);
        let entry = self.vod.entry(source.to_string()).or_insert_with(|| (stamp, list_map(&file, false)));
        if entry.0 != stamp {
            *entry = (stamp, list_map(&file, false));
        }
        entry.1.get(stream).copied()
    }

    fn series_tmdb(&mut self, core: &Core, source: &str, series: &str) -> Option<i64> {
        let file = core.provider.cached_file(source, crate::provider::ACTIONS[1])?;
        let stamp = file_stamp(&file);
        let entry = self.series.entry(source.to_string()).or_insert_with(|| (stamp, list_map(&file, true)));
        if entry.0 != stamp {
            *entry = (stamp, list_map(&file, true));
        }
        entry.1.get(series).copied()
    }

    fn episodes_in(&mut self, source: &str, series: &str, base: &std::path::Path) -> Option<&BTreeMap<String, (i32, i32)>> {
        let key = (source.to_string(), series.to_string());
        if !self.episodes.contains_key(&key) {
            let mut map = BTreeMap::new();
            if let Some(cached) = side_file(source, series, base) {
                if let Some(answer) = std::fs::read(&cached).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
                    map = episodes_in_answer(&answer);
                }
            }
            self.episodes.insert(key.clone(), map);
        }
        self.episodes.get(&key)
    }

    /// Resolve a finished position key the services can't read directly: an owned file or a playlist copy.
    fn resolve(&mut self, core: &Core, key: &str, base: &std::path::Path) -> Option<Target> {
        if let Some(id) = key.strip_prefix("own:") {
            if let Some(media) = core.media.as_ref() {
                let files = media.list_full();
                if let Some(f) = files.iter().find(|f| f.id == id) {
                    return target_of_file(f);
                }
            }
            let dir = base.join("cache").join("api");
            for entry in std::fs::read_dir(dir).ok()?.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !(name.ends_with(".json") && ["jellyfin-", "emby-", "silo-", "plex-"].iter().any(|p| name.starts_with(*p))) {
                    continue;
                }
                let Some(saved) = std::fs::read(entry.path()).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { continue };
                for f in saved["files"].as_array().into_iter().flatten() {
                    if let Some(target) = target_of_cached_file(f, id) {
                        return Some(target);
                    }
                }
            }
            return None;
        }
        let parts: Vec<&str> = key.split('|').collect();
        match parts.as_slice() {
            ["movie", uid, stream] => {
                let source = playlist_source(core, *uid)?;
                let matched = core.matcher.with_db(|db| {
                    db.query_row(
                        "SELECT tmdbId FROM movie_identity_matches WHERE source = ? AND streamId = ? AND tmdbId IS NOT NULL AND confidence >= 0.95",
                        [source.as_str(), *stream],
                        |r| r.get::<_, i64>(0),
                    ).ok()
                }).filter(|tmdb| *tmdb > 0);
                let tmdb = matched.or_else(|| self.vod_tmdb(core, &source, *stream))?;
                (tmdb > 0).then_some((false, tmdb, None, None))
            }
            ["ep", uid, rest] => {
                let (series, episode_id) = rest.split_once('/')?;
                let source = playlist_source(core, *uid)?;
                let episodes = self.episodes_in(&source, series, base)?;
                let (season, episode) = *episodes.get(episode_id)?;
                let tmdb = self.series_tmdb(core, &source, series)?;
                (tmdb > 0).then_some((true, tmdb, Some(season), Some(episode)))
            }
            _ => None,
        }
    }
}

/// Resolve a finished position key the services can't read directly: an owned file or a playlist copy.
fn resolve_media(core: &Core, key: &str, base: &std::path::Path) -> Option<Target> {
    MediaCache::default().resolve(core, key, base)
}

/// The API's cached provider series answer, if it is there.
fn side_file(source: &str, series: &str, base: &std::path::Path) -> Option<std::path::PathBuf> {
    let dir = base.join("cache").join("api").join("series");
    let path = dir.join(format!("{}-{}.json", source.get(..16)?, series.replace(['/', '\\'], "")));
    path.is_file().then_some(path)
}

fn read_connection(store: &dyn Store, service: Service, profile: &str) -> Option<Connection> {
    let value = store.setting(&service.connection_key(profile))?;
    let c: Connection = serde_json::from_value(value).ok()?;
    (!c.token.trim().is_empty()).then_some(c)
}

fn pending_prefix(service: Service, profile: &str) -> String {
    format!("{}Pending:{profile}:", service.name())
}

fn sent_prefix(service: Service, profile: &str) -> String {
    format!("{}Sent:{profile}:", service.name())
}

#[cfg(test)]
thread_local! {
    static PENDING_KEY_FORMATS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn reset_pending_key_formats() { PENDING_KEY_FORMATS.with(|c| c.set(0)); }

#[cfg(test)]
fn pending_key_formats() -> usize { PENDING_KEY_FORMATS.with(|c| c.get()) }

fn pending_record_key(p: &Pending) -> String {
    #[cfg(test)]
    PENDING_KEY_FORMATS.with(|c| c.set(c.get() + 1));
    let key = p.key();
    if p.remove { format!("{key}|remove") } else { key }
}

/// The state as loaded from the account's one meta record plus its per-event records, and which event keys were
/// already stored separately: a whole-record write can't overwrite a play another device queued at the same time.
struct Loaded {
    state: State,
    pending_keys: BTreeSet<String>,
    sent_keys: BTreeSet<String>,
}

fn load_state(store: &dyn Store, service: Service, profile: &str) -> Loaded {
    let mut state: State = store.setting(&service.state_key(profile)).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    let (pp, sp) = (pending_prefix(service, profile), sent_prefix(service, profile));
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    for (i, p) in state.pending.iter().enumerate() {
        index.entry(pending_record_key(p)).or_insert(i);
    }
    let mut pending_keys = BTreeSet::new();
    for (key, value) in store.settings_with_prefix(&pp) {
        let Some(rk) = key.strip_prefix(&pp) else { continue };
        let Ok(mut p) = serde_json::from_value::<Pending>(value) else { continue };
        if p.remove && pending_record_key(&p) != rk { p.confirm = false; }
        if let Some(&i) = index.get(rk) {
            state.pending[i] = p;
        } else {
            index.insert(rk.to_string(), state.pending.len());
            state.pending.push(p);
        }
        pending_keys.insert(rk.to_string());
    }
    let mut sent_keys = BTreeSet::new();
    for (key, value) in store.settings_with_prefix(&sp) {
        let Some(mark) = key.strip_prefix(&sp) else { continue };
        if value.as_bool() == Some(true) {
            state.sent.insert(mark.to_string(), true);
            sent_keys.insert(mark.to_string());
        }
    }
    Loaded { state, pending_keys, sent_keys }
}

fn read_state(store: &dyn Store, service: Service, profile: &str) -> State {
    load_state(store, service, profile).state
}

/// Plan only the meta record and the per-event pending/sent records that changed, so a concurrent queue on another
/// device keeps its own key. Additions go first: an acknowledged play is never removed before its mark is saved.
fn write_state_changes(service: Service, profile: &str, before: &Loaded, after: &State) -> Result<SettingBatch, String> {
    let (pp, sp) = (pending_prefix(service, profile), sent_prefix(service, profile));
    let before_pending: BTreeMap<String, &Pending> = before.state.pending.iter().map(|p| (pending_record_key(p), p)).collect();
    let after_pending: BTreeMap<String, &Pending> = after.pending.iter().map(|p| (pending_record_key(p), p)).collect();
    let mut puts = Vec::new();
    let mut removes = Vec::new();
    for (mark, on) in &after.sent {
        if *on && (!before.sent_keys.contains(mark) || !before.state.sent.contains_key(mark)) {
            puts.push((format!("{sp}{mark}"), json!(true)));
        }
    }
    for (rk, p) in &after_pending {
        if !before.pending_keys.contains(rk) || before_pending.get(rk) != Some(p) {
            let value = serde_json::to_value(p).map_err(|e| e.to_string())?;
            puts.push((format!("{pp}{rk}"), value));
        }
    }
    for rk in &before.pending_keys {
        if !after_pending.contains_key(rk) {
            removes.push(format!("{pp}{rk}"));
        }
    }
    for mark in &before.sent_keys {
        if after.sent.get(mark) != Some(&true) {
            removes.push(format!("{sp}{mark}"));
        }
    }
    let meta = State {
        cursor: after.cursor.clone(),
        sent: BTreeMap::new(),
        pending: Vec::new(),
        last_error: after.last_error.clone(),
        last_sync: after.last_sync,
        unresolved: after.unresolved.clone(),
    };
    let value = serde_json::to_value(&meta).map_err(|e| e.to_string())?;
    puts.push((service.state_key(profile), value));
    Ok(SettingBatch { puts, removes })
}

fn error_text(error: &str) -> String {
    let mut out = String::new();
    for word in error.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        let lower = word.to_ascii_lowercase();
        let long_secret = word.len() >= 24
            && word.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '=' | '+'));
        if word.contains("://") || lower.starts_with("http") {
            out.push_str("[address]");
        } else if lower.contains("token=") || lower.contains("key=") || lower.contains("secret=") || lower.contains("apikey") || word.contains('@') || long_secret {
            out.push_str("[redacted]");
        } else {
            out.push_str(word);
        }
        if out.chars().count() >= 200 {
            break;
        }
    }
    out.chars().take(200).collect()
}

fn note_error(store: &dyn Store, service: Service, profile: &str, error: &str, seen: u64) {
    let text = error_text(error);
    let result = update_state(store, service, profile, Some(seen), |state| state.last_error = Some(text.clone()), |_| true);
    if let Err(e) = result {
        eprintln!("integrations: couldn't save sync error: {}", error_text(&e));
    }
}

fn claim(store: &dyn Store, service: Service, profile: &str) -> bool {
    if !store.account() {
        return true;
    }
    let me = store.device();
    if me.is_empty() {
        return false;
    }
    if !store.catch_up() {
        return false;
    }
    let now = store.now();
    let key = service.lease_key(profile);
    let held = store.shared("lease", &key);
    let holder = held.as_ref().and_then(|l| l["holder"].as_str());
    let until = held.as_ref().and_then(|l| l["until"].as_i64()).unwrap_or(0);
    let mine = store.rank();
    let ours = holder == Some(me.as_str()) && until >= now;
    let renew = ours && until - now < LEASE_MS - 90_000;
    if ours && !renew {
        return true;
    }
    let take = holder.is_none() || until < now;
    if !(take || renew) {
        return false;
    }
    let value = json!({ "holder": me, "rank": mine, "until": now + LEASE_MS });
    if store.put_shared("lease", &key, value).is_err() {
        return false;
    }
    store.shared("lease", &key).is_some_and(|l| {
        l["holder"].as_str() == Some(me.as_str()) && l["until"].as_i64().unwrap_or(0) >= now
    })
}

fn lease_valid(store: &dyn Store, service: Service, profile: &str) -> bool {
    if !store.account() {
        return true;
    }
    if !store.catch_up() {
        return false;
    }
    let me = store.device();
    let now = store.now();
    store.shared("lease", &service.lease_key(profile)).is_some_and(|l| {
        l["holder"].as_str() == Some(me.as_str()) && l["until"].as_i64().unwrap_or(0) >= now
    })
}

fn connected_profiles(store: &dyn Store, service: Service) -> Vec<String> {
    let prefix = format!("{}Connection:", service.name());
    let mut out = BTreeSet::new();
    for (key, value) in store.settings_with_prefix(&prefix) {
        let Some(profile) = key.strip_prefix(&prefix).filter(|p| !p.is_empty()) else { continue };
        if !store.profile_exists(profile) {
            continue;
        }
        let ok = serde_json::from_value::<Connection>(value).ok().is_some_and(|c| !c.token.trim().is_empty());
        if ok {
            out.insert(profile.to_string());
        }
    }
    out.into_iter().collect()
}

fn active_jobs(store: &dyn Store) -> Vec<(Service, String)> {
    let mut jobs = Vec::new();
    for service in [Service::Trakt, Service::Simkl] {
        for profile in connected_profiles(store, service) {
            jobs.push((service, profile));
        }
    }
    jobs
}

fn sent_mark(key: &str) -> Option<(String, i64, bool)> {
    super::mark_parts(key).map(|(id, at, remove)| (id.to_string(), at, remove))
}

/// Keep one newest mark per title (a tombstone wins a tie with a watch at the same time), so one st record doesn't
/// grow with every play ever synced.
fn prune_sent(sent: &mut BTreeMap<String, bool>) {
    let mut best: BTreeMap<String, (i64, bool, String)> = BTreeMap::new();
    let mut keep = BTreeSet::new();
    for key in sent.keys() {
        let Some((id, at, remove)) = sent_mark(key) else {
            keep.insert(key.clone());
            continue;
        };
        let replace = best.get(&id).is_none_or(|(old_at, old_remove, _)| (at, remove) > (*old_at, *old_remove));
        if replace {
            best.insert(id, (at, remove, key.clone()));
        }
    }
    keep.extend(best.into_values().map(|(_, _, key)| key));
    sent.retain(|key, _| keep.contains(key));
}

/// Union two copies of the sync state before writing: sent marks only grow. Old pending events are kept unless a
/// newer sent mark or tombstone already covers them.
fn merge_state(mut base: State, local: State) -> State {
    for key in local.sent.keys() {
        base.sent.insert(key.clone(), true);
    }
    prune_sent(&mut base.sent);
    let marks = super::Marks::of(base.sent.keys());
    let pending_base = std::mem::take(&mut base.pending);
    let mut plays: Vec<Pending> = Vec::new();
    let mut removes: Vec<Pending> = Vec::new();
    for p in pending_base.into_iter().chain(local.pending.into_iter()) {
        if p.remove {
            if let Some(q) = removes.iter_mut().find(|q| q.id == p.id) {
                if p.at_ms > q.at_ms {
                    *q = p;
                } else if p.play() == q.play() {
                    q.confirm |= p.confirm;
                }
            } else {
                removes.push(p);
            }
        } else if !plays.iter().any(|q| q.key() == p.key()) {
            plays.push(p);
        }
    }
    // A later watch supersedes the request even if its pending record is about to be pruned.
    removes.retain(|p| {
        !marks.tombstone(&p.id).is_some_and(|t| p.at_ms <= t)
            && !marks.watermark(&p.id).is_some_and(|t| p.at_ms < t)
            && !plays.iter().any(|q| q.id == p.id && q.at_ms > p.at_ms)
    });
    plays.retain(|p| {
        if marks.watermark(&p.id).is_some_and(|t| p.at_ms <= t) {
            return false;
        }
        !removes.iter().any(|r| r.id == p.id && r.at_ms == p.at_ms)
    });
    base.pending = plays;
    base.pending.extend(removes);
    base.cursor = base.cursor.take().or(local.cursor);
    base.last_error = base.last_error.take().or(local.last_error);
    base.last_sync = base.last_sync.or(local.last_sync);
    let mut unresolved: Vec<Play> = Vec::new();
    for play in base.unresolved.into_iter().chain(local.unresolved) {
        if !unresolved.iter().any(|p| p.key() == play.key()) {
            unresolved.push(play);
        }
    }
    base.unresolved = unresolved;
    base
}

/// Read the account, merge it with this device's local copy, apply [mutate] and write. If another device wrote over
/// the result, start again from the account's newer copy so neither device's pending events are lost.
fn update_state(
    store: &dyn Store,
    service: Service,
    profile: &str,
    expected: Option<u64>,
    mutate: impl Fn(&mut State),
    check: impl Fn(&State) -> bool,
) -> Result<bool, String> {
    let scope = store.scope();
    for _ in 0..4 {
        let local = {
            let lock = mutate_lock(scope, service, profile);
            let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            read_state(store, service, profile)
        };
        let account = store.account();
        let fresh = !account || store.catch_up();
        let lock = write_lock(scope, service, profile);
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if expected.is_some_and(|seen| !alive(store, service, profile, seen)) {
            return Ok(false);
        }
        let batch = {
            let lock = mutate_lock(scope, service, profile);
            let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            let loaded = load_state(store, service, profile);
            let mut state = merge_state(loaded.state.clone(), local);
            mutate(&mut state);
            write_state_changes(service, profile, &loaded, &state)?
        };
        // Account network writes happen after the mutation lock is released: one profile's first sync must not block
        // others, while the per-store write lock still keeps a disconnect from racing this write.
        store.change_settings(batch)?;
        drop(guard);
        if !account || !fresh {
            return Ok(true);
        }
        if !store.catch_up() {
            return Ok(true);
        }
        let after = {
            let lock = mutate_lock(scope, service, profile);
            let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            read_state(store, service, profile)
        };
        if check(&after) {
            return Ok(true);
        }
    }
    Err("another device kept changing the sync state".into())
}

fn commit(
    store: &dyn Store,
    service: Service,
    profile: &str,
    done: &BTreeSet<String>,
    removed: &[Play],
    cursor: Option<Value>,
    rejected: &[Play],
    seen: Option<u64>,
) -> Result<(), String> {
    let done_c = done.clone();
    let removed_c = removed.to_vec();
    let cursor_c = cursor.clone();
    let rejected_c = rejected.to_vec();
    let mutate = |state: &mut State| {
        for key in &done_c {
            state.sent.insert(key.clone(), true);
        }
        for play in &removed_c {
            state.sent.insert(format!("{}|remove", play.key()), true);
        }
        prune_sent(&mut state.sent);
        let marks = super::Marks::of(state.sent.keys());
        state.pending.retain(|p| {
            if !p.remove {
                if done_c.contains(&p.key()) {
                    return false;
                }
                return marks.watermark(&p.id).is_none_or(|t| p.at_ms > t);
            }
            !marks.tombstone(&p.id).is_some_and(|t| t >= p.at_ms)
                && !marks.watermark(&p.id).is_some_and(|t| t > p.at_ms)
        });
        if let Some(cursor) = &cursor_c {
            state.cursor = Some(cursor.clone());
        }
        let mut unresolved: Vec<Play> = Vec::new();
        for play in &rejected_c {
            if !unresolved.iter().any(|p| p.key() == play.key()) {
                unresolved.push(play.clone());
            }
        }
        state.unresolved = unresolved;
        state.last_error = if rejected_c.is_empty() {
            None
        } else {
            Some(format!("{} history item(s) were not accepted; they stay pending to retry.", rejected_c.len()))
        };
        state.last_sync = Some(store.now());
    };
    let check = |state: &State| {
        let marks = super::Marks::of(state.sent.keys());
        for key in &done_c {
            let Some((id, at)) = key.rsplit_once('|').and_then(|(id, at)| at.parse::<i64>().ok().map(|at| (id, at))) else {
                if !state.sent.contains_key(key) {
                    return false;
                }
                continue;
            };
            if marks.watermark(id).is_none_or(|t| t < at) {
                return false;
            }
        }
        for play in &removed_c {
            // A tombstone proves the removal was saved; a newer watch mark proves a later watch superseded it.
            let done = marks.tombstone(&play.identity()).is_some_and(|t| t >= play.at_ms)
                || marks.watermark(&play.identity()).is_some_and(|t| t > play.at_ms);
            if !done {
                return false;
            }
        }
        if let Some(cursor) = &cursor_c {
            if state.cursor.as_ref() != Some(cursor) {
                return false;
            }
        }
        true
    };
    let wrote = update_state(store, service, profile, seen, mutate, check)?;
    if wrote && !removed.is_empty() && seen.is_none_or(|seen| alive(store, service, profile, seen)) {
        store.put_unwatched(profile, removed)?;
    }
    Ok(())
}

fn confirmations(state: &State) -> BTreeSet<String> {
    state.pending.iter().filter(|p| p.remove && p.confirm && p.play().valid() && p.id == p.play().identity()).map(Pending::key).collect()
}

/// A different or missing watch needs a fresh confirmation. Forget just this request before any further
/// network call can fail, without claiming the service removed anything or clearing a local position.
fn expire(store: &dyn Store, service: Service, profile: &str, seen: u64, confirmed: &BTreeSet<String>, remove: &[Play]) -> Result<(), String> {
    let mut expired = confirmed.clone();
    for play in remove { expired.remove(&play.key()); }
    if expired.is_empty() { return Ok(()); }
    update_state(store, service, profile, Some(seen), |state| {
        state.pending.retain(|p| !p.remove || !p.confirm || !expired.contains(&p.key()));
    }, |state| confirmations(state).is_disjoint(&expired))?;
    Ok(())
}

/// Pull, reconcile, write the union to this profile's positions, then push new local plays and confirmed removals.
/// Both the service's pull/push and general state rewrites happen without holding a lock across network I/O.
pub(crate) fn sync_job(store: &dyn Store, service: Service, profile: &str, svc: &dyn HistoryService) -> Result<(), String> {
    if read_connection(store, service, profile).is_none() {
        return Ok(());
    }
    if !claim(store, service, profile) {
        return Ok(());
    }
    let seen = epoch(store, service, profile);
    let scope = store.scope();
    let before = {
        let lock = mutate_lock(scope, service, profile);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        read_state(store, service, profile)
    };
    // An unchanged delta can omit the whole title. Ask for the full history before considering a removal.
    let mut confirmed = confirmations(&before);
    let since = if confirmed.is_empty() { before.cursor.as_ref() } else { None };
    let pulled = match svc.pull(profile, since) {
        Ok(p) => p,
        Err(e) => {
            note_error(store, service, profile, &e, seen);
            return Err(e);
        }
    };
    if !alive(store, service, profile, seen) {
        return Ok(());
    }
    if !lease_valid(store, service, profile) {
        return Err("another device took over the sync".into());
    }
    let mut state = {
        let lock = mutate_lock(scope, service, profile);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        read_state(store, service, profile)
    };
    // Two devices can leave separate records for the same title. Resolve them before acting on either.
    if state.pending.iter().any(|p| p.remove) {
        state = merge_state(state, State::default());
    }
    let (local, position_marks) = local_plays(store, profile, &state);
    let sent: BTreeSet<String> = state.sent.keys().cloned().collect();
    // A request arriving during the pull needs its own check on the next pass.
    let current = confirmations(&state);
    confirmed.retain(|key| current.contains(key));
    let plan = reconcile(&local, &pulled, &sent, &confirmed);
    expire(store, service, profile, seen, &confirmed, &plan.remove)?;
    let mut remove = plan.remove.clone();
    if !plan.union.is_empty() {
        if !alive(store, service, profile, seen) {
            return Ok(());
        }
        store.put_watched(profile, &plan.union)?;
    }
    let mut cursor = pulled.cursor.clone();
    let mut rejected: Vec<Play> = Vec::new();
    let mut rejected_removals: Vec<Play> = Vec::new();
    let mut refreshed = Vec::new();
    if !plan.push.is_empty() {
        if !alive(store, service, profile, seen) {
            return Ok(());
        }
        if !lease_valid(store, service, profile) {
            return Err("another device took over the sync".into());
        }
        match svc.push(profile, &plan.push) {
            Ok(ack) => {
                if ack.cursor.is_some() {
                    cursor = ack.cursor;
                }
                rejected.extend(ack.rejected);
            }
            Err(e) => {
                note_error(store, service, profile, &e, seen);
                return Err(e);
            }
        }
    }
    // A slow push can straddle a rewatch. Recheck the titles against a fresh snapshot before deleting.
    if !remove.is_empty() && !plan.push.is_empty() {
        if !alive(store, service, profile, seen) { return Ok(()); }
        if !lease_valid(store, service, profile) { return Err("another device took over the sync".into()); }
        let fresh = svc.pull(profile, None).map_err(|e| {
            note_error(store, service, profile, &e, seen);
            e
        })?;
        let keys: BTreeSet<String> = remove.iter().map(Play::key).collect();
        let checked = reconcile(&local, &fresh, &sent, &keys);
        expire(store, service, profile, seen, &keys, &checked.remove)?;
        remove = checked.remove;
        if remove.len() != keys.len() && alive(store, service, profile, seen) {
            // Record the newly seen watches too, or an empty delta could push them back to the service.
            let titles: BTreeSet<String> = plan.remove.iter().map(Play::identity).collect();
            refreshed.extend(checked.union.into_iter().filter(|p| titles.contains(&p.identity())));
            if !refreshed.is_empty() { store.put_watched(profile, &refreshed)?; }
        }
    }
    if !remove.is_empty() {
        if !alive(store, service, profile, seen) {
            return Ok(());
        }
        if !lease_valid(store, service, profile) {
            return Err("another device took over the sync".into());
        }
        // A newer request or watch can arrive during the push or the account catch-up.
        let latest = {
            let write = write_lock(scope, service, profile);
            let _guard = write.lock().unwrap_or_else(|e| e.into_inner());
            if !alive(store, service, profile, seen) { return Ok(()); }
            let lock = mutate_lock(scope, service, profile);
            let _read = lock.lock().unwrap_or_else(|e| e.into_inner());
            merge_state(read_state(store, service, profile), State::default())
        };
        let (local, _) = local_plays(store, profile, &latest);
        let current = confirmations(&latest);
        remove.retain(|p| current.contains(&p.key()));
        if !remove.is_empty() {
            let keys: BTreeSet<String> = remove.iter().map(Play::key).collect();
            remove.retain(|p| !local.iter().any(|q| q.identity() == p.identity()));
            expire(store, service, profile, seen, &keys, &remove)?;
        }
    }
    if !remove.is_empty() {
        if !alive(store, service, profile, seen) { return Ok(()); }
        match svc.remove(profile, &remove) {
            Ok(ack) => {
                if ack.cursor.is_some() {
                    cursor = ack.cursor;
                }
                rejected_removals.extend(ack.rejected.iter().cloned());
                rejected.extend(ack.rejected);
            }
            Err(e) => {
                note_error(store, service, profile, &e, seen);
                return Err(e);
            }
        }
    }
    if !alive(store, service, profile, seen) {
        return Ok(());
    }
    if !lease_valid(store, service, profile) {
        return Err("another device took over the sync".into());
    }
    let rejected_keys: BTreeSet<String> = rejected.iter().map(Play::key).collect();
    let mut done: BTreeSet<String> = plan
        .push
        .iter()
        .chain(&refreshed)
        .chain(pulled.plays.iter().filter(|p| p.tmdb > 0 && p.at_ms >= 0))
        .chain(local.iter().filter(|p| p.tmdb > 0 && p.at_ms >= 0))
        .map(Play::key)
        .filter(|key| !rejected_keys.contains(key))
        .collect();
    for (play_key, marks) in &position_marks {
        if !rejected_keys.contains(play_key) {
            done.extend(marks.iter().cloned());
        }
    }
    remove.retain(|p| !rejected_removals.iter().any(|r| r.key() == p.key()));
    commit(store, service, profile, &done, &remove, cursor, &rejected, Some(seen))
}

/// Queue a local play (or a removal, confirmed only after the person said yes) without any network call except the
/// account record write; the trigger then starts the one-shot worker.
pub(crate) fn queue(store: &dyn Store, service: Service, profile: &str, play: &Play, remove: bool, confirm: bool) -> Result<(), String> {
    if play.tmdb <= 0 || play.at_ms < 0 {
        return Err("invalid play".into());
    }
    if read_connection(store, service, profile).is_none() {
        return Ok(());
    }
    let id = play.identity();
    let key = play.key();
    let pending = Pending::of(play, remove, confirm);
    let record = pending_record_key(&pending);
    let pp = pending_prefix(service, profile);
    if store.account() {
        let _ = store.catch_up();
    }
    let write = write_lock(store.scope(), service, profile);
    let _guard = write.lock().unwrap_or_else(|e| e.into_inner());
    if read_connection(store, service, profile).is_none() {
        return Ok(());
    }
    let batch = {
        let lock = mutate_lock(store.scope(), service, profile);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let state = read_state(store, service, profile);
        let marks = super::Marks::of(state.sent.keys());
        if remove {
            if marks.tombstone(&id).is_some_and(|t| t >= play.at_ms) {
                return Ok(());
            }
            if marks.watermark(&id).is_some_and(|t| t > play.at_ms) || state.pending.iter().any(|p| p.id == id && p.at_ms > play.at_ms) {
                return Ok(());
            }
            if !confirm && state.pending.iter().any(|p| p.remove && p.confirm && p.play() == *play) {
                return Ok(());
            }
        } else {
            let covered = marks.watermark(&id).is_some_and(|t| t >= play.at_ms) || state.sent.contains_key(&key);
            if covered || state.pending.iter().any(|p| (!p.remove && p.key() == key) || (p.remove && p.id == id && p.at_ms >= play.at_ms)) {
                return Ok(());
            }
        }
        let stale: Vec<String> = state
            .pending
            .iter()
            .filter(|p| p.id == id && (p.remove && p.at_ms < play.at_ms || remove && !p.remove && p.at_ms == play.at_ms))
            .map(|p| format!("{pp}{}", pending_record_key(p)))
            .collect();
        let value = serde_json::to_value(&pending).map_err(|e| e.to_string())?;
        SettingBatch { puts: vec![(format!("{pp}{record}"), value)], removes: stale }
    };
    store.change_settings(batch)
}

/// Disconnect one service: remove its connection, sync state and every pending and sent record, and stop workers.
pub(crate) fn disconnect(store: &dyn Store, service: Service, profile: &str) -> Result<(), String> {
    let lock = write_lock(store.scope(), service, profile);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut keys = vec![service.connection_key(profile), service.state_key(profile)];
    for prefix in [pending_prefix(service, profile), sent_prefix(service, profile)] {
        keys.extend(store.settings_with_prefix(&prefix).into_iter().map(|(k, _)| k));
    }
    bump_epoch(store, service, profile);
    store.change_settings(SettingBatch { puts: Vec::new(), removes: keys })
}

/// Forget a deleted profile's connections and sync states for both services.
pub(crate) fn forget_profile(store: &dyn Store, profile: &str) -> Result<(), String> {
    let scope = store.scope();
    let trakt_lock = write_lock(scope, Service::Trakt, profile);
    let simkl_lock = write_lock(scope, Service::Simkl, profile);
    let _trakt_guard = trakt_lock.lock().unwrap_or_else(|e| e.into_inner());
    let _simkl_guard = simkl_lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut keys = Vec::new();
    for service in [Service::Trakt, Service::Simkl] {
        keys.push(service.connection_key(profile));
        keys.push(service.state_key(profile));
        for prefix in [pending_prefix(service, profile), sent_prefix(service, profile)] {
            keys.extend(store.settings_with_prefix(&prefix).into_iter().map(|(k, _)| k));
        }
        bump_epoch(store, service, profile);
    }
    store.change_settings(SettingBatch { puts: Vec::new(), removes: keys })
}

/// Forget a deleted profile without needing a running core.
pub(crate) fn forget_link(link: &Arc<Link>, profile: &str) -> Result<(), String> {
    forget_profile(&LinkStore::from_link(link.clone()), profile)
}

/// What `trigger` starts: scan only, no request. Each connected profile+service gets one one-shot thread, and a
/// trigger arriving while that job runs sets `again` so its pending work is picked up before the thread exits.
pub(crate) fn trigger_on(
    store: Arc<dyn Store>,
    open: Arc<dyn Fn(Service, &str) -> Option<Box<dyn HistoryService>> + Send + Sync>,
    _why: &str,
) -> bool {
    let jobs = active_jobs(store.as_ref());
    if jobs.is_empty() {
        return false;
    }
    let scope = store.scope();
    let mut spawned = false;
    for (service, profile) in jobs {
        let key = (scope, service, profile.clone());
        let start = {
            let mut run = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
            if run.0.contains(&key) {
                run.1.insert(key.clone());
                false
            } else {
                run.0.insert(key.clone());
                true
            }
        };
        if !start {
            continue;
        }
        let (s, o, k) = (store.clone(), open.clone(), key.clone());
        let made = std::thread::Builder::new().name(format!("sync-{}", service.name())).spawn(move || {
            let (scope, service, profile) = k;
            loop {
                if let Some(svc) = o(service, &profile) {
                    if let Err(e) = sync_job(s.as_ref(), service, &profile, svc.as_ref()) {
                        eprintln!("integrations: {} for {}: {}", service.name(), profile, error_text(&e));
                    }
                }
                let again = {
                    let mut run = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
                    if run.1.remove(&(scope, service, profile.clone())) {
                        true
                    } else {
                        run.0.remove(&(scope, service, profile.clone()));
                        false
                    }
                };
                if !again {
                    break;
                }
            }
        });
        match made {
            Ok(_) => spawned = true,
            Err(e) => {
                let mut run = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
                run.0.remove(&key);
                run.1.remove(&key);
                eprintln!("integrations: couldn't start a sync worker: {e}");
            }
        }
    }
    spawned
}

/// The public state functions J9's routes can use without the trait: queue an event and forget a profile.
pub(crate) fn enqueue(core: &Arc<Core>, service: Service, profile: &str, play: &Play, remove: bool, confirm: bool) -> Result<(), String> {
    let store = LinkStore::new(core);
    let before = read_connection(&store, service, profile).is_some();
    let result = queue(&store, service, profile, play, remove, confirm);
    if result.is_ok() && before {
        super::trigger(core, "queue");
    }
    result
}

pub(crate) fn forget(core: &Arc<Core>, profile: &str) -> Result<(), String> {
    forget_profile(&LinkStore::new(core), profile)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct MemoryData {
        settings: BTreeMap<String, Value>,
        shared: BTreeMap<(String, String), Value>,
        positions: BTreeMap<String, Value>,
        now: i64,
        device: String,
        rank: i64,
        account: bool,
        profiles: BTreeSet<String>,
        fail_state_puts: usize,
        targets: BTreeMap<String, Target>,
        change_calls: usize,
        change_rows: usize,
        change_gate: Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
    }

    #[derive(Clone)]
    struct Memory(Arc<Mutex<MemoryData>>, usize);

    fn next_scope() -> usize {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    impl Memory {
        fn new(account: bool) -> Self {
            let mut d = MemoryData::default();
            d.now = 1_000_000;
            d.device = "device-a".into();
            d.rank = 3;
            d.account = account;
            d.profiles.insert("main".into());
            Memory(Arc::new(Mutex::new(d)), next_scope())
        }

        fn connect(&self, service: Service, profile: &str, token: &str) {
            let c = json!({ "token": token, "refresh": "refresh", "expiresAt": 0, "user": "sam" });
            self.0.lock().unwrap().settings.insert(service.connection_key(profile), c);
        }

        fn state(&self, service: Service, profile: &str) -> State {
            read_state(self, service, profile)
        }
    }

    impl Store for Memory {
        fn scope(&self) -> usize {
            self.1
        }

        fn setting(&self, key: &str) -> Option<Value> {
            self.0.lock().unwrap().settings.get(key).cloned()
        }

        fn settings_with_prefix(&self, prefix: &str) -> Vec<(String, Value)> {
            self.0.lock().unwrap().settings.iter().filter(|(k, _)| k.starts_with(prefix)).map(|(k, v)| (k.clone(), v.clone())).collect()
        }

        fn put_setting(&self, key: &str, value: Value) -> Result<(), String> {
            let mut d = self.0.lock().unwrap();
            if d.fail_state_puts > 0 {
                d.fail_state_puts -= 1;
                return Err("offline".into());
            }
            d.settings.insert(key.into(), value);
            Ok(())
        }

        fn remove_setting(&self, key: &str) -> Result<(), String> {
            self.0.lock().unwrap().settings.remove(key);
            Ok(())
        }

        fn change_settings(&self, batch: SettingBatch) -> Result<(), String> {
            let gate = {
                let mut d = self.0.lock().unwrap();
                d.change_calls += 1;
                d.change_rows += batch.puts.len() + batch.removes.len();
                d.change_gate.take()
            };
            if let Some((entered, release)) = gate {
                let _ = entered.send(());
                let _ = release.recv_timeout(std::time::Duration::from_secs(3));
            }
            for (key, value) in batch.puts {
                self.put_setting(&key, value)?;
            }
            for key in batch.removes {
                self.remove_setting(&key)?;
            }
            Ok(())
        }

        fn shared(&self, coll: &str, key: &str) -> Option<Value> {
            self.0.lock().unwrap().shared.get(&(coll.into(), key.into())).cloned()
        }

        fn put_shared(&self, coll: &str, key: &str, value: Value) -> Result<(), String> {
            self.0.lock().unwrap().shared.insert((coll.into(), key.into()), value);
            Ok(())
        }

        fn wp_for(&self, profile: &str) -> Vec<(String, Value)> {
            let prefix = format!("{profile}|");
            self.0.lock().unwrap().positions.iter().filter_map(|(k, v)| Some((k.strip_prefix(&prefix)?.to_string(), v.clone()))).collect()
        }

        fn put_watched(&self, profile: &str, plays: &[Play]) -> Result<(), String> {
            let mut d = self.0.lock().unwrap();
            for play in plays {
                let key = format!("{profile}|{}", wp_key(play));
                if d.positions.get(&key).and_then(|p| p["t"].as_i64()).unwrap_or(0) >= play.at_ms {
                    continue;
                }
                d.positions.insert(key, json!({ "p": 1, "d": 1, "t": play.at_ms }));
            }
            Ok(())
        }

        fn now(&self) -> i64 {
            self.0.lock().unwrap().now
        }

        fn device(&self) -> String {
            self.0.lock().unwrap().device.clone()
        }

        fn rank(&self) -> i64 {
            self.0.lock().unwrap().rank
        }

        fn account(&self) -> bool {
            self.0.lock().unwrap().account
        }

        fn profile_exists(&self, profile: &str) -> bool {
            self.0.lock().unwrap().profiles.contains(profile)
        }

        fn catch_up(&self) -> bool {
            true
        }

        fn target(&self, key: &str) -> Option<Target> {
            self.0.lock().unwrap().targets.get(key).copied()
        }

        fn put_unwatched(&self, profile: &str, plays: &[Play]) -> Result<(), String> {
            let mut d = self.0.lock().unwrap();
            for play in plays {
                let key = format!("{profile}|{}", wp_key(play));
                let Some(held) = d.positions.get(&key).cloned() else { continue };
                if held["t"].as_i64().unwrap_or(0) > play.at_ms {
                    continue;
                }
                let dur = held["d"].as_i64().filter(|d| *d > 0).unwrap_or(1);
                d.positions.insert(key, json!({ "p": 0, "d": dur, "t": play.at_ms.saturating_add(1) }));
            }
            Ok(())
        }
    }

    fn state_in(settings: &BTreeMap<String, Value>, service: Service, profile: &str) -> State {
        let mut state: State = settings.get(&service.state_key(profile)).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        let (pp, sp) = (pending_prefix(service, profile), sent_prefix(service, profile));
        for (key, value) in settings {
            if let Some(rk) = key.strip_prefix(&pp) {
                let Ok(p) = serde_json::from_value::<Pending>(value.clone()) else { continue };
                let mut replaced = false;
                for q in state.pending.iter_mut() {
                    if pending_record_key(q) == rk {
                        *q = p.clone();
                        replaced = true;
                        break;
                    }
                }
                if !replaced {
                    state.pending.push(p);
                }
            } else if let Some(mark) = key.strip_prefix(&sp) {
                if value.as_bool() == Some(true) {
                    state.sent.insert(mark.to_string(), true);
                }
            }
        }
        state
    }

    #[derive(Default)]
    struct NetData {
        settings: Mutex<BTreeMap<String, Value>>,
        shared: Mutex<BTreeMap<(String, String), Value>>,
        positions: Mutex<BTreeMap<String, Value>>,
    }

    /// Two devices sharing one account: each has its own cached copy until `catch_up` reads the account.
    #[derive(Clone)]
    struct Net(Arc<NetData>);

    impl Net {
        fn new() -> Self {
            Net(Arc::new(NetData::default()))
        }

        fn device(&self, name: &str, account: bool) -> Device {
            Device(Arc::new(DeviceData {
                net: self.0.clone(),
                scope: next_scope(),
                name: name.into(),
                rank: 3,
                account,
                now: 1_000_000,
                local_settings: Mutex::new(BTreeMap::new()),
                local_shared: Mutex::new(BTreeMap::new()),
                local_positions: Mutex::new(BTreeMap::new()),
                catch_up_ok: Mutex::new(true),
                on_catch_up: Mutex::new(None),
                targets: Mutex::new(BTreeMap::new()),
            }))
        }

        fn connect(&self, service: Service, profile: &str, token: &str) {
            let c = json!({ "token": token, "refresh": "refresh", "expiresAt": 0, "user": "sam" });
            self.0.settings.lock().unwrap().insert(service.connection_key(profile), c);
        }

        fn set_shared(&self, coll: &str, key: &str, value: Value) {
            self.0.shared.lock().unwrap().insert((coll.into(), key.into()), value);
        }

        fn shared(&self, coll: &str, key: &str) -> Option<Value> {
            self.0.shared.lock().unwrap().get(&(coll.into(), key.into())).cloned()
        }

        fn state(&self, service: Service, profile: &str) -> State {
            state_in(&self.0.settings.lock().unwrap(), service, profile)
        }
    }

    struct DeviceData {
        net: Arc<NetData>,
        scope: usize,
        name: String,
        rank: i64,
        account: bool,
        now: i64,
        local_settings: Mutex<BTreeMap<String, Value>>,
        local_shared: Mutex<BTreeMap<(String, String), Value>>,
        local_positions: Mutex<BTreeMap<String, Value>>,
        catch_up_ok: Mutex<bool>,
        on_catch_up: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        targets: Mutex<BTreeMap<String, Target>>,
    }

    #[derive(Clone)]
    struct Device(Arc<DeviceData>);

    impl Device {
        fn catch_up_ok(&self, ok: bool) {
            *self.0.catch_up_ok.lock().unwrap() = ok;
        }

        fn on_catch_up(&self, hook: impl FnOnce() + Send + 'static) {
            *self.0.on_catch_up.lock().unwrap() = Some(Box::new(hook));
        }

        fn state(&self, service: Service, profile: &str) -> State {
            read_state(self, service, profile)
        }
    }

    impl Store for Device {
        fn scope(&self) -> usize {
            self.0.scope
        }

        fn setting(&self, key: &str) -> Option<Value> {
            self.0.local_settings.lock().unwrap().get(key).cloned()
        }

        fn settings_with_prefix(&self, prefix: &str) -> Vec<(String, Value)> {
            self.0.local_settings.lock().unwrap().iter().filter(|(k, _)| k.starts_with(prefix)).map(|(k, v)| (k.clone(), v.clone())).collect()
        }

        fn put_setting(&self, key: &str, value: Value) -> Result<(), String> {
            self.0.local_settings.lock().unwrap().insert(key.into(), value.clone());
            self.0.net.settings.lock().unwrap().insert(key.into(), value);
            Ok(())
        }

        fn remove_setting(&self, key: &str) -> Result<(), String> {
            self.0.local_settings.lock().unwrap().remove(key);
            self.0.net.settings.lock().unwrap().remove(key);
            Ok(())
        }

        fn shared(&self, coll: &str, key: &str) -> Option<Value> {
            self.0.local_shared.lock().unwrap().get(&(coll.into(), key.into())).cloned()
        }

        fn put_shared(&self, coll: &str, key: &str, value: Value) -> Result<(), String> {
            self.0.local_shared.lock().unwrap().insert((coll.into(), key.into()), value.clone());
            self.0.net.shared.lock().unwrap().insert((coll.into(), key.into()), value);
            Ok(())
        }

        fn wp_for(&self, profile: &str) -> Vec<(String, Value)> {
            let prefix = format!("{profile}|");
            self.0.local_positions.lock().unwrap().iter().filter_map(|(k, v)| Some((k.strip_prefix(&prefix)?.to_string(), v.clone()))).collect()
        }

        fn put_watched(&self, profile: &str, plays: &[Play]) -> Result<(), String> {
            let mut local = self.0.local_positions.lock().unwrap();
            let mut remote = self.0.net.positions.lock().unwrap();
            for play in plays {
                let key = format!("{profile}|{}", wp_key(play));
                for map in [&mut *local, &mut *remote] {
                    if map.get(&key).and_then(|p| p["t"].as_i64()).unwrap_or(0) >= play.at_ms {
                        continue;
                    }
                    map.insert(key.clone(), json!({ "p": 1, "d": 1, "t": play.at_ms }));
                }
            }
            Ok(())
        }

        fn put_unwatched(&self, profile: &str, plays: &[Play]) -> Result<(), String> {
            let mut local = self.0.local_positions.lock().unwrap();
            let mut remote = self.0.net.positions.lock().unwrap();
            for play in plays {
                let key = format!("{profile}|{}", wp_key(play));
                for map in [&mut *local, &mut *remote] {
                    let Some(held) = map.get(&key).cloned() else { continue };
                    if held["t"].as_i64().unwrap_or(0) > play.at_ms {
                        continue;
                    }
                    let dur = held["d"].as_i64().filter(|d| *d > 0).unwrap_or(1);
                    map.insert(key.clone(), json!({ "p": 0, "d": dur, "t": play.at_ms.saturating_add(1) }));
                }
            }
            Ok(())
        }

        fn now(&self) -> i64 {
            self.0.now
        }

        fn device(&self) -> String {
            self.0.name.clone()
        }

        fn rank(&self) -> i64 {
            self.0.rank
        }

        fn account(&self) -> bool {
            self.0.account
        }

        fn profile_exists(&self, profile: &str) -> bool {
            profile == "main" || profile == "sam"
        }

        fn catch_up(&self) -> bool {
            if !*self.0.catch_up_ok.lock().unwrap() {
                return false;
            }
            *self.0.local_settings.lock().unwrap() = self.0.net.settings.lock().unwrap().clone();
            *self.0.local_shared.lock().unwrap() = self.0.net.shared.lock().unwrap().clone();
            *self.0.local_positions.lock().unwrap() = self.0.net.positions.lock().unwrap().clone();
            if let Some(hook) = self.0.on_catch_up.lock().unwrap().take() {
                hook();
            }
            true
        }

        fn target(&self, key: &str) -> Option<Target> {
            self.0.targets.lock().unwrap().get(key).copied()
        }
    }

    struct TestService {
        pulls: Mutex<usize>,
        pushes: Mutex<Vec<Vec<Play>>>,
        rejects: Mutex<Vec<Play>>,
        removes: Mutex<Vec<Vec<Play>>>,
        remote: Mutex<Vec<Play>>,
        offline: Mutex<bool>,
        on_pull: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        on_push: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        on_remove: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl TestService {
        fn new() -> Self {
            TestService {
                pulls: Mutex::new(0),
                pushes: Mutex::new(Vec::new()),
                rejects: Mutex::new(Vec::new()),
                removes: Mutex::new(Vec::new()),
                remote: Mutex::new(Vec::new()),
                offline: Mutex::new(false),
                on_pull: Mutex::new(None),
                on_push: Mutex::new(None),
                on_remove: Mutex::new(None),
            }
        }

        fn pull_count(&self) -> usize {
            *self.pulls.lock().unwrap()
        }

        fn push_count(&self) -> usize {
            self.pushes.lock().unwrap().len()
        }
    }

    impl HistoryService for TestService {
        fn pull(&self, _profile: &str, _cursor: Option<&Value>) -> Result<Pull, String> {
            if *self.offline.lock().unwrap() {
                return Err("offline".into());
            }
            *self.pulls.lock().unwrap() += 1;
            let hook = self.on_pull.lock().unwrap().take();
            if let Some(f) = hook {
                f();
            }
            Ok(Pull { plays: self.remote.lock().unwrap().clone(), cursor: None })
        }

        fn push(&self, _profile: &str, plays: &[Play]) -> Result<Ack, String> {
            if *self.offline.lock().unwrap() {
                return Err("offline".into());
            }
            let rejected = self.rejects.lock().unwrap().clone();
            let keep: Vec<Play> = plays.iter().filter(|p| !rejected.iter().any(|r| r.key() == p.key())).cloned().collect();
            let bad: Vec<Play> = plays.iter().filter(|p| rejected.iter().any(|r| r.key() == p.key())).cloned().collect();
            self.pushes.lock().unwrap().push(keep.clone());
            self.remote.lock().unwrap().extend_from_slice(&keep);
            if let Some(hook) = self.on_push.lock().unwrap().take() {
                hook();
            }
            Ok(Ack { cursor: None, rejected: bad })
        }

        fn remove(&self, _profile: &str, plays: &[Play]) -> Result<Ack, String> {
            if *self.offline.lock().unwrap() {
                return Err("offline".into());
            }
            self.removes.lock().unwrap().push(plays.to_vec());
            self.remote.lock().unwrap().retain(|p| !plays.iter().any(|r| r.identity() == p.identity()));
            if let Some(hook) = self.on_remove.lock().unwrap().take() {
                hook();
            }
            Ok(Ack::default())
        }
    }

    struct SharedTest(Arc<TestService>);

    impl HistoryService for SharedTest {
        fn pull(&self, profile: &str, cursor: Option<&Value>) -> Result<Pull, String> {
            HistoryService::pull(&*self.0, profile, cursor)
        }

        fn push(&self, profile: &str, plays: &[Play]) -> Result<Ack, String> {
            HistoryService::push(&*self.0, profile, plays)
        }

        fn remove(&self, profile: &str, plays: &[Play]) -> Result<Ack, String> {
            HistoryService::remove(&*self.0, profile, plays)
        }
    }

    struct Fake {
        memory: Memory,
        remote: Mutex<Vec<Play>>,
        empty_delta: bool,
        pushes: Mutex<Vec<Vec<Play>>>,
        removes: Mutex<Vec<Vec<Play>>>,
        offline: Mutex<bool>,
        lose_lease_on_pull: Mutex<bool>,
    }

    impl Fake {
        fn new(memory: Memory) -> Self {
            Fake {
                memory,
                remote: Mutex::new(Vec::new()),
                empty_delta: false,
                pushes: Mutex::new(Vec::new()),
                removes: Mutex::new(Vec::new()),
                offline: Mutex::new(false),
                lose_lease_on_pull: Mutex::new(false),
            }
        }

        fn push_count(&self) -> usize {
            self.pushes.lock().unwrap().len()
        }
    }

    impl HistoryService for Fake {
        fn pull(&self, _profile: &str, cursor: Option<&Value>) -> Result<Pull, String> {
            if *self.offline.lock().unwrap() {
                return Err("offline".into());
            }
            if std::mem::take(&mut *self.lose_lease_on_pull.lock().unwrap()) {
                let mut d = self.memory.0.lock().unwrap();
                let key = Service::Trakt.lease_key("main");
                d.now += 10 * LEASE_MS;
                let until = d.now + LEASE_MS;
                d.shared.insert(("lease".into(), key), json!({ "holder": "device-b", "rank": 3, "until": until }));
            }
            let plays = if self.empty_delta && cursor.is_some() { Vec::new() } else { self.remote.lock().unwrap().clone() };
            Ok(Pull { plays, cursor: Some(json!("c2")) })
        }

        fn push(&self, _profile: &str, plays: &[Play]) -> Result<Ack, String> {
            if *self.offline.lock().unwrap() {
                return Err("offline".into());
            }
            self.pushes.lock().unwrap().push(plays.to_vec());
            self.remote.lock().unwrap().extend_from_slice(plays);
            Ok(Ack { cursor: None, rejected: Vec::new() })
        }

        fn remove(&self, _profile: &str, plays: &[Play]) -> Result<Ack, String> {
            if *self.offline.lock().unwrap() {
                return Err("offline".into());
            }
            self.removes.lock().unwrap().push(plays.to_vec());
            self.remote.lock().unwrap().retain(|p| !plays.iter().any(|r| r.identity() == p.identity()));
            Ok(Ack { cursor: None, rejected: Vec::new() })
        }
    }

    fn film(tmdb: i64, at_ms: i64) -> Play {
        Play { tmdb, show: false, season: None, episode: None, at_ms }
    }

    fn temp_dir(label: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        std::env::temp_dir().join(format!("jasktv-{label}-{}-{}-{}", std::process::id(), crate::link::now_ms(), NEXT.fetch_add(1, Ordering::Relaxed)))
    }

    #[test]
    fn a_crash_after_the_ack_does_not_send_the_play_again() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        queue(&memory, Service::Trakt, "main", &film(1, 100), false, false).unwrap();
        memory.0.lock().unwrap().fail_state_puts = 1; // ack came back, state write crashes
        assert!(sync_job(&memory, Service::Trakt, "main", &fake).is_err());
        assert_eq!(fake.push_count(), 1);
        assert_eq!(memory.state(Service::Trakt, "main").pending.len(), 1);

        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.push_count(), 1, "pull already has the play, so it isn't pushed again");
        assert!(memory.state(Service::Trakt, "main").pending.is_empty());
        assert!(memory.state(Service::Trakt, "main").sent.contains_key(&film(1, 100).key()));
    }

    #[test]
    fn a_pending_play_waits_out_being_offline_and_is_sent_once() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        queue(&memory, Service::Trakt, "main", &film(2, 200), false, false).unwrap();
        *fake.offline.lock().unwrap() = true;
        assert!(sync_job(&memory, Service::Trakt, "main", &fake).is_err());
        assert_eq!(fake.push_count(), 0);
        assert_eq!(memory.state(Service::Trakt, "main").pending.len(), 1, "pending survived the offline try");

        *fake.offline.lock().unwrap() = false;
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.push_count(), 1);
        assert_eq!(fake.pushes.lock().unwrap()[0], vec![film(2, 200)]);
        assert!(memory.state(Service::Trakt, "main").pending.is_empty());
    }

    #[test]
    fn with_no_connection_a_trigger_starts_no_worker() {
        let memory = Memory::new(false);
        let called = Arc::new(Mutex::new(0usize));
        let hit = called.clone();
        let open: Arc<dyn Fn(Service, &str) -> Option<Box<dyn HistoryService>> + Send + Sync> =
            Arc::new(move |_, _| {
                *hit.lock().unwrap() += 1;
                None
            });
        assert!(!trigger_on(Arc::new(memory), open, "test"));
        assert_eq!(*called.lock().unwrap(), 0);
    }

    #[test]
    fn a_lease_that_expired_while_reading_does_not_let_the_old_owner_push() {
        let memory = Memory::new(true);
        memory.connect(Service::Trakt, "main", "secret");
        memory.0.lock().unwrap().shared.insert(
            ("lease".into(), Service::Trakt.lease_key("main")),
            json!({ "holder": "device-a", "rank": 3, "until": 2_000_000 }),
        );
        let fake = Fake::new(memory.clone());
        *fake.lose_lease_on_pull.lock().unwrap() = true;
        queue(&memory, Service::Trakt, "main", &film(3, 300), false, false).unwrap();
        assert!(sync_job(&memory, Service::Trakt, "main", &fake).is_err());
        assert_eq!(fake.push_count(), 0, "the expired owner must not push");
        assert_eq!(memory.state(Service::Trakt, "main").pending.len(), 1);
        assert_eq!(
            memory.0.lock().unwrap().shared.get(&("lease".into(), Service::Trakt.lease_key("main"))).unwrap()["holder"],
            "device-b"
        );
    }

    #[test]
    fn a_confirmed_removal_is_sent_once_and_not_resurrected_by_a_stale_pull() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        *fake.remote.lock().unwrap() = vec![film(4, 400)];
        queue(&memory, Service::Trakt, "main", &film(4, 400), true, true).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.removes.lock().unwrap().len(), 1);
        // A pull still returning the stale remote item must not add it back or ask to remove it again.
        *fake.remote.lock().unwrap() = vec![film(4, 400)];
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.removes.lock().unwrap().len(), 1);
        assert!(memory.wp_for("main").is_empty());
    }

    #[test]
    fn an_unconfirmed_removal_waits_in_pending_without_removing_or_pushing() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        *fake.remote.lock().unwrap() = vec![film(5, 500)];
        queue(&memory, Service::Trakt, "main", &film(5, 500), true, false).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert!(fake.removes.lock().unwrap().is_empty());
        assert_eq!(fake.push_count(), 0);
        assert_eq!(memory.state(Service::Trakt, "main").pending.len(), 1);
        assert_eq!(memory.wp_for("main")[0].0, "movie|tmdb|5", "the union kept the remote watch");
    }

    #[test]
    fn a_pulled_play_is_marked_sent_so_an_empty_delta_does_not_push_it_back() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        *fake.remote.lock().unwrap() = vec![film(2, 200)];
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert!(memory.state(Service::Trakt, "main").sent.contains_key(&film(2, 200).key()));
        assert_eq!(fake.push_count(), 0);
        *fake.remote.lock().unwrap() = Vec::new(); // the next delta has nothing new
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.push_count(), 0, "the imported play must not be pushed back");
    }

    #[test]
    fn a_confirmed_removal_is_sent_even_when_the_delta_pull_no_longer_has_it() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake { empty_delta: true, ..Fake::new(memory.clone()) };
        *fake.remote.lock().unwrap() = vec![film(4, 400)];
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap(); // saves a cursor
        assert!(fake.pull("main", memory.state(Service::Trakt, "main").cursor.as_ref()).unwrap().plays.is_empty());
        queue(&memory, Service::Trakt, "main", &film(4, 400), true, true).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.removes.lock().unwrap().len(), 1);
        assert_eq!(fake.removes.lock().unwrap()[0], vec![film(4, 400)]);
        assert!(memory.state(Service::Trakt, "main").pending.is_empty());
    }

    #[test]
    fn a_later_watch_elsewhere_is_not_deleted_by_an_old_tombstone() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        *fake.remote.lock().unwrap() = vec![film(4, 400)];
        queue(&memory, Service::Trakt, "main", &film(4, 400), true, true).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        *fake.remote.lock().unwrap() = vec![film(4, 900)];
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.removes.lock().unwrap().len(), 1, "only the confirmed removal was sent");
        assert_eq!(memory.wp_for("main")[0].1["t"], json!(900), "the later watch joins local watched state");
    }

    #[test]
    fn a_confirmed_removal_does_not_delete_a_watch_made_later_elsewhere() {
        let memory = Memory::new(true);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        *fake.remote.lock().unwrap() = vec![film(4, 900)];
        queue(&memory, Service::Trakt, "main", &film(4, 400), true, true).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert!(fake.removes.lock().unwrap().is_empty(), "the old confirmation must not delete a later watch at the service");
        assert_eq!(memory.wp_for("main")[0].1["t"], json!(900), "the later watch is kept");
        assert!(memory.state(Service::Trakt, "main").pending.is_empty(), "the stale removal is acknowledged, not left to retry");
    }

    #[test]
    fn a_later_local_watch_is_not_deleted_by_an_old_confirmed_removal() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        *fake.remote.lock().unwrap() = vec![film(4, 400)];
        memory.0.lock().unwrap().positions.insert("main|movie|tmdb|4".into(), json!({ "p": 1, "d": 1, "t": 900 }));
        queue(&memory, Service::Trakt, "main", &film(4, 400), true, true).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert!(fake.removes.lock().unwrap().is_empty(), "the old confirmation must not remove the later local watch");
        assert_eq!(*fake.pushes.lock().unwrap(), vec![vec![film(4, 900)]], "the later local watch is pushed");
        assert_eq!(memory.wp_for("main")[0].1["t"], json!(900), "the later local watch stays watched");
        assert!(memory.state(Service::Trakt, "main").pending.is_empty(), "the old confirmation is cleared");
    }

    #[test]
    fn sent_marks_keep_only_the_newest_per_title() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        queue(&memory, Service::Trakt, "main", &film(1, 100), false, false).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        queue(&memory, Service::Trakt, "main", &film(1, 200), false, false).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        let sent = memory.state(Service::Trakt, "main").sent;
        assert_eq!(sent.keys().cloned().collect::<Vec<_>>(), vec![film(1, 200).key()]);
    }

    #[test]
    fn queueing_for_a_disconnected_profile_writes_no_state() {
        let memory = Memory::new(false);
        queue(&memory, Service::Trakt, "main", &film(1, 100), false, false).unwrap();
        assert!(memory.setting(&Service::Trakt.state_key("main")).is_none());
    }

    #[test]
    fn pulled_positions_are_written_through_a_real_account_backed_link() {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (tell, got) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut len = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            let sent: Value = serde_json::from_slice(&body).unwrap();
            let accepted: Vec<Value> = sent["records"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(i, r)| json!({ "id": r["id"], "seq": i + 1 }))
                .collect();
            let reply = json!({ "seq": 1, "accepted": accepted, "stale": [], "rejected": [], "now": crate::link::now_ms() }).to_string();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
            let _ = tell.send(sent);
        });
        let dir = temp_dir("sync-link");
        std::fs::create_dir_all(&dir).unwrap();
        let key = [7u8; 32];
        let saved = json!({
            "access_secret": "secret", "server": url.clone(), "token": "t", "device_id": "id",
            "email": "e@example.invalid", "account_key": jasktv_engine::crypto::key_to_text(&key),
            "record_rev": 0, "tag": "12345678", "paired_clients": [], "paired_mesh_key": null,
            "pair_epoch": 0, "left": [], "ended_at": null
        });
        let path = dir.join("state.json");
        std::fs::write(&path, saved.to_string()).unwrap();
        let link = Link::load(path, &url, 7000, "full", vec![]);
        assert!(link.has_account());
        let store = LinkStore::from_link(link.clone());
        let play = film(2, 200);
        store.put_watched("main", &[play.clone(), film(3, 300)]).unwrap();
        assert_eq!(store.wp_for("main").len(), 2, "written locally at once");
        assert!(link.synced(|s| s.positions.contains_key("main|movie|tmdb|2") && s.positions.contains_key("main|movie|tmdb|3")));
        let sent = got.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
        assert_eq!(sent["records"].as_array().unwrap().len(), 2, "both records reached the account in one batch");
    }

    #[test]
    fn sync_state_changes_go_in_one_batch_outside_the_mutation_lock() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        memory.connect(Service::Simkl, "other", "secret");
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        memory.0.lock().unwrap().change_gate = Some((entered_tx, release_rx));
        let writer = {
            let memory = memory.clone();
            std::thread::spawn(move || {
                update_state(&memory, Service::Trakt, "main", None, |state| {
                    for i in 1..=120i64 {
                        state.sent.insert(film(i, 1_700_000_000_000).key(), true);
                    }
                }, |_| true)
            })
        };
        entered_rx.recv_timeout(std::time::Duration::from_secs(3)).expect("state batch write entered");
        // Another profile can write while the first batch is out at the account.
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let queuer = {
            let memory = memory.clone();
            std::thread::spawn(move || {
                let r = queue(&memory, Service::Simkl, "other", &film(9, 900), false, false);
                let _ = done_tx.send(r);
            })
        };
        let second = done_rx.recv_timeout(std::time::Duration::from_secs(1));
        let _ = release_tx.send(());
        writer.join().unwrap().unwrap();
        queuer.join().unwrap();
        assert!(matches!(&second, Ok(Ok(()))), "a second profile wrote while the first batch was waiting: {second:?}");
        let d = memory.0.lock().unwrap();
        assert_eq!(d.change_calls, 2, "one state write plus one queue record path used the batch op");
        assert!(d.change_rows >= 122, "the 120 sent marks and meta went in one batch");
        drop(d);
        assert_eq!(memory.state(Service::Trakt, "main").sent.len(), 120);
        assert_eq!(memory.state(Service::Simkl, "other").pending.len(), 1);
    }

    #[test]
    fn one_stores_state_write_does_not_wait_for_another_stores_account_write() {
        let a = Memory::new(false);
        a.connect(Service::Trakt, "main", "secret");
        let b = Memory::new(false);
        b.connect(Service::Trakt, "main", "secret");
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        a.0.lock().unwrap().change_gate = Some((entered_tx, release_rx));
        let writer = {
            let a = a.clone();
            std::thread::spawn(move || {
                update_state(&a, Service::Trakt, "main", None, |state| {
                    state.sent.insert(film(1, 100).key(), true);
                }, |_| true)
            })
        };
        entered_rx.recv_timeout(std::time::Duration::from_secs(3)).expect("store A's state write entered");
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let waiter = {
            let b = b.clone();
            std::thread::spawn(move || {
                let r = update_state(&b, Service::Trakt, "main", None, |state| {
                    state.sent.insert(film(2, 200).key(), true);
                }, |_| true);
                let _ = done_tx.send(r);
            })
        };
        let second = done_rx.recv_timeout(std::time::Duration::from_secs(1));
        let _ = release_tx.send(());
        writer.join().unwrap().unwrap();
        waiter.join().unwrap();
        assert!(matches!(second, Ok(Ok(true))), "store B wrote while store A waited on its account: {second:?}");
        assert!(a.state(Service::Trakt, "main").sent.contains_key(&film(1, 100).key()));
        assert!(b.state(Service::Trakt, "main").sent.contains_key(&film(2, 200).key()));
    }

    #[test]
    fn link_store_batches_state_puts_and_removals_to_the_account() {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_server = stop.clone();
        let posts = Arc::new(Mutex::new(Vec::<usize>::new()));
        let posts_server = posts.clone();
        let server = std::thread::spawn(move || {
            let mut seq = 0i64;
            while !stop_server.load(std::sync::atomic::Ordering::Acquire) {
                let (mut stream, _) = match listener.accept() {
                    Ok(x) => x,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                        continue;
                    }
                    Err(_) => break,
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                if reader.read_line(&mut first).is_err() { continue; }
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() { break; }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap_or(0);
                    }
                    if line == "\r\n" || line.is_empty() { break; }
                }
                let mut body = vec![0; length];
                if reader.read_exact(&mut body).is_err() { continue; }
                let is_post = first.starts_with("POST ");
                let reply = if is_post {
                    let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    let list = sent["records"].as_array().cloned().unwrap_or_default();
                    posts_server.lock().unwrap().push(list.len());
                    let accepted: Vec<Value> = list.iter().map(|r| {
                        seq += 1;
                        json!({ "id": r["id"], "seq": seq })
                    }).collect();
                    json!({ "seq": seq, "accepted": accepted, "stale": [], "rejected": [], "now": crate::link::now_ms() }).to_string()
                } else {
                    json!({ "seq": 0, "records": [], "more": false, "now": crate::link::now_ms() }).to_string()
                };
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
            }
        });
        let dir = temp_dir("sync-batch");
        std::fs::create_dir_all(&dir).unwrap();
        let key = [7u8; 32];
        let saved = json!({
            "access_secret": "secret", "server": url.clone(), "token": "t", "device_id": "id",
            "email": "e@example.invalid", "account_key": jasktv_engine::crypto::key_to_text(&key),
            "record_rev": 0, "tag": "12345678", "paired_clients": [], "paired_mesh_key": null,
            "pair_epoch": 0, "left": [], "ended_at": null
        });
        let path = dir.join("state.json");
        std::fs::write(&path, saved.to_string()).unwrap();
        let link = Link::load(path, &url, 7000, "full", vec![]);
        let store = LinkStore::from_link(link);
        update_state(&store, Service::Trakt, "main", None, |state| {
            for i in 1..=120i64 { state.sent.insert(film(i, 1_700_000_000_000).key(), true); }
        }, |_| true).unwrap();
        {
            let p = posts.lock().unwrap();
            assert!(p.len() <= 4, "120 sent marks + meta went in {} account requests", p.len());
            assert!(p.iter().all(|n| *n <= 50), "batches stay at fifty: {p:?}");
            assert!(p.iter().sum::<usize>() >= 121);
        }
        posts.lock().unwrap().clear();
        update_state(&store, Service::Trakt, "main", None, |state| {
            for i in 1..=60i64 { state.sent.remove(&film(i, 1_700_000_000_000).key()); }
        }, |_| true).unwrap();
        {
            let p = posts.lock().unwrap();
            assert!(p.len() <= 4, "60 removals + meta went in {} account requests", p.len());
            assert!(p.iter().all(|n| *n <= 50), "removal batches stay at fifty: {p:?}");
            assert_eq!(p.iter().sum::<usize>(), 61);
        }
        stop.store(true, std::sync::atomic::Ordering::Release);
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejected_history_entries_stay_pending_and_show_a_partial_result() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = TestService::new();
        queue(&memory, Service::Trakt, "main", &film(1, 100), false, false).unwrap();
        queue(&memory, Service::Trakt, "main", &film(2, 200), false, false).unwrap();
        *fake.rejects.lock().unwrap() = vec![film(2, 200)];
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        let state = memory.state(Service::Trakt, "main");
        assert_eq!(state.pending.iter().map(Pending::play).collect::<Vec<_>>(), vec![film(2, 200)], "only the rejected play stays pending");
        assert!(state.sent.contains_key(&film(1, 100).key()) && !state.sent.contains_key(&film(2, 200).key()), "only accepted entries are marked sent");
        assert_eq!(state.unresolved, vec![film(2, 200)]);
        assert!(state.last_error.as_deref().is_some_and(|e| e.contains("retry")), "a partial result tells the person to retry");

        fake.rejects.lock().unwrap().clear();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        let state = memory.state(Service::Trakt, "main");
        assert!(state.pending.is_empty() && state.unresolved.is_empty() && state.last_error.is_none());
        assert!(state.sent.contains_key(&film(2, 200).key()));
        assert_eq!(fake.pushes.lock().unwrap()[1], vec![film(2, 200)], "the retry sends only the unresolved entry");
    }

    #[test]
    fn a_rejected_watched_playlist_position_is_resolved_and_pushed_again_on_retry() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        memory.0.lock().unwrap().positions.insert("main|movie|uid|stream".into(), json!({ "p": 1, "d": 1, "t": 500 }));
        memory.0.lock().unwrap().targets.insert("movie|uid|stream".into(), (false, 42, None, None));
        let fake = TestService::new();
        *fake.rejects.lock().unwrap() = vec![film(42, 500)];
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        let state = memory.state(Service::Trakt, "main");
        assert_eq!(state.unresolved, vec![film(42, 500)]);
        assert!(!state.sent.contains_key(&position_mark("movie|uid|stream", 500)), "a rejected position must not be marked handled");
        assert!(state.last_error.as_deref().is_some_and(|e| e.contains("retry")));
        fake.rejects.lock().unwrap().clear();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        let state = memory.state(Service::Trakt, "main");
        assert!(state.unresolved.is_empty() && state.last_error.is_none());
        assert!(state.sent.contains_key(&film(42, 500).key()));
        assert!(state.sent.contains_key(&position_mark("movie|uid|stream", 500)));
        assert_eq!(fake.pushes.lock().unwrap().last().cloned(), Some(vec![film(42, 500)]), "the retry pushes the watched position again");
    }

    #[test]
    fn a_disconnect_during_a_state_write_leaves_no_state_or_marks_behind() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        memory.0.lock().unwrap().change_gate = Some((entered_tx, release_rx));
        let done: BTreeSet<String> = [film(1, 100).key()].into();
        let seen = epoch(&memory, Service::Trakt, "main");
        let m = memory.clone();
        let committer = std::thread::spawn(move || commit(&m, Service::Trakt, "main", &done, &[], None, &[], Some(seen)));
        entered_rx.recv_timeout(std::time::Duration::from_secs(3)).expect("state write entered");
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let m2 = memory.clone();
        let disconnector = std::thread::spawn(move || {
            let r = disconnect(&m2, Service::Trakt, "main");
            let _ = done_tx.send(r);
        });
        let _ = done_rx.recv_timeout(std::time::Duration::from_millis(200));
        let _ = release_tx.send(());
        committer.join().unwrap().unwrap();
        disconnector.join().unwrap();
        assert!(memory.setting(&Service::Trakt.state_key("main")).is_none(), "commit re-created state after disconnect");
        assert!(memory.state(Service::Trakt, "main").sent.is_empty());
    }

    #[test]
    fn a_disconnect_prevents_a_late_sync_error_from_writing_state() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let seen = epoch(&memory, Service::Trakt, "main");
        disconnect(&memory, Service::Trakt, "main").unwrap();
        note_error(&memory, Service::Trakt, "main", "offline", seen);
        assert!(memory.setting(&Service::Trakt.state_key("main")).is_none(), "an error for the old connection was written");
    }

    #[test]
    fn disconnecting_removes_pending_and_sent_records_and_stops_an_in_flight_sync() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "old");
        queue(&memory, Service::Trakt, "main", &film(1, 100), false, false).unwrap();
        memory.0.lock().unwrap().settings.insert(format!("{}Sent:main:{}", Service::Trakt.name(), film(9, 900).key()), json!(true));
        disconnect(&memory, Service::Trakt, "main").unwrap();
        assert!(memory.setting(&Service::Trakt.connection_key("main")).is_none());
        assert!(memory.setting(&Service::Trakt.state_key("main")).is_none());
        assert!(memory.settings_with_prefix(&pending_prefix(Service::Trakt, "main")).is_empty());
        assert!(memory.settings_with_prefix(&sent_prefix(Service::Trakt, "main")).is_empty(), "sent marks of the old account do not suppress the next account's upload");

        memory.connect(Service::Trakt, "main", "old");
        queue(&memory, Service::Trakt, "main", &film(1, 100), false, false).unwrap();
        let fake = TestService::new();
        let m = memory.clone();
        *fake.on_pull.lock().unwrap() = Some(Box::new(move || {
            disconnect(&m, Service::Trakt, "main").unwrap();
            m.connect(Service::Trakt, "main", "new");
            queue(&m, Service::Trakt, "main", &film(2, 200), false, false).unwrap();
        }));
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.push_count(), 0, "a worker opened before the disconnect must not send with the new connection");
        let state = memory.state(Service::Trakt, "main");
        assert_eq!(state.pending.iter().map(Pending::play).collect::<Vec<_>>(), vec![film(2, 200)]);
        assert!(state.sent.is_empty());
    }

    #[test]
    fn a_deleted_profiles_connections_and_state_are_removed() {
        let memory = Memory::new(true);
        memory.connect(Service::Trakt, "sam", "secret");
        memory.connect(Service::Simkl, "sam", "secret");
        queue(&memory, Service::Trakt, "sam", &film(6, 600), false, false).unwrap();
        queue(&memory, Service::Simkl, "sam", &film(6, 600), false, false).unwrap();
        memory.0.lock().unwrap().settings.insert(format!("{}Sent:sam:{}", Service::Simkl.name(), film(8, 800).key()), json!(true));
        assert_eq!(memory.state(Service::Trakt, "sam").pending.len(), 1);
        memory.0.lock().unwrap().change_calls = 0;
        forget_profile(&memory, "sam").unwrap();
        assert_eq!(memory.0.lock().unwrap().change_calls, 1, "forget removes all its records in one batch");
        for service in [Service::Trakt, Service::Simkl] {
            assert!(memory.setting(&service.connection_key("sam")).is_none());
            assert!(memory.setting(&service.state_key("sam")).is_none());
            assert!(memory.settings_with_prefix(&pending_prefix(service, "sam")).is_empty());
            assert!(memory.settings_with_prefix(&sent_prefix(service, "sam")).is_empty(), "sent records are removed too");
        }
    }

    #[test]
    fn an_old_local_copy_covered_by_a_newer_sent_mark_is_not_pushed_on_empty_deltas() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        memory.0.lock().unwrap().positions.insert("main|add|x|movie:5|pick".into(), json!({ "p": 1, "d": 1, "t": 100 }));
        *fake.remote.lock().unwrap() = vec![film(5, 200)];
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.push_count(), 0, "the remote watch is newer and is imported");
        assert!(memory.state(Service::Trakt, "main").sent.contains_key(&film(5, 200).key()));
        *fake.remote.lock().unwrap() = Vec::new();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.push_count(), 0, "the second sync has an empty delta and must not push the old local copy");
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.push_count(), 0, "the third sync still sees the newer mark covering the old copy");
    }

    #[test]
    fn a_pending_play_older_than_the_remote_watch_is_acknowledged_and_dropped() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        *fake.remote.lock().unwrap() = vec![film(3, 200)];
        queue(&memory, Service::Trakt, "main", &film(3, 100), false, false).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.push_count(), 0, "the older pending play is superseded by the remote watch");
        assert!(memory.state(Service::Trakt, "main").pending.is_empty(), "the superseded pending play is acknowledged");
        *fake.remote.lock().unwrap() = Vec::new();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.push_count(), 0, "an empty delta later must not push the old pending play");
    }

    #[test]
    fn a_stale_cache_does_not_take_a_lease_another_device_holds() {
        let net = Net::new();
        net.connect(Service::Trakt, "main", "secret");
        let a = net.device("device-a", true);
        a.catch_up();
        let key = Service::Trakt.lease_key("main");
        net.set_shared("lease", &key, json!({ "holder": "device-b", "rank": 3, "until": 1_000_000 + LEASE_MS }));
        let svc = TestService::new();
        sync_job(&a, Service::Trakt, "main", &svc).unwrap();
        assert_eq!(svc.pull_count(), 0, "the valid lease in the account blocks the stale local cache");
        assert_eq!(net.shared("lease", &key).unwrap()["holder"], "device-b");
    }

    #[test]
    fn an_old_owner_whose_lease_was_replaced_cannot_push() {
        let net = Net::new();
        net.connect(Service::Trakt, "main", "secret");
        let key = Service::Trakt.lease_key("main");
        net.set_shared("lease", &key, json!({ "holder": "device-a", "rank": 3, "until": 1_000_000 + LEASE_MS }));
        let a = net.device("device-a", true);
        a.catch_up();
        queue(&a, Service::Trakt, "main", &film(3, 300), false, false).unwrap();
        let svc = TestService::new();
        let net2 = net.clone();
        let lease = key.clone();
        *svc.on_pull.lock().unwrap() = Some(Box::new(move || {
            net2.set_shared("lease", &lease, json!({ "holder": "device-b", "rank": 3, "until": 1_000_000 + LEASE_MS + 1000 }));
        }));
        assert!(sync_job(&a, Service::Trakt, "main", &svc).is_err(), "the replaced owner must be stopped");
        assert_eq!(svc.push_count(), 0, "the old owner must not push after losing the lease in the account");
        assert_eq!(a.state(Service::Trakt, "main").pending.len(), 1);
    }

    #[test]
    fn ownership_is_not_assumed_when_the_account_cannot_be_read() {
        let net = Net::new();
        net.connect(Service::Trakt, "main", "secret");
        let a = net.device("device-a", true);
        a.catch_up();
        a.catch_up_ok(false);
        let svc = TestService::new();
        sync_job(&a, Service::Trakt, "main", &svc).unwrap();
        assert_eq!(svc.pull_count(), 0, "without a fresh account read no lease is taken");
        assert!(net.shared("lease", &Service::Trakt.lease_key("main")).is_none());
    }

    #[test]
    fn two_devices_queueing_on_the_same_account_keep_both_pending() {
        let net = Net::new();
        net.connect(Service::Trakt, "main", "secret");
        let a = net.device("device-a", true);
        let b = net.device("device-b", true);
        a.catch_up();
        b.catch_up();
        queue(&a, Service::Trakt, "main", &film(1, 100), false, false).unwrap();
        queue(&b, Service::Trakt, "main", &film(2, 200), false, false).unwrap();
        let state = net.state(Service::Trakt, "main");
        assert!(state.pending.iter().any(|p| p.key() == film(1, 100).key()), "the first device's queue survived the second write");
        assert!(state.pending.iter().any(|p| p.key() == film(2, 200).key()), "the second device's queue was merged in");
        a.catch_up();
        assert_eq!(a.state(Service::Trakt, "main").pending.len(), 2);
    }

    #[test]
    fn committing_a_sync_keeps_pending_queued_on_another_device() {
        let net = Net::new();
        net.connect(Service::Trakt, "main", "secret");
        let a = net.device("device-a", true);
        let b = net.device("device-b", true);
        a.catch_up();
        b.catch_up();
        queue(&b, Service::Trakt, "main", &film(2, 200), false, false).unwrap();
        let done: BTreeSet<String> = [film(1, 100).key()].into();
        commit(&a, Service::Trakt, "main", &done, &[], None, &[], None).unwrap();
        let state = net.state(Service::Trakt, "main");
        assert!(state.pending.iter().any(|p| p.key() == film(2, 200).key()), "pending queued elsewhere must not be overwritten by commit");
        assert!(state.sent.contains_key(&film(1, 100).key()), "the owner's acknowledged mark was saved");
    }

    #[test]
    fn a_confirmed_removal_clears_the_watched_position_and_its_union() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        *fake.remote.lock().unwrap() = vec![film(4, 400)];
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        let none = |_: &str| -> Option<Target> { None };
        assert!(memory.wp_for("main").iter().any(|(k, v)| wp_play(k, v, &none).is_some()), "the remote watch was imported");
        queue(&memory, Service::Trakt, "main", &film(4, 400), true, true).unwrap();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.removes.lock().unwrap().len(), 1);
        assert!(memory.state(Service::Trakt, "main").pending.is_empty());
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert!(memory.wp_for("main").iter().all(|(k, v)| wp_play(k, v, &none).is_none()), "the unwatched title is not finished locally any more");
        let state = memory.state(Service::Trakt, "main");
        let sent: BTreeSet<String> = state.sent.keys().cloned().collect();
        assert!(super::super::sent_watermark(&sent, "movie:4").is_some());
        assert!(super::super::reconcile(&[film(4, 400)], &Pull::default(), &sent, &BTreeSet::new()).union.is_empty());
    }

    #[test]
    fn a_show_play_without_season_or_episode_round_trips_through_positions() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let fake = Fake::new(memory.clone());
        let play = Play { tmdb: 7, show: true, season: None, episode: None, at_ms: 100 };
        *fake.remote.lock().unwrap() = vec![play.clone()];
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        let wp = memory.wp_for("main");
        assert_eq!(wp.len(), 1);
        assert_eq!(wp[0].0, "ep|tmdb|7|-|-", "absent season and episode are not encoded as S0E0");
        let none = |_: &str| -> Option<Target> { None };
        assert_eq!(wp_play(&wp[0].0, &wp[0].1, &none), Some(play.clone()));
        *fake.remote.lock().unwrap() = Vec::new();
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        assert_eq!(fake.push_count(), 0, "the imported show-level watch must not be pushed back as S0E0");
    }

    #[test]
    fn finished_playlist_and_own_positions_resolve_and_reach_push() {
        let memory = Memory::new(false);
        memory.connect(Service::Trakt, "main", "secret");
        let file = crate::media::MediaFile { id: "f1".into(), kind: "movie".into(), tmdb: Some(43), ..Default::default() };
        assert_eq!(target_of_file(&file), Some((false, 43, None, None)));
        {
            let mut d = memory.0.lock().unwrap();
            d.positions.insert("main|movie|pl|123".into(), json!({ "p": 100, "d": 100, "t": 500 }));
            d.targets.insert("movie|pl|123".into(), (false, 42, None, None));
            d.positions.insert("main|own:f1".into(), json!({ "p": 100, "d": 100, "t": 600 }));
            d.targets.insert("own:f1".into(), target_of_file(&file).unwrap());
        }
        let fake = Fake::new(memory.clone());
        sync_job(&memory, Service::Trakt, "main", &fake).unwrap();
        let pushes = fake.pushes.lock().unwrap();
        assert_eq!(pushes.len(), 1);
        assert!(pushes[0].contains(&film(42, 500)), "the playlist film reaches reconcile and push");
        assert!(pushes[0].contains(&film(43, 600)), "the owned film reaches reconcile and push");
    }

    #[test]
    fn a_cached_provider_series_answer_resolves_the_episode_number() {
        let answer = json!({ "episodes": { "1": [{ "id": 7, "episode_num": "2" }, { "id": "8", "season": 2, "episode_num": 3 }] } });
        assert_eq!(episode_in_answer(&answer, "7"), Some((1, 2)));
        assert_eq!(episode_in_answer(&answer, "8"), Some((2, 3)));
        assert_eq!(episode_in_answer(&answer, "9"), None);
        let cached = json!({ "id": "emby-1", "kind": "episode", "tmdb": 9, "season": 1, "episode": 2 });
        assert_eq!(target_of_cached_file(&cached, "emby-1"), Some((true, 9, Some(1), Some(2))));
        assert_eq!(target_of_cached_file(&cached, "emby-2"), None);
    }

    #[test]
    fn a_commit_keeps_a_pending_event_queued_on_another_device_mid_write() {
        let net = Net::new();
        net.connect(Service::Trakt, "main", "secret");
        let a = net.device("device-a", true);
        let b = net.device("device-b", true);
        a.catch_up();
        b.catch_up();
        let b_ = b.clone();
        a.on_catch_up(move || {
            queue(&b_, Service::Trakt, "main", &film(2, 200), false, false).unwrap();
        });
        let done: BTreeSet<String> = [film(1, 100).key()].into();
        commit(&a, Service::Trakt, "main", &done, &[], None, &[], None).unwrap();
        let state = net.state(Service::Trakt, "main");
        assert!(state.pending.iter().any(|p| p.key() == film(2, 200).key()), "the concurrently queued play survives commit's write");
        assert!(state.sent.contains_key(&film(1, 100).key()));
    }

    #[test]
    fn a_commit_keeps_a_newer_confirmed_removal_queued_while_it_removes() {
        let net = Net::new();
        net.connect(Service::Trakt, "main", "secret");
        let a = net.device("device-a", true);
        let b = net.device("device-b", true);
        a.catch_up();
        b.catch_up();
        a.0.net.positions.lock().unwrap().insert("main|movie|tmdb|4".into(), json!({ "p": 1, "d": 1, "t": 400 }));
        a.0.local_positions.lock().unwrap().insert("main|movie|tmdb|4".into(), json!({ "p": 1, "d": 1, "t": 400 }));
        queue(&a, Service::Trakt, "main", &film(4, 400), true, true).unwrap();
        let svc = TestService::new();
        *svc.remote.lock().unwrap() = vec![film(4, 400)];
        let b_ = b.clone();
        *svc.on_remove.lock().unwrap() = Some(Box::new(move || {
            queue(&b_, Service::Trakt, "main", &film(4, 700), true, true).unwrap();
        }));
        sync_job(&a, Service::Trakt, "main", &svc).unwrap();
        assert_eq!(svc.removes.lock().unwrap().len(), 1);
        let state = net.state(Service::Trakt, "main");
        assert!(state.pending.iter().any(|p| p.remove && p.id.as_str() == "movie:4" && p.at_ms == 700), "the newer confirmed removal stays pending");
        assert!(state.sent.contains_key(&format!("{}|remove", film(4, 400).key())));
    }

    #[test]
    fn cached_provider_files_and_matcher_rows_resolve_finished_plays_through_a_real_link_store() {
        use crate::provider::Provider;
        let base = temp_dir("integrations-resolve");
        let _ = std::fs::remove_dir_all(&base);
        for d in ["cache/provider", "cache/api/series", "cache/api", "media"] { std::fs::create_dir_all(base.join(d)).unwrap(); }
        let link = Link::load(base.join("state.json"), "", 0, "full", Vec::new());
        let provider = Provider::new(base.join("cache").join("provider"), link.clone(), false);
        let matcher = crate::matcher::Matcher::new(base.join("cache").join("core.db"), link.clone(), provider.clone(), false).unwrap();
        let services = Arc::new(crate::services::Services::new(base.join("services"), &[], 0));
        let core = Arc::new(crate::Core {
            account_panel: String::new(), listen: String::new(), tickets: Default::default(), hosts: Vec::new(),
            shared: crate::shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), base.join("cache")),
            guides: crate::guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), base.join("cache/guides")),
            status_now: std::sync::atomic::AtomicBool::new(false),
            search: crate::search::Search::new(crate::Config::default(), services.clone()),
            link: link.clone(), provider: provider.clone(), matcher: matcher.clone(), services,
            lan: crate::lanpeer::LanPeer::new(link.clone(), matcher.clone(), None), tv: Default::default(),
            images: Arc::new(crate::images::Images::new(base.join("cache/images"), 0)),
            meta: Arc::new(crate::meta::Meta::new(base.join("cache/meta"))),
            anime: crate::anime::Anime::nobody(&base.join("cache/meta/anilist")),
            library: None, media: Some(Arc::new(crate::media::Media::new(&base.join("media")))),
            api: crate::api::Api::new(base.join("cache/api")),
        });
        let uid = "uid1";
        let url = "http://provider.example";
        link.put_record("pl", uid, json!({ "kind": "XTREAM", "url": url, "username": "me", "password": "pw" })).unwrap();
        let source = crate::provider::source_key("XTREAM", url, "me");
        let src_dir = base.join("cache/provider").join(&source);
        std::fs::create_dir_all(&src_dir).unwrap();
        let mut vod = vec![
            json!({ "stream_id": 123, "name": "Matched Film", "tmdb_id": "42" }),
            json!({ "stream_id": 124, "name": "Provider Hint Film", "tmdb_id": "550" }),
        ];
        let mut series_rows = vec![json!({ "series_id": "88", "name": "Show", "tmdb_id": "777" })];
        for i in 0..4_000u32 {
            vod.push(json!({ "stream_id": 10_000 + i, "name": format!("Unrelated Film {i}"), "tmdb_id": format!("{}", 800_000 + i) }));
            series_rows.push(json!({ "series_id": format!("{}", 20_000 + i), "name": format!("Unrelated Show {i}"), "tmdb_id": format!("{}", 900_000 + i) }));
        }
        vod.push(json!({ "stream_id": 12401, "name": "Later Hint Film", "tmdb_id": "551" }));
        series_rows.push(json!({ "series_id": "8801", "name": "Later Show", "tmdb_id": "778" }));
        let vod_text = serde_json::to_vec(&vod).unwrap();
        let series_text = serde_json::to_vec(&series_rows).unwrap();
        let list_bytes = vod_text.len() + series_text.len();
        assert!(list_bytes > 400_000, "the cached lists are large enough to tell a partial read");
        std::fs::write(src_dir.join("get_vod_streams.json"), &vod_text).unwrap();
        std::fs::write(src_dir.join("get_series.json"), &series_text).unwrap();
        std::fs::write(base.join("cache/api/series").join(format!("{}-88.json", &source[..16])), json!({
            "episodes": { "1": [ { "id": "7", "episode_num": "2" } ] }
        }).to_string()).unwrap();
        std::fs::write(base.join("cache/api/series").join(format!("{}-8801.json", &source[..16])), json!({
            "episodes": { "1": [ { "id": "7", "episode_num": "3" } ] }
        }).to_string()).unwrap();
        matcher.with_db(|db| {
            db.execute(
                "INSERT INTO movie_identity_matches (source, streamId, evidence, tmdbId, confidence, provenance, candidateIds, changed) VALUES (?,?,?,?,?,?,?,?)",
                rusqlite::params![source.as_str(), "123", "fixture", 42i64, 1.0f64, "fp", "[]", 1i64],
            ).unwrap();
        });
        std::fs::write(base.join("cache/api").join("jellyfin-abc.json"), json!({
            "files": [ { "id": "jf-1", "kind": "episode", "tmdb": 9, "season": 1, "episode": 2 } ]
        }).to_string()).unwrap();
        std::fs::write(base.join("media").join("media.json"), json!({
            "folders": [], "files": [ { "id": "f1", "kind": "movie", "tmdb": 43 } ], "scanned": 0
        }).to_string()).unwrap();
        link.put_record("st", &Service::Trakt.connection_key("main"), json!({ "token": "secret", "refresh": "r", "expiresAt": 0, "user": "sam" })).unwrap();
        let store = LinkStore::with_base(&core, base.clone());
        // Finished positions written through Link's signed-out position API, then synced.
        for (key, value) in [
            (format!("main|movie|{uid}|123"), json!({ "p": 100, "d": 100, "t": 500 })),
            (format!("main|movie|{uid}|124"), json!({ "p": 100, "d": 100, "t": 600 })),
            (format!("main|movie|{uid}|12401"), json!({ "p": 100, "d": 100, "t": 610 })),
            (format!("main|ep|{uid}|88/7"), json!({ "p": 100, "d": 100, "t": 700 })),
            (format!("main|ep|{uid}|8801/7"), json!({ "p": 100, "d": 100, "t": 710 })),
            ("main|own:jf-1".into(), json!({ "p": 100, "d": 100, "t": 800 })),
            ("main|own:f1".into(), json!({ "p": 100, "d": 100, "t": 900 })),
        ] {
            link.put_positions(vec![(key, value)], |_| {});
        }
        let svc = TestService::new();
        reset_list_bytes_read();
        sync_job(&store, Service::Trakt, "main", &svc).unwrap();
        let read = list_bytes_read();
        sync_job(&store, Service::Trakt, "main", &svc).unwrap();
        let read_again = list_bytes_read() - read;
        assert_eq!(read, list_bytes, "each cached list is parsed once per sync pass, not once per position: read {read} of {list_bytes}");
        assert_eq!(read_again, 0, "the second sync has the sent marks and reads no cached list");
        let pushes = svc.pushes.lock().unwrap();
        assert_eq!(pushes.len(), 1, "resolved plays are pushed once, not again on the second sync");
        assert!(pushes[0].contains(&film(42, 500)), "matcher DB row resolves the playlist film");
        assert!(pushes[0].contains(&film(550, 600)), "cached provider VOD row resolves without a matcher row or key");
        assert!(pushes[0].contains(&film(551, 610)), "a later cached provider VOD row resolves from the same map");
        assert!(pushes[0].contains(&Play { tmdb: 777, show: true, season: Some(1), episode: Some(2), at_ms: 700 }), "series hint resolves without canonical_shows");
        assert!(pushes[0].contains(&Play { tmdb: 778, show: true, season: Some(1), episode: Some(3), at_ms: 710 }), "later series hint resolves from the same map");
        assert!(pushes[0].contains(&Play { tmdb: 9, show: true, season: Some(1), episode: Some(2), at_ms: 800 }), "cached media-server catalogue resolves own keys");
        assert!(pushes[0].contains(&film(43, 900)), "owned media.json resolves own keys");
        drop(pushes);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn loading_sync_state_reads_only_the_profiles_setting_keys() {
        let base = temp_dir("state-prefix");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let link = Link::load(base.join("state.json"), "", 0, "full", Vec::new());
        let pp = pending_prefix(Service::Trakt, "main");
        let sp = sent_prefix(Service::Trakt, "main");
        let mut rows: Vec<(String, Value)> = Vec::new();
        for i in 0..300u32 {
            rows.push((format!("a-unrelated-{i:04}"), json!({ "text": "kept" })));
        }
        for i in 0..200u32 {
            let p = Pending::of(&film(1 + i as i64, 100), false, false);
            rows.push((format!("{pp}{}", pending_record_key(&p)), serde_json::to_value(&p).unwrap()));
        }
        for i in 0..400u32 {
            rows.push((format!("{sp}movie:{}|100", 1 + i), json!(true)));
        }
        for i in 0..300u32 {
            rows.push((format!("zz-unrelated-{i:04}"), json!({ "text": "kept" })));
        }
        link.put_many("st", rows, |_| {}).unwrap();
        let store = LinkStore::from_link(link);
        reset_setting_keys_read();
        let state = read_state(&store, Service::Trakt, "main");
        let read = setting_keys_read();
        assert_eq!(state.pending.len(), 200);
        assert_eq!(state.sent.len(), 400);
        assert!(read <= 602, "loading one profile's sync state looked at {read} setting keys, not just its own");
        assert!(read >= 600, "the profile's setting keys were read through the range");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn loading_sync_state_keys_each_pending_record_once_not_once_per_record_already_loaded() {
        let base = temp_dir("state-pending");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let link = Link::load(base.join("state.json"), "", 0, "full", Vec::new());
        let pp = pending_prefix(Service::Trakt, "main");
        let mut old = State::default();
        for i in 1..=20_i64 {
            old.pending.push(Pending { confirm: true, ..Pending::of(&film(i, 100), false, false) });
        }
        let mut rows: Vec<(String, Value)> = vec![(Service::Trakt.state_key("main"), serde_json::to_value(&old).unwrap())];
        for i in 1..=200_i64 {
            let p = Pending::of(&film(i, 100), false, false);
            rows.push((format!("{pp}{}", pending_record_key(&p)), serde_json::to_value(&p).unwrap()));
        }
        link.put_many("st", rows, |_| {}).unwrap();
        let store = LinkStore::from_link(link);
        reset_pending_key_formats();
        let state = read_state(&store, Service::Trakt, "main");
        let formats = pending_key_formats();
        assert_eq!(state.pending.len(), 200, "old meta entries are replaced by their per-event records");
        assert!(state.pending.iter().all(|p| p.at_ms == 100 && !p.confirm), "the per-event record wins over the old meta copy");
        assert!((20..=40).contains(&formats), "loading 200 pending records formatted {formats} keys, not just the old meta ones");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn merging_history_parses_each_sent_mark_once_not_once_for_every_pending_play() {
        let mut base = State::default();
        let mut local = State::default();
        for i in 1..=200_i64 {
            local.sent.insert(format!("movie:{}|{}", 1000 + i, i), true);
        }
        local.sent.insert("movie:500|50|remove".into(), true);
        for i in 1..=40_i64 {
            base.pending.push(Pending::of(&film(i, 99_999), false, false));
            local.pending.push(Pending::of(&film(2000 + i, 99_999), false, false));
        }
        base.pending.push(Pending::of(&film(500, 50), true, true));
        super::super::reset_mark_parses();
        let merged = merge_state(base, local);
        let parsed = super::super::mark_parses();
        let sent = merged.sent.len();
        assert_eq!(sent, 201, "every distinct sent mark is kept");
        assert_eq!(merged.pending.len(), 80, "uncovered pending plays stay, a tombstoned removal is dropped");
        assert!(parsed <= sent * 2, "merging parsed {parsed} marks for {sent} sent marks and 81 pending plays");
    }

    #[test]
    fn another_stores_disconnect_does_not_stop_a_sync_job() {
        let a = Memory::new(false);
        a.connect(Service::Trakt, "main", "secret");
        let b = Memory::new(false);
        b.connect(Service::Trakt, "main", "secret");
        queue(&a, Service::Trakt, "main", &film(7, 700), false, false).unwrap();
        let svc = TestService::new();
        let b_ = b.clone();
        *svc.on_pull.lock().unwrap() = Some(Box::new(move || {
            disconnect(&b_, Service::Trakt, "main").unwrap();
        }));
        sync_job(&a, Service::Trakt, "main", &svc).unwrap();
        assert_eq!(svc.push_count(), 1, "another store's disconnect must not stop this worker");
        assert!(a.state(Service::Trakt, "main").pending.is_empty());
    }

    #[test]
    fn another_links_sign_in_does_not_stop_a_sync_job() {
        let root = temp_dir("state-invalidate");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let a = Link::load(root.join("a.json"), "", 0, "full", Vec::new());
        let b = Link::load(root.join("b.json"), "", 0, "full", Vec::new());
        let store = LinkStore::from_link(a);
        let conn = json!({ "token": "secret", "refresh": "refresh", "expiresAt": 0, "user": "sam" });
        store.put_setting(&Service::Trakt.connection_key("main"), conn).unwrap();
        queue(&store, Service::Trakt, "main", &film(12, 1200), false, false).unwrap();
        let svc = TestService::new();
        let b_ = b.clone();
        *svc.on_pull.lock().unwrap() = Some(Box::new(move || {
            invalidate(b_.as_ref(), Service::Trakt, "main");
        }));
        sync_job(&store, Service::Trakt, "main", &svc).unwrap();
        assert_eq!(svc.push_count(), 1, "another link's sign-in must not stop this worker");
        assert!(store.setting(&Service::Trakt.connection_key("main")).is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn each_store_gets_its_own_trigger_worker() {
        let a = Memory::new(false);
        a.connect(Service::Trakt, "main", "secret");
        queue(&a, Service::Trakt, "main", &film(21, 2100), false, false).unwrap();
        let b = Memory::new(false);
        b.connect(Service::Trakt, "main", "secret");
        queue(&b, Service::Trakt, "main", &film(22, 2200), false, false).unwrap();
        let svc_a = Arc::new(TestService::new());
        let svc_b = Arc::new(TestService::new());
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        *svc_a.on_pull.lock().unwrap() = Some(Box::new(move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv_timeout(std::time::Duration::from_secs(3));
        }));
        let (a_pushed_tx, a_pushed_rx) = std::sync::mpsc::channel();
        *svc_a.on_push.lock().unwrap() = Some(Box::new(move || {
            let _ = a_pushed_tx.send(());
        }));
        let (b_pushed_tx, b_pushed_rx) = std::sync::mpsc::channel();
        *svc_b.on_push.lock().unwrap() = Some(Box::new(move || {
            let _ = b_pushed_tx.send(());
        }));
        let calls = Arc::new(Mutex::new(0usize));
        let open: Arc<dyn Fn(Service, &str) -> Option<Box<dyn HistoryService>> + Send + Sync> = {
            let (a_svc, b_svc, calls) = (svc_a.clone(), svc_b.clone(), calls.clone());
            Arc::new(move |_, _| {
                let mut n = calls.lock().unwrap();
                *n += 1;
                let svc = if *n == 1 { a_svc.clone() } else { b_svc.clone() };
                Some(Box::new(SharedTest(svc)))
            })
        };
        assert!(trigger_on(Arc::new(a), open.clone(), "test"));
        entered_rx.recv_timeout(std::time::Duration::from_secs(3)).expect("store A's worker is pulling");
        let b_started = trigger_on(Arc::new(b), open, "test");
        let _ = release_tx.send(());
        assert!(b_started, "store B's trigger must start its own worker");
        let a_done = a_pushed_rx.recv_timeout(std::time::Duration::from_secs(3)).is_ok();
        let b_done = b_pushed_rx.recv_timeout(std::time::Duration::from_secs(3)).is_ok();
        assert!(a_done && b_done, "both stores' pending plays must be pushed");
        assert_eq!((svc_a.push_count(), svc_b.push_count()), (1, 1));
    }

    #[test]
    fn an_empty_delta_cannot_hide_a_rewatch_while_a_removal_waits_offline() {
        let memory = Memory::new(false);
        let service = Service::Trakt;
        memory.connect(service, "main", "test");
        let fake = Fake { empty_delta: true, ..Fake::new(memory.clone()) };
        *fake.remote.lock().unwrap() = vec![film(4, 400)];
        sync_job(&memory, service, "main", &fake).unwrap();
        queue(&memory, service, "main", &film(4, 400), true, true).unwrap();
        *fake.offline.lock().unwrap() = true;
        assert!(sync_job(&memory, service, "main", &fake).is_err());
        *fake.remote.lock().unwrap() = vec![film(4, 900)];
        *fake.offline.lock().unwrap() = false;
        for _ in 0..2 { sync_job(&memory, service, "main", &fake).unwrap(); }
        assert!(fake.removes.lock().unwrap().is_empty());
        assert_eq!(*fake.remote.lock().unwrap(), vec![film(4, 900)]);
        assert_eq!(memory.wp_for("main")[0].1["t"], json!(900));
        let state = memory.state(service, "main");
        assert!(state.pending.is_empty());
        assert_eq!(state.sent.keys().cloned().collect::<Vec<_>>(), vec![film(4, 900).key()]);
        queue(&memory, service, "main", &film(4, 900), true, true).unwrap();
        sync_job(&memory, service, "main", &fake).unwrap();
        assert_eq!(*fake.removes.lock().unwrap(), vec![vec![film(4, 900)]]);
    }

    #[test]
    fn a_missing_or_differently_dated_watch_is_neither_removed_nor_marked_removed() {
        for plays in [vec![], vec![film(4, 399)]] {
            let memory = Memory::new(false);
            let service = Service::Simkl;
            memory.connect(service, "main", "test");
            let svc = TestService::new();
            *svc.remote.lock().unwrap() = plays.clone();
            memory.put_watched("main", &[film(4, 400)]).unwrap();
            queue(&memory, service, "main", &film(4, 400), true, true).unwrap();
            sync_job(&memory, service, "main", &svc).unwrap();
            assert!(svc.removes.lock().unwrap().is_empty());
            assert_eq!(*svc.remote.lock().unwrap(), plays);
            assert_eq!(memory.wp_for("main")[0].1["p"], json!(1));
            let state = memory.state(service, "main");
            assert!(state.pending.is_empty());
            assert!(!state.sent.keys().any(|k| k.ends_with("|remove")));
        }
    }

    #[test]
    fn a_rewatch_during_an_unrelated_push_stops_a_title_removal() {
        let memory = Memory::new(false);
        let service = Service::Trakt;
        memory.connect(service, "main", "test");
        let svc = Arc::new(TestService::new());
        *svc.remote.lock().unwrap() = vec![film(4, 400)];
        queue(&memory, service, "main", &film(4, 400), true, true).unwrap();
        queue(&memory, service, "main", &film(5, 500), false, false).unwrap();
        let other = svc.clone();
        *svc.on_push.lock().unwrap() = Some(Box::new(move || {
            other.remote.lock().unwrap().push(film(4, 900));
        }));
        sync_job(&memory, service, "main", &*svc).unwrap();
        assert_eq!(svc.push_count(), 1);
        assert!(svc.removes.lock().unwrap().is_empty());
        assert!(svc.remote.lock().unwrap().contains(&film(4, 900)));
        assert!(memory.state(service, "main").pending.is_empty());
        assert!(memory.state(service, "main").sent.contains_key(&film(4, 900).key()));
        assert!(memory.wp_for("main").iter().any(|(_, p)| p["t"] == json!(900)));
    }

    #[test]
    fn a_merge_keeps_confirmation_only_for_the_same_removal_in_either_order() {
        let old = Pending::of(&film(4, 400), true, true);
        for at in [400, 700] {
            let request = Pending::of(&film(4, at), true, false);
            let a = State { pending: vec![old.clone()], ..State::default() };
            let b = State { pending: vec![request], ..State::default() };
            let expected = vec![Pending::of(&film(4, at), true, at == 400)];
            assert_eq!(merge_state(a.clone(), b.clone()).pending, expected);
            assert_eq!(merge_state(b, a).pending, expected);
        }
    }

    #[test]
    fn a_catch_up_cannot_lend_an_old_confirmation_to_a_newer_request() {
        let service = Service::Trakt;
        let net = Net::new();
        net.connect(service, "main", "test");
        let a = net.device("a", true);
        let b = net.device("b", true);
        a.catch_up();
        b.catch_up();
        queue(&a, service, "main", &film(4, 400), true, true).unwrap();
        queue(&b, service, "main", &film(4, 700), true, false).unwrap();
        assert!(a.state(service, "main").pending[0].confirm);
        commit(&a, service, "main", &BTreeSet::new(), &[], None, &[], None).unwrap();
        let svc = TestService::new();
        *svc.remote.lock().unwrap() = vec![film(4, 700)];
        sync_job(&a, service, "main", &svc).unwrap();
        assert!(svc.removes.lock().unwrap().is_empty());
        assert_eq!(net.state(service, "main").pending, vec![Pending::of(&film(4, 700), true, false)]);
        assert_eq!(*svc.remote.lock().unwrap(), vec![film(4, 700)]);
    }

    #[test]
    fn a_newer_unconfirmed_record_blocks_the_old_request_before_the_worker_sends_it() {
        let service = Service::Simkl;
        let net = Net::new();
        net.connect(service, "main", "test");
        let a = net.device("a", true);
        let b = net.device("b", true);
        a.catch_up();
        b.catch_up();
        b.catch_up_ok(false);
        queue(&a, service, "main", &film(4, 400), true, true).unwrap();
        queue(&b, service, "main", &film(4, 700), true, false).unwrap();
        assert_eq!(net.state(service, "main").pending.len(), 2);
        let svc = TestService::new();
        *svc.remote.lock().unwrap() = vec![film(4, 400)];
        sync_job(&a, service, "main", &svc).unwrap();
        assert!(svc.removes.lock().unwrap().is_empty());
        assert_eq!(net.state(service, "main").pending, vec![Pending::of(&film(4, 700), true, false)]);
        assert_eq!(a.wp_for("main")[0].1["t"], json!(400));
    }

    #[test]
    fn a_later_watch_retires_a_confirmation_before_and_after_the_watch_is_sent() {
        let old = State { pending: vec![Pending::of(&film(4, 400), true, true)], ..State::default() };
        let watch = Pending::of(&film(4, 900), false, false);
        let mut newer = State { pending: vec![watch.clone()], ..State::default() };
        assert_eq!(merge_state(old.clone(), newer.clone()).pending, vec![watch]);
        newer.sent.insert(film(4, 900).key(), true);
        assert!(merge_state(newer, old).pending.is_empty());
    }

    #[test]
    fn a_newer_request_during_a_push_cancels_the_planned_removal() {
        let memory = Memory::new(false);
        let service = Service::Trakt;
        memory.connect(service, "main", "test");
        let svc = TestService::new();
        *svc.remote.lock().unwrap() = vec![film(4, 400)];
        queue(&memory, service, "main", &film(4, 400), true, true).unwrap();
        queue(&memory, service, "main", &film(5, 500), false, false).unwrap();
        let other = memory.clone();
        *svc.on_push.lock().unwrap() = Some(Box::new(move || {
            queue(&other, service, "main", &film(4, 700), true, false).unwrap();
        }));
        sync_job(&memory, service, "main", &svc).unwrap();
        assert_eq!(svc.push_count(), 1);
        assert!(svc.removes.lock().unwrap().is_empty());
        assert_eq!(memory.state(service, "main").pending, vec![Pending::of(&film(4, 700), true, false)]);
        assert!(svc.remote.lock().unwrap().contains(&film(4, 400)));
    }

    #[test]
    fn an_old_request_cannot_erase_a_queued_rewatch_or_cancel_a_newer_removal() {
        let memory = Memory::new(false);
        let service = Service::Trakt;
        memory.connect(service, "main", "test");
        queue(&memory, service, "main", &film(4, 900), false, false).unwrap();
        queue(&memory, service, "main", &film(4, 400), true, true).unwrap();
        queue(&memory, service, "main", &film(5, 700), true, false).unwrap();
        queue(&memory, service, "main", &film(5, 400), false, false).unwrap();
        let svc = TestService::new();
        *svc.remote.lock().unwrap() = vec![film(4, 400), film(5, 700)];
        sync_job(&memory, service, "main", &svc).unwrap();
        assert_eq!(*svc.pushes.lock().unwrap(), vec![vec![film(4, 900)]]);
        assert!(svc.removes.lock().unwrap().is_empty());
        assert_eq!(memory.state(service, "main").pending, vec![Pending::of(&film(5, 700), true, false)]);
    }

    #[test]
    fn a_new_local_position_during_a_push_retires_the_old_confirmation() {
        let memory = Memory::new(false);
        let service = Service::Trakt;
        memory.connect(service, "main", "test");
        let svc = TestService::new();
        *svc.remote.lock().unwrap() = vec![film(4, 400)];
        queue(&memory, service, "main", &film(4, 400), true, true).unwrap();
        queue(&memory, service, "main", &film(5, 500), false, false).unwrap();
        let other = memory.clone();
        *svc.on_push.lock().unwrap() = Some(Box::new(move || {
            other.put_watched("main", &[film(4, 900)]).unwrap();
        }));
        sync_job(&memory, service, "main", &svc).unwrap();
        assert!(svc.removes.lock().unwrap().is_empty());
        assert!(memory.state(service, "main").pending.is_empty());
        sync_job(&memory, service, "main", &svc).unwrap();
        assert!(svc.removes.lock().unwrap().is_empty());
        assert_eq!(*svc.pushes.lock().unwrap(), vec![vec![film(5, 500)], vec![film(4, 900)]]);
    }

    #[test]
    fn a_record_with_another_watch_in_its_key_cannot_authorise_a_removal() {
        let memory = Memory::new(false);
        let service = Service::Trakt;
        memory.connect(service, "main", "test");
        let request = Pending::of(&film(4, 700), true, true);
        let key = format!("{}{}|remove", pending_prefix(service, "main"), film(4, 400).key());
        memory.put_setting(&key, serde_json::to_value(&request).unwrap()).unwrap();
        let svc = TestService::new();
        *svc.remote.lock().unwrap() = vec![film(4, 700)];
        sync_job(&memory, service, "main", &svc).unwrap();
        assert!(svc.removes.lock().unwrap().is_empty());
        assert_eq!(memory.wp_for("main")[0].1["t"], json!(700));
        assert!(!memory.state(service, "main").pending[0].confirm);
    }
}
