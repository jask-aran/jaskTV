//! Core keeps a copy of each Xtream playlist's big lists (films, series and their categories) and serves the same
//! bytes to devices, so the provider sees one download instead of one per device, and a new device loads its
//! library from the home network. Devices parse the lists with their own code, so nothing here can drift from the
//! app's rules.
//!
//! Also the live channel lists (refreshed every ten minutes, served only while under half an hour old: event channels
//! are renamed per event) and the guide (XMLTV, every six hours). Sign-in checks and per-title info stay direct.
//!
//! The provider allows one connection at a time. A refresh runs only when the account shows no active stream, has
//! hard deadlines, and never retries in a loop. Provider addresses carry the login, so errors never include them.

use crate::link::Link;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The cached actions, in refresh order (series first: they're smaller and come up first in the app too).
pub const ACTIONS: [&str; 4] = [
    "get_series_categories",
    "get_series",
    "get_vod_categories",
    "get_vod_streams",
];
pub const LIVE: [&str; 2] = ["get_live_categories", "get_live_streams"];
pub const GUIDE: &str = "xmltv";

/// How often each list is fetched, and how old a copy may be and still be served (older: devices go to the provider).
fn policy(action: &str) -> (Duration, Duration) {
    match action {
        // The whole live list is 22 MB: every 6 hours, for channels added or removed. Renamed event slots come from
        // the slot pass in between (see [Provider::run_slots]), so a copy stays good to serve for 8 hours.
        a if LIVE.contains(&a) => (Duration::from_secs(6 * 3600), Duration::from_secs(8 * 3600)),
        GUIDE => (
            Duration::from_secs(6 * 3600),
            Duration::from_secs(36 * 3600),
        ),
        _ => (
            Duration::from_secs(6 * 3600),
            Duration::from_secs(14 * 86400),
        ),
    }
}

fn all_actions() -> impl Iterator<Item = &'static str> {
    ACTIONS.into_iter().chain(LIVE).chain([GUIDE])
}

/// The lists each playlist kind keeps: Xtream everything; M3U and Stalker live only (as in the app,
/// whose VOD sync is Xtream-only), M3U with its declared guide if it has one.
fn actions_for_kind(kind: &str, url: &str) -> Vec<&'static str> {
    // Core's own, whose guide it makes itself.
    if crate::free::ours(url) { return vec![LIVE[0], LIVE[1], GUIDE]; }
    match kind {
        "M3U" => vec!["get_live_categories", "get_live_streams", GUIDE],
        "STALKER" => vec!["get_live_categories", "get_live_streams"],
        _ => all_actions().collect(),
    }
}

fn actions_for(p: &Playlist) -> Vec<&'static str> { actions_for_kind(&p.kind, &p.url) }
const BUSY_RETRY: Duration = Duration::from_secs(20 * 60);

#[derive(Clone, Default)]
#[cfg_attr(not(test), derive(serde::Serialize))]
pub struct ListState {
    pub fetched_at: i64,
    pub bytes: u64,
    pub items: usize,
    pub last_error: Option<String>,
}

#[cfg(test)]
thread_local! {
    static LIST_STATE_SERIALISED: std::cell::Cell<usize> = std::cell::Cell::new(0);
    static LOGIN_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn login_reads() -> usize { LOGIN_READS.with(|n| n.get()) }

#[cfg(test)]
pub(crate) fn reset_login_reads() { LOGIN_READS.with(|n| n.set(0)); }

#[cfg(test)]
impl serde::Serialize for ListState {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        LIST_STATE_SERIALISED.with(|n| n.set(n.get() + 1));
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("ListState", 4)?;
        s.serialize_field("fetched_at", &self.fetched_at)?;
        s.serialize_field("bytes", &self.bytes)?;
        s.serialize_field("items", &self.items)?;
        s.serialize_field("last_error", &self.last_error)?;
        s.end()
    }
}

#[cfg(test)]
pub(crate) fn list_state_serialised() -> usize {
    LIST_STATE_SERIALISED.with(|n| n.get())
}

#[cfg(test)]
pub(crate) fn reset_list_state_serialised() {
    LIST_STATE_SERIALISED.with(|n| n.set(0));
}

#[derive(Clone)]
struct Playlist {
    key: String,
    name: String,
    kind: String,
    url: String,
    username: String,
    password: String,
    mac: String,
    user_agent: String,
    epg_url: String,
}

/// An account's streams, as it said when asked.
struct Account {
    streams: usize,
    allowed: usize,
    /// When that was asked: what opened or closed since isn't in it.
    at: std::time::Instant,
}

pub struct Provider {
    pub deltas: Option<crate::deltas::Deltas>,
    force: std::sync::atomic::AtomicBool,
    live: bool,
    dir: PathBuf,
    link: Arc<Link>,
    state: Mutex<std::collections::BTreeMap<String, ListState>>,
    stalker: Mutex<std::collections::HashMap<String, (String, String, i64)>>,
    /// The live list that came with the other one, by (source key, action), until it's asked for (see `fetch_synthetic`).
    made: Mutex<std::collections::HashMap<(String, String), (Instant, Made)>>,
    /// What each account last said of its streams, by source key.
    accounts: Mutex<std::collections::HashMap<String, Account>>,
    counting: std::sync::atomic::AtomicBool,
    /// Held while a live list is fetched: Live TV and the list loop can both want one at once.
    live_fetch: Mutex<()>,
    /// When Live TV last asked for the event slots, and when they were last brought up to date (see `follow_slots`).
    slots_asked: std::sync::atomic::AtomicI64,
    /// The followed sports' names and the viewer's countries: whose event categories are read first.
    slots_first: Mutex<(Vec<String>, Vec<String>)>,
    slots_done: std::sync::atomic::AtomicI64,
    /// When they were last read from the provider, not copied.
    slots_read: std::sync::atomic::AtomicI64,
    slots_version: std::sync::atomic::AtomicU64,
    /// The slot pass rests here until someone looks at Live TV and the slots are due.
    slots_wake: Mutex<()>,
    slots_cv: std::sync::Condvar,
    /// Goes up when a playlist's films or shows have come and aren't what they were.
    vod_version: std::sync::atomic::AtomicU64,
    /// Held while the VOD version moves and waited on by the catalogue loop, so it sleeps until the lists change.
    vod_wait: Mutex<()>,
    vod_cv: std::sync::Condvar,
    #[cfg(test)]
    vod_checks: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    slot_rests: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    status_calls: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    stamp_calls: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    playlist_copies: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    list_checks: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    deferral_checks: std::sync::atomic::AtomicUsize,
    /// Per source: the server's time to ask for changes from next, and the list those go on top of.
    slots_from: Mutex<std::collections::HashMap<String, (i64, String)>>,
}

impl Provider {
    /// [live]: also keep the live lists (every ten minutes). A helper doesn't: fewer provider requests from afar.
    pub fn new(dir: PathBuf, link: Arc<Link>, live: bool) -> Arc<Self> {
        let _ = std::fs::create_dir_all(&dir);
        let mut state = std::collections::BTreeMap::new();
        // What's on disk from before a restart.
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for source in entries.flatten() {
                for action in all_actions() {
                    let p = source.path().join(file_name(action));
                    if let Ok(meta) = std::fs::metadata(&p) {
                        let fetched_at = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                            .map(|d| d.as_millis() as i64)
                            .unwrap_or(0);
                        let items = std::fs::read_to_string(p.with_extension("count"))
                            .ok()
                            .and_then(|t| t.trim().parse().ok())
                            .unwrap_or(0);
                        state.insert(
                            format!("{}/{action}", source.file_name().to_string_lossy()),
                            ListState {
                                fetched_at,
                                bytes: meta.len(),
                                items,
                                last_error: None,
                            },
                        );
                    }
                }
            }
        }
        // The history of changes is for devices that copy lists from here. A core inside an app has no such devices:
        // it follows the live list only (for the slot pass), in a file of its own, and drops the whole history
        // (some 470 MB on a TV) that it kept before.
        let history = if link.in_app() {
            for old in ["deltas.db", "deltas.db-wal", "deltas.db-shm"] {
                let _ = std::fs::remove_file(dir.join(old));
            }
            "live-changes.db"
        } else {
            "deltas.db"
        };
        let deltas = crate::deltas::Deltas::open(&dir.join(history))
            .map_err(|e| eprintln!("provider: change tracking off: {e}"))
            .ok();
        // Live tracking started again: fetch the live list now, so the slot pass has something to work from.
        if deltas.as_ref().is_some_and(|d| d.live_reset) {
            state.retain(|k: &String, _| !k.ends_with("/get_live_streams"));
        }
        Arc::new(Provider {
            deltas,
            force: std::sync::atomic::AtomicBool::new(false),
            live,
            dir,
            link,
            state: Mutex::new(state),
            stalker: Mutex::new(std::collections::HashMap::new()),
            made: Default::default(),
            accounts: Default::default(),
            counting: Default::default(),
            live_fetch: Default::default(),
            slots_asked: Default::default(),
            slots_first: Default::default(),
            slots_done: Default::default(),
            slots_read: Default::default(),
            slots_version: Default::default(),
            slots_wake: Mutex::new(()),
            slots_cv: std::sync::Condvar::new(),
            vod_version: Default::default(),
            vod_wait: Mutex::new(()),
            vod_cv: std::sync::Condvar::new(),
            #[cfg(test)]
            vod_checks: Default::default(),
            #[cfg(test)]
            slot_rests: Default::default(),
            #[cfg(test)]
            status_calls: Default::default(),
            #[cfg(test)]
            stamp_calls: Default::default(),
            #[cfg(test)]
            playlist_copies: Default::default(),
            #[cfg(test)]
            list_checks: Default::default(),
            #[cfg(test)]
            deferral_checks: Default::default(),
            slots_from: Default::default(),
        })
    }

    pub fn status(&self) -> Value {
        #[cfg(test)]
        self.status_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        serde_json::to_value(&*self.state.lock().unwrap()).unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn status_calls(&self) -> usize {
        self.status_calls.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn reset_status_calls(&self) {
        self.status_calls.store(0, std::sync::atomic::Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn stamp_calls(&self) -> usize {
        self.stamp_calls.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    fn playlist_copies(&self) -> usize {
        self.playlist_copies.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    fn list_checks(&self) -> usize {
        self.list_checks.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    fn deferral_checks(&self) -> usize {
        self.deferral_checks.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn reset_stamp_calls(&self) {
        self.stamp_calls.store(0, std::sync::atomic::Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn vod_checks(&self) -> usize {
        self.vod_checks.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn put_list_for_test(&self, key: &str, fetched_at: i64, bytes: u64, items: usize) {
        self.state.lock().unwrap().insert(
            key.into(),
            ListState { fetched_at, bytes, items, last_error: None },
        );
    }

    #[cfg(test)]
    pub(crate) fn vod_moved_for_test(&self) {
        self.vod_moved();
    }

    /// A condvar wake that moves nothing: a wait must rest again rather than count it as the lists moving.
    #[cfg(test)]
    pub(crate) fn spurious_vod_wake_for_test(&self) {
        let _wait = self.vod_wait.lock().unwrap_or_else(|e| e.into_inner());
        self.vod_cv.notify_all();
    }

    /// A stamp of the provider's VOD lists (source, bytes, items and fetch time), for a waiter to notice a copy
    /// finished without serialising the whole status on every look.
    pub fn vod_stamp(&self) -> String {
        #[cfg(test)]
        self.stamp_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let state = self.state.lock().unwrap();
        let mut parts: Vec<String> = state
            .iter()
            .filter(|(k, _)| k.ends_with("/get_vod_streams") || k.ends_with("/get_series"))
            .map(|(k, s)| format!("{k}:{}:{}:{}", s.bytes, s.items, s.fetched_at))
            .collect();
        parts.sort();
        parts.join(",")
    }

    /// How many channels, films and shows a playlist has, once each list is here, and why its first missing one wouldn't come.
    pub fn counts(&self, source: &str) -> Value {
        let state = self.state.lock().unwrap();
        let of = |action: &str| state.get(&format!("{source}/{action}"));
        let n = |action: &str| of(action).filter(|s| s.fetched_at > 0).map(|s| s.items);
        let why = ["get_live_streams", "get_vod_streams", "get_series"].iter().find_map(|a| of(a).filter(|s| s.fetched_at == 0)?.last_error.clone());
        json!({ "channels": n("get_live_streams"), "films": n("get_vod_streams"), "shows": n("get_series"), "problem": why })
    }

    /// A cached list's file, for serving: only while it's fresh enough for its kind (see [policy]).
    pub fn file(&self, source_key: &str, action: &str) -> Option<PathBuf> {
        let p = self.cached_file(source_key, action)?;
        let age = std::fs::metadata(&p)
            .ok()?
            .modified()
            .ok()?
            .elapsed()
            .unwrap_or_default();
        (age < policy(action).1).then_some(p)
    }

    /// The local UI can browse the last successful copy while a refresh is pending.
    /// The device-copy endpoint still requires a fresh file.
    pub(crate) fn cached_file(&self, source_key: &str, action: &str) -> Option<PathBuf> {
        if source_key.len() != 64
            || !source_key.bytes().all(|b| b.is_ascii_hexdigit())
            || !all_actions().any(|a| a == action)
        {
            return None;
        }
        let p = self.dir.join(source_key).join(file_name(action));
        p.is_file().then_some(p)
    }

    /// Content stamp of a cached list: (bytes, sha256 hex of its bytes). A stamp written at fetch
    /// time is trusted when its recorded length matches the file; a list cached before stamps
    /// existed (or whose stamp was lost) is hashed once here and its stamp backfilled, so callers
    /// can tell "refetched byte-identical" from "changed" by content alone — never by mtime, which
    /// moves on every download even when nothing in the list did.
    pub(crate) fn content_stamp(&self, source_key: &str, action: &str) -> Option<(u64, String)> {
        // The last successful copy, fresh or stale: the published index is built from whatever
        // the matcher last ingested, so its identity must not change merely because a copy's
        // freshness window elapsed before a sync replaced it.
        let p = self.cached_file(source_key, action)?;
        let meta = std::fs::metadata(&p).ok()?;
        let (len, dir) = (meta.len(), p.parent()?.to_path_buf());
        if let Some((recorded, hex)) = read_stamp(&stamp_path(&dir, action)) {
            if recorded == len {
                return Some((len, hex));
            }
        }
        match hash_file(&p) {
            Ok(hex) => {
                let _ = write_stamp(&dir, action, len, &hex);
                Some((len, hex))
            }
            // Hashing failed (I/O): fall back to the mtime tag, which still moves when the
            // file is replaced, so a failed read degrades to the old behaviour, not silence.
            Err(_) => {
                let at = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(0);
                Some((len, format!("mtime:{at}")))
            }
        }
    }

    /// Keys of the playlists core keeps lists for (every kind).
    pub fn sources(&self) -> Vec<String> {
        self.playlists().into_iter().map(|p| p.key).collect()
    }

    /// Xtream sources only: the ones with film/series lists to match and snapshot (M3U and Stalker are live-only).
    pub fn vod_sources(&self) -> Vec<String> {
        self.playlists()
            .into_iter()
            .filter(|p| p.kind == "XTREAM")
            .map(|p| p.key)
            .collect()
    }

    /// Whether every playlist's film and show lists are here, or were tried for and wouldn't come.
    /// `within`: and no older than that.
    pub fn vod_lists_in(&self, within: Option<Duration>) -> bool {
        let since = within.map_or(0, |d| now_ms() - d.as_millis() as i64);
        let state = self.state.lock().unwrap().clone();
        let tried = |id: &str| state.get(id).is_some_and(|s| s.last_error.is_some());
        self.vod_sources().iter().all(|s| ["get_vod_streams", "get_series"].iter().all(|a| (self.cached_file(s, a).is_some() && (since == 0 || state.get(&format!("{s}/{a}")).is_some_and(|l| l.fetched_at >= since))) || tried(&format!("{s}/{a}"))))
    }

    /// Whether a playlist of any kind has a list of channels, films or shows that was never here and wasn't tried for.
    fn awaited(&self) -> bool {
        let lists: Vec<(String, Vec<&'static str>)> = self.link.synced(|s| {
            s.every_playlist().values().filter_map(|p| {
                let text = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("");
                let (kind, url, username) = (text("kind"), text("url"), text("username"));
                if !matches!(kind, "XTREAM" | "M3U" | "STALKER") || p.get("enabled").and_then(Value::as_bool) == Some(false) { return None; }
                let key = source_key(kind, url, username);
                let actions: Vec<&'static str> = actions_for_kind(kind, url).into_iter().filter(|a| *a != GUIDE && (self.live || !LIVE.contains(a))).collect();
                (!actions.is_empty()).then_some((key, actions))
            }).collect()
        });
        for (key, actions) in lists {
            for a in actions {
                if self.cached_file(&key, a).is_none() {
                    let state = self.state.lock().unwrap();
                    if !state.get(&format!("{key}/{a}")).is_some_and(|s| s.last_error.is_some()) { return true; }
                }
            }
        }
        false
    }

    /// Whether the enabled playlists are still the ones `keys` names, read without copying their credentials.
    fn same_playlists(&self, keys: &[String]) -> bool {
        #[cfg(test)]
        self.list_checks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.link.synced(|s| {
            let mut n = 0;
            for p in s.every_playlist().values() {
                let text = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("");
                let (kind, url, username) = (text("kind"), text("url"), text("username"));
                if !matches!(kind, "XTREAM" | "M3U" | "STALKER") || p.get("enabled").and_then(Value::as_bool) == Some(false) { continue; }
                if keys.get(n).is_none_or(|k| !source_key_is(k, kind, url, username)) { return false; }
                n += 1;
            }
            n == keys.len()
        })
    }

    /// Each playlist's key and name, for showing its lists.
    pub fn names(&self) -> std::collections::HashMap<String, String> {
        self.playlists()
            .into_iter()
            .map(|p| (p.key, p.name))
            .collect()
    }

    fn playlists(&self) -> Vec<Playlist> {
        #[cfg(test)]
        self.playlist_copies.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.link.synced(|s| {
            s.every_playlist()
                .values()
                .filter_map(|p| {
                    let text = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                    let kind = text("kind");
                    if !matches!(kind.as_str(), "XTREAM" | "M3U" | "STALKER")
                        || p.get("enabled").and_then(Value::as_bool) == Some(false)
                    {
                        return None;
                    }
                    let url = text("url");
                    let username = text("username");
                    Some(Playlist {
                        key: source_key(&kind, &url, &username),
                        name: text("name"),
                        kind,
                        url: url.trim_end_matches('/').to_string(),
                        username,
                        password: text("password"),
                        mac: text("macAddress"),
                        user_agent: text("userAgent"),
                        epg_url: text("epgUrl"),
                    })
                })
                .collect()
        })
    }

    /// Embedded Android (Fire TV/phone): this core shares the UI's four weak cores, so its
    /// background passes start later and spread thinner than on a desktop/server core,
    /// where nothing else needs the CPU.
    fn embedded_android(&self) -> bool {
        self.link.in_app() && cfg!(target_os = "android")
    }

    /// Sleeps out a startup deferral ([run]'s first pass), ending it at once when
    /// a sign-in transition lands meanwhile (see [Link::sign_in_epoch]): a core
    /// that just joined the account must copy its lists now, not ten minutes in.
    /// An ordinary relaunch (already signed in, epoch never moves) waits in full.
    fn wait_out_deferral(&self, epoch: u64, span: Duration) {
        let started = Instant::now();
        loop {
            let seen = self.link.data_epoch();
            if crate::link::deferral_over(
                epoch,
                self.link.sign_in_epoch(),
                started.elapsed(),
                span,
            ) {
                break;
            }
            // Lists that aren't here at all are what the person is waiting for.
            if self.link.in_app() {
                #[cfg(test)]
                self.deferral_checks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if self.awaited() {
                    break;
                }
            }
            let left = span.saturating_sub(started.elapsed());
            if left.is_zero() {
                break;
            }
            self.link.wait_data_change(seen, left);
        }
    }

    /// Runs for the life of core: fetches each playlist's lists when they're due (see [policy]).
    pub fn run(self: Arc<Self>) {
        // Let the account catch up first; on embedded Android, let the first frames settle too.
        // A due refresh there is not a light pass (download + hash + count + deltas
        // index per list, seconds of CPU each), so it waits ten minutes — the first
        // of the staggered embedded deferrals ([crate::link::embedded_deferral]),
        // since its lists feed the catalogue and the matcher: the lists on disk stay
        // servable for days (see [policy]), and anything older falls back to the
        // provider direct. A sign-in landing during the wait ends it at once (see
        // [Provider::wait_out_deferral]), exactly as before: this refresh is the
        // availability-critical path after a sign-in.
        // Captured before the wait: a sign-in landing during it must still mark
        // the first pass forced below, not look like the epoch never moved.
        let mut epoch = self.link.sign_in_epoch();
        self.wait_out_deferral(epoch, if self.embedded_android() {
            crate::link::embedded_deferral(crate::link::DeferredJob::ProviderLists)
        } else {
            Duration::from_secs(20)
        });
        loop {
            let mut wait = Duration::from_secs(10 * 60);
            // "Refresh lists now" (a command from the control panel), or a sign-in
            // transition since the last pass (a fresh account's playlists may have
            // just landed): every list is due once.
            let now_epoch = self.link.sign_in_epoch();
            let signed_in = now_epoch != epoch;
            epoch = now_epoch;
            if signed_in {
                eprintln!("provider: signed in — refreshing every list now");
            }
            let forced = self.force.swap(false, std::sync::atomic::Ordering::SeqCst) || signed_in;
            let lists = self.playlists();
            let keys: Vec<String> = lists.iter().map(|p| p.key.clone()).collect();
            for p in lists {
                let actions = actions_for(&p);
                let mut due: Vec<&str> = actions
                    .iter()
                    .copied()
                    .filter(|a| self.live || !LIVE.contains(a))
                    .filter(|a| {
                        if forced {
                            return true;
                        }
                        let left = self.good_for(&p.key, a);
                        if !left.is_zero() {
                            wait = wait.min(left);
                        }
                        left.is_zero()
                    })
                    .collect();
                if due.is_empty() {
                    continue;
                }
                if self.link.in_app() {
                    // Copy from a server even while a provider stream is playing. Live lists
                    // are small compared with VOD and should be available first.
                    due.sort_by_key(|a| !LIVE.contains(a));
                    self.refresh(&p, &due, None);
                    continue;
                }
                match if p.kind == "XTREAM" {
                    self.busy(&p)
                } else {
                    Ok(false)
                } {
                    Ok(false) => self.refresh(&p, &due, Some(true)),
                    Ok(true) => {
                        eprintln!(
                            "provider ({}): a stream is playing; refreshing later",
                            p.name
                        );
                        wait = wait.min(BUSY_RETRY);
                    }
                    Err(e) => {
                        eprintln!("provider ({}): can't check the account: {e}", p.name);
                        wait = wait.min(BUSY_RETRY);
                    }
                }
            }
            self.forget_removed();
            // Rests until the next list is due, waking early for "refresh now", a sign-in
            // transition, or when the account's lists change (a core that just signed in
            // had none when it last looked).
            let until = std::time::Instant::now() + wait.max(Duration::from_secs(60));
            self.rest_until_lists_change(epoch, &keys, until);
        }
    }

    /// Rests until the next list is due, a sign-in or playlist write wakes it, or "refresh now" is asked for.
    fn rest_until_lists_change(&self, epoch: u64, keys: &[String], until: Instant) {
        loop {
            let seen = self.link.data_epoch();
            if Instant::now() >= until
                || self.link.sign_in_epoch() != epoch
                || self.force.load(std::sync::atomic::Ordering::SeqCst)
                || !self.same_playlists(keys)
            {
                break;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            self.link.wait_data_change(seen, left);
        }
    }

    /// Deletes the lists of playlists that are gone: a hundred megabytes on a TV, and an M3U playlist's hold its login.
    /// Not at once, and not while there is no playlist at all: the account may not have been read yet.
    fn forget_removed(&self) {
        let keep: std::collections::HashSet<String> = self.link.synced(|s| {
            let text = |p: &Value, k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            s.every_playlist().values().map(|p| source_key(&text(p, "kind"), &text(p, "url"), &text(p, "username"))).collect()
        });
        if keep.is_empty() {
            return;
        }
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let a_source = name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit());
            let old = || {
                let at = e.metadata().and_then(|m| m.modified()).ok();
                at.and_then(|t| t.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(7 * 86_400))
            };
            if a_source && !keep.contains(&name) && old() {
                let _ = std::fs::remove_dir_all(e.path());
                eprintln!("provider: deleted the lists of a playlist that was removed");
            }
        }
    }

    /// The slot pass, for the life of core (full cores only): event slots ("US| SOCCER PPV 3") are renamed as one event
    /// ends and the next is scheduled, far faster than the full live list (6-hourly). Each minute it re-reads up to
    /// twelve categories (see [crate::deltas::Deltas::busy_categories]): every 3 minutes for ones that changed in
    /// the last 2 hours, every 15 for the rest of the day's. Renames are recorded as changes, so devices pick them up
    /// with their next changes-only copy. On a timer only: nothing it finds makes it run again sooner.
    pub fn run_slots(self: Arc<Self>) {
        if !self.live {
            return;
        }
        let mut checked: std::collections::HashMap<(String, String), i64> =
            std::collections::HashMap::new();
        if self.link.in_app() {
            return self.follow_slots(checked);
        }
        self.wait_out_deferral(self.link.sign_in_epoch(), Duration::from_secs(90));
        loop {
            std::thread::sleep(Duration::from_secs(60));
            for p in self.playlists().into_iter().filter(|p| p.kind == "XTREAM") {
                self.read_slots(&p, &mut checked);
            }
        }
    }

    /// The same inside an app, only while someone looks at Live TV. A server in the account keeps the slots for every
    /// device: its changes are copied, whoever is watching, so devices neither compete for the provider nor disagree.
    /// Only without one does the app ask the provider itself, and not while it plays.
    fn follow_slots(&self, mut checked: std::collections::HashMap<(String, String), i64>) {
        loop {
            self.wait_for_slots();
            for p in self.playlists() {
                // Changes are worth nothing without the list they are changes to: an app just opened, or just installed,
                // doesn't leave Live TV waiting for the list loop's first turn.
                let overdue = self.live_overdue(&p);
                if !overdue.is_empty() {
                    self.refresh(&p, &overdue, None);
                }
                if self.copy_slots(&p).is_none() && p.kind == "XTREAM" && !crate::skips::playback_wanted() {
                    self.read_slots(&p, &mut checked);
                    self.note_slots_read();
                }
            }
            self.slots_done.store(now_ms(), std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Rests until someone looks and the event slots are due: asked for, and not brought up to date in the last minute.
    /// A look only wakes it when the slots are due; looking sooner changes nothing.
    fn wait_for_slots(&self) {
        let mut guard = self.slots_wake.lock().unwrap_or_else(|e| e.into_inner());
        if self.slots_due() {
            return;
        }
        #[cfg(test)]
        self.slot_rests.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        while !self.slots_due() {
            guard = self.slots_cv.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }

    #[cfg(test)]
    pub(crate) fn slot_rests(&self) -> usize {
        self.slot_rests.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Someone looked at what's on: mark when, and wake the slot pass if that makes the slots due.
    fn looked_at_slots(&self) {
        self.slots_asked.store(now_ms(), std::sync::atomic::Ordering::SeqCst);
        if self.slots_due() {
            let _guard = self.slots_wake.lock().unwrap_or_else(|e| e.into_inner());
            self.slots_cv.notify_all();
        }
    }

    /// Someone looks at what's on: an app's core follows the event slots for as long as this is called.
    /// `sports` and `regions`: what they follow, which an app with no server to copy from reads first.
    pub fn want_slots(&self, sports: Vec<String>, regions: Vec<String>) {
        *self.slots_first.lock().unwrap() = (sports, regions);
        self.looked_at_slots();
    }

    /// Whether what's on is about to be told apart afresh: asked for, and not looked at in the last minute.
    /// Whether an app's own channel lists are missing or old, so what is said of a game's streams isn't the last word.
    pub fn live_lists_due(&self) -> bool {
        self.live && self.link.in_app() && self.playlists().iter().any(|p| !self.live_overdue(p).is_empty())
    }

    fn live_overdue(&self, p: &Playlist) -> Vec<&'static str> {
        LIVE.into_iter().filter(|a| self.good_for(&p.key, a).is_zero()).collect()
    }

    /// How long until a list is due again: nothing left when it is due now.
    fn good_for(&self, key: &str, action: &str) -> Duration {
        let state = self.state.lock().unwrap().get(&format!("{key}/{action}")).cloned().unwrap_or_default();
        // An app's live list that nothing is tracked of can't take a server's changes: soon due, however new it is.
        let bare = action == "get_live_streams" && self.link.in_app() && self.deltas.as_ref().is_some_and(|d| d.indexed(key, action).is_none());
        good_for(&state, action, bare, now_ms())
    }

    pub fn slots_due(&self) -> bool {
        let at = |v: &std::sync::atomic::AtomicI64| v.load(std::sync::atomic::Ordering::SeqCst);
        self.live && self.link.in_app() && at(&self.slots_asked) - at(&self.slots_done) > 55_000
    }

    /// Another device follows the slots through this one: they're read here as if someone looked at them here.
    pub fn follow_for_others(&self) {
        self.looked_at_slots();
    }

    /// The slots were just read from the provider here, so what [`Self::slots_since`] says is news.
    pub fn note_slots_read(&self) {
        self.slots_read.store(now_ms(), std::sync::atomic::Ordering::SeqCst);
    }

    /// For a linked device with no server (home.rs): the slots renamed since `since`, and the time to ask from next.
    /// This device follows them from now on, as if someone looked at them here. None: it hasn't read them lately.
    pub fn slots_since(&self, source: &str, since: i64) -> Option<(String, i64)> {
        self.looked_at_slots();
        if now_ms() - self.slots_read.load(std::sync::atomic::Ordering::SeqCst) > 150_000 {
            return None;
        }
        self.deltas.as_ref()?.since(source, "get_live_streams", since).map(|(changed, _, now)| (changed, now))
    }

    /// The login a saved address goes through: its playlist's server and user name are in it.
    pub fn login_at(&self, address: &str) -> Option<String> {
        self.link.synced(|s| {
            s.playlists.values().find_map(|p| {
                let t = |k: &str| p[k].as_str().unwrap_or("");
                let rest = address.strip_prefix(t("url").trim_end_matches('/')).filter(|r| !t("url").is_empty() && r.starts_with('/'))?;
                let user = t("username");
                let named = !user.is_empty() && rest.split(['/', '?', '&', '=']).any(|part| part == user || part == crate::search::enc(user));
                named.then(|| source_key(t("kind"), t("url"), user))
            })
        })
    }

    /// Whether `text` holds a playlist's user name or password (ones too short to tell from a number aren't looked for).
    pub fn names_a_login(&self, text: &str) -> bool {
        self.link.synced(|s| {
            s.playlists.values().any(|p| {
                ["username", "password"].iter().any(|k| p[*k].as_str().is_some_and(|v| v.len() >= 5 && text.contains(v)))
            })
        })
    }

    /// Goes up when a slot is renamed.
    pub fn vod_version(&self) -> u64 {
        self.vod_version.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Another number when the channels are others, or are named otherwise, whichever loop brought them, and when a
    /// playlist is turned on or off: its lists can be here from before, with nothing new in them.
    pub fn slots_version(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut on: Vec<String> = self.playlists().into_iter().map(|p| p.key).collect();
        on.sort();
        let which = if on.is_empty() { 0 } else { let mut h = DefaultHasher::new(); on.hash(&mut h); h.finish() };
        which.wrapping_add(self.slots_version.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// Takes the slots renamed since the last time from a server in the account. None: no server has them.
    fn copy_slots(&self, p: &Playlist) -> Option<usize> {
        let action = "get_live_streams";
        let deltas = self.deltas.as_ref()?;
        deltas.indexed(&p.key, action)?;
        // A whole list copied since is the server's last full one, older than its renames: start over from there.
        let list = self.content_stamp(&p.key, action).map(|(_, hex)| hex).unwrap_or_default();
        let since = match self.slots_from.lock().unwrap().get(&p.key) {
            Some((at, of)) if *of == list => *at,
            _ => now_ms() - 86_400_000,
        };
        let got = crate::home::get(&format!("/xtream/{}/{action}?since={since}", p.key), Duration::from_secs(10)).filter(|g| g.delta)?;
        let (body, now) = (got.body, got.now?);
        let n = deltas.apply_partial(&p.key, action, &body).ok()?;
        self.slots_from.lock().unwrap().insert(p.key.clone(), (now, list));
        if n > 0 {
            self.slots_version.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            eprintln!("provider ({}): slots: {n} renamed, from the home server or the device that follows them", p.name);
        }
        Some(n)
    }

    /// Re-reads the event categories that are due from the provider, up to twelve.
    fn read_slots(&self, p: &Playlist, checked: &mut std::collections::HashMap<(String, String), i64>) {
        let Some(deltas) = &self.deltas else { return };
        let now = now_ms();
        let embedded = self.embedded_android();
        // Busy categories (changed lately), then every event-slot category by its name (PPV, EVENT), so one
        // that comes to life between the 6-hourly full passes is found within half an hour.
        let busy: std::collections::HashMap<String, i64> = deltas
            .busy_categories(&p.key, "get_live_streams")
            .into_iter()
            .collect();
        let mut all: Vec<(String, i64)> =
            busy.iter().map(|(c, t)| (c.clone(), *t)).collect();
        let mut names = std::collections::HashMap::new();
        for (c, name) in self.slot_categories(&p.key) {
            if !busy.contains_key(&c) {
                all.push((c.clone(), 0));
            }
            names.insert(c, name);
        }
        let mut due: Vec<(String, i64)> = all
            .into_iter()
            .filter(|(c, last)| {
                let every = if now - last < 2 * 3_600_000 {
                    3 * 60_000
                } else if now - last < 86_400_000 {
                    15 * 60_000
                } else {
                    30 * 60_000
                };
                now - checked
                    .get(&(p.key.clone(), c.clone()))
                    .copied()
                    .unwrap_or(0)
                    >= every
            })
            .collect();
        let (sports, regions) = self.slots_first.lock().unwrap().clone();
        due.sort_by_key(|(c, _)| {
            (names.get(c).map_or(2, |n| slot_rank(n, &sports, &regions)), checked.get(&(p.key.clone(), c.clone())).copied().unwrap_or(0))
        });
        let (mut renamed, mut cats) = (0usize, 0usize);
        for (c, _) in due.into_iter().take(12) {
            if embedded {
                std::thread::sleep(Duration::from_millis(200));
            }
            checked.insert((p.key.clone(), c.clone()), now);
            let (agent, _) = self.agent(p, Duration::from_secs(30));
            let url = format!(
                "{}&category_id={}",
                Self::api_url(p, Some("get_live_streams")),
                crate::search::enc(&c)
            );
            let mut body = Vec::new();
            let ok = agent
                .get(&url)
                .call()
                .ok()
                .map(|r| r.into_reader().take(8 << 20).read_to_end(&mut body).is_ok())
                .unwrap_or(false);
            if !ok {
                continue;
            }
            if let Ok(n) = deltas.apply_partial(&p.key, "get_live_streams", &body) {
                if n > 0 {
                    renamed += n;
                    cats += 1;
                }
            }
        }
        if renamed > 0 {
            self.slots_version.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            eprintln!(
                "provider ({}): slots: {renamed} renamed in {cats} categories",
                p.name
            );
        }
    }

    /// Live categories named as event slots ("US| SOCCER PPV", "US| PPV EVENT"), from core's copy of the categories.
    fn slot_categories(&self, key: &str) -> Vec<(String, String)> {
        let Ok(text) =
            std::fs::read_to_string(self.dir.join(key).join(file_name("get_live_categories")))
        else {
            return Vec::new();
        };
        let Ok(Value::Array(cats)) = serde_json::from_str::<Value>(&text) else {
            return Vec::new();
        };
        cats.iter()
            .filter_map(|c| {
                let name = c["category_name"].as_str()?.to_uppercase();
                let words: Vec<&str> = name.split(|ch: char| !ch.is_ascii_alphanumeric()).collect();
                let slot = words
                    .iter()
                    .any(|w| matches!(*w, "PPV" | "EVENT" | "EVENTS"))
                    && !words.contains(&"REPLAY");
                let id = c["category_id"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| c["category_id"].as_i64().map(|i| i.to_string()))?;
                slot.then_some((id, name))
            })
            .collect()
    }

    /// Fetches every list of every playlist now (the provider's busy check still applies).
    pub fn refresh_now(&self) {
        self.force.store(true, std::sync::atomic::Ordering::SeqCst);
        self.link.wake_data();
    }

    fn agent(&self, p: &Playlist, total: Duration) -> (ureq::Agent, String) {
        let ua = if p.user_agent.is_empty() {
            "jasktv-core".to_string()
        } else {
            p.user_agent.clone()
        };
        (
            ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(15))
                .timeout(total)
                .user_agent(&ua)
                .build(),
            ua,
        )
    }

    fn api_url(p: &Playlist, action: Option<&str>) -> String {
        let mut u = format!(
            "{}/player_api.php?username={}&password={}",
            p.url,
            crate::search::enc(&p.username),
            crate::search::enc(&p.password)
        );
        if let Some(a) = action {
            u.push_str("&action=");
            u.push_str(a);
        }
        u
    }

    /// Whether idle background work (fingerprinting) may use this Xtream playlist's one connection now.
    pub fn idle_ok(&self, key: &str) -> bool {
        let Some(p) = self.playlists().into_iter().find(|p| p.key == key) else {
            return false;
        };
        p.kind == "XTREAM" && matches!(self.busy(&p), Ok(false))
    }

    /// [`Self::idle_ok`] for a synced playlist's own id, as live streams name theirs. No, too, while core itself holds
    /// the login or has just sent a player to it.
    pub fn idle_uid(&self, uid: &str) -> bool {
        let key = self.link.synced(|s| {
            let p = s.playlists.get(uid)?;
            let text = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("");
            Some(source_key(text("kind"), text("url"), text("username")))
        });
        // Inside an app the app itself is the only player.
        key.is_some_and(|k| !crate::api::gate::GATE.in_use(&k, self.link.in_app()) && self.idle_ok(&k))
    }

    /// How many streams this account allows at once: one, until it has said otherwise (it is asked before every list).
    pub fn streams_allowed(&self, key: &str) -> usize {
        self.accounts.lock().unwrap().get(key).map_or(1, |a| a.allowed)
    }

    /// How many streams the account counts, asked when what is known is older than `age`. None: it can't say.
    pub fn count(&self, key: &str, age: Duration) -> Option<usize> {
        let known = || self.accounts.lock().unwrap().get(key).filter(|a| a.at.elapsed() <= age).map(|a| a.streams);
        known().or_else(|| {
            let p = self.playlists().into_iter().find(|p| p.key == key && p.kind == "XTREAM")?;
            self.busy(&p).ok()?;
            self.accounts.lock().unwrap().get(key).map(|a| a.streams)
        })
    }

    /// The same as last heard, whenever that was: (streams, how many it allows, seconds ago).
    pub fn last_count(&self, key: &str) -> (Option<usize>, usize, Option<u64>) {
        self.accounts.lock().unwrap().get(key).map_or((None, 1, None), |a| (Some(a.streams), a.allowed, Some(a.at.elapsed().as_secs())))
    }

    /// When the last count of this account was asked for.
    pub fn counted_at(&self, key: &str) -> Option<std::time::Instant> {
        self.accounts.lock().unwrap().get(key).map(|a| a.at)
    }

    /// Has the accounts asked again, in a moment and not here, where what is known is older than `age`.
    pub fn count_soon(self: &Arc<Self>, age: Duration) {
        use std::sync::atomic::Ordering::SeqCst;
        if self.counting.swap(true, SeqCst) {
            return;
        }
        let this = self.clone();
        std::thread::spawn(move || {
            for (key, ..) in this.logins() {
                this.count(&key, age);
            }
            this.counting.store(false, SeqCst);
        });
    }

    /// The account's playlists by login: (source key, name, the ids of the playlists on it).
    pub fn logins(&self) -> Vec<(String, String, Vec<String>)> {
        #[cfg(test)]
        LOGIN_READS.with(|n| n.set(n.get() + 1));
        let mut out: Vec<(String, String, Vec<String>)> = Vec::new();
        self.link.synced(|s| {
            for (uid, p) in &s.playlists {
                let text = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("");
                if !matches!(text("kind"), "XTREAM" | "M3U" | "STALKER") || p.get("enabled").and_then(Value::as_bool) == Some(false) {
                    continue;
                }
                let key = source_key(text("kind"), text("url"), text("username"));
                match out.iter_mut().find(|(k, ..)| *k == key) {
                    Some((_, _, uids)) => uids.push(uid.clone()),
                    None => out.push((key, text("name").to_string(), vec![uid.clone()])),
                }
            }
        });
        out.sort_by(|a, b| a.1.cmp(&b.1));
        out
    }

    pub fn name_of(&self, key: &str) -> String {
        self.logins().into_iter().find(|(k, ..)| k == key).map(|(_, name, _)| name).unwrap_or_default()
    }

    /// Whether the account has a stream open (its one connection in use).
    fn busy(&self, p: &Playlist) -> Result<bool, String> {
        let (agent, _) = self.agent(p, Duration::from_secs(30));
        let asked = std::time::Instant::now();
        let v: Value = agent
            .get(&Self::api_url(p, None))
            .call()
            .map_err(redact)?
            .into_json()
            .map_err(|_| "not JSON".to_string())?;
        let num = |k: &str| {
            v["user_info"][k]
                .as_str()
                .and_then(|s| s.parse::<i64>().ok())
                .or_else(|| v["user_info"][k].as_i64())
                .unwrap_or(0)
        };
        let streams = num("active_cons").max(0) as usize;
        self.accounts.lock().unwrap().insert(
            p.key.clone(),
            Account { streams, allowed: num("max_connections").max(1) as usize, at: asked },
        );
        Ok(streams > 0)
    }

    /// One M3U/Stalker fetch writes both live lists (in the Xtream shapes, so serving, deltas and the
    /// guide work unchanged); returns the requested action's (bytes, items).
    fn fetch_synthetic(
        &self,
        p: &Playlist,
        dir: &std::path::Path,
        action: &str,
    ) -> Result<(u64, usize, bool), String> {
        // The two are asked for one after the other, and come from the same download.
        let held = self.made.lock().unwrap().remove(&(p.key.clone(), action.to_string()));
        if let Some((_, made)) = held.filter(|(at, _)| at.elapsed() < Duration::from_secs(60)) {
            return made;
        }
        let (streams, cats) = match self.make_lists(p, dir) {
            Ok(both) => both,
            Err(e) => (Err(e.clone()), Err(e)),
        };
        let (mine, other, others) = if action == "get_live_categories" {
            (cats, "get_live_streams", streams)
        } else {
            (streams, "get_live_categories", cats)
        };
        self.made.lock().unwrap().insert((p.key.clone(), other.to_string()), (Instant::now(), others));
        mine
    }

    /// Both lists, written only when both look right: (streams, categories).
    #[allow(clippy::type_complexity)]
    fn make_lists(&self, p: &Playlist, dir: &std::path::Path) -> Result<(Made, Made), String> {
        let _ = std::fs::create_dir_all(dir);
        let (streams, cats) = if crate::free::ours(&p.url) {
            crate::free::lists()
        } else if p.kind == "M3U" {
            self.fetch_m3u(p, dir)?
        } else {
            self.fetch_stalker_lists(p)?
        };
        let count = |action: &str| -> usize {
            std::fs::read_to_string(dir.join(format!("{action}.count"))).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0)
        };
        believable(dir, "get_live_streams", streams.len(), count("get_live_streams"))?;
        believable(dir, "get_live_categories", cats.len(), count("get_live_categories"))?;
        Ok((
            Self::write_list(dir, "get_live_streams", &streams),
            Self::write_list(dir, "get_live_categories", &cats),
        ))
    }

    /// Writes a synthesised list unless the copy already held is byte-identical (same stamp):
    /// the returned flag says whether the file on disk actually changed.
    fn write_list(
        dir: &std::path::Path,
        action: &str,
        rows: &[Value],
    ) -> Result<(u64, usize, bool), String> {
        let text = Value::Array(rows.to_vec()).to_string();
        let (len, hex) = (text.len() as u64, sha256_hex(text.as_bytes()));
        let final_path = dir.join(file_name(action));
        if final_path.is_file() && read_stamp(&stamp_path(dir, action)) == Some((len, hex.clone()))
        {
            touch(&final_path);
            return Ok((len, rows.len(), false));
        }
        let tmp = dir.join(format!("{action}.part"));
        std::fs::write(&tmp, &text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &final_path).map_err(|e| e.to_string())?;
        let _ = write_stamp(dir, action, len, &hex);
        let _ = std::fs::write(dir.join(format!("{action}.count")), rows.len().to_string());
        Ok((len, rows.len(), true))
    }

    /// Parses an M3U playlist as the app's M3uParser does: EXTINF attributes + URL lines, first entry
    /// per tvg-id, categories synthesised from group-title. Each entry carries its direct "url".
    fn fetch_m3u(
        &self,
        p: &Playlist,
        dir: &std::path::Path,
    ) -> Result<(Vec<Value>, Vec<Value>), String> {
        let (agent, _) = self.agent(p, Duration::from_secs(120));
        let resp = agent.get(&p.url).call().map_err(redact)?;
        let reader = BufReader::with_capacity(1 << 16, resp.into_reader().take(1 << 28));
        let attrs_re =
            regex_lite::Regex::new(r#"([\w-]+)="([^"]*)""#).map_err(|e| e.to_string())?;
        let attrs = |line: &str| -> std::collections::HashMap<String, String> {
            attrs_re
                .captures_iter(line)
                .filter_map(|c| {
                    Some((
                        c.get(1)?.as_str().to_lowercase(),
                        c.get(2)?.as_str().to_string(),
                    ))
                })
                .collect()
        };
        let mut streams: Vec<Value> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut groups = std::collections::BTreeSet::new();
        let mut declared_epg: Option<String> = None;
        let mut pending: Option<(std::collections::HashMap<String, String>, String)> = None;
        // By bytes: older playlists aren't UTF-8, and one such letter lost the whole list.
        for raw in reader.split(b'\n') {
            let raw = raw.map_err(|e| format!("download cut off: {}", e.kind()))?;
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim_start_matches('\u{feff}').trim();
            if line.is_empty() {
                continue;
            }
            if line.to_lowercase().starts_with("#extm3u") {
                let a = attrs(line);
                declared_epg = a
                    .get("url-tvg")
                    .or_else(|| a.get("x-tvg-url"))
                    .cloned()
                    .or(declared_epg);
            } else if line.to_lowercase().starts_with("#extinf") {
                let a = attrs(line);
                let name = line
                    .rsplit(',')
                    .next()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(str::to_string)
                    .or_else(|| a.get("tvg-name").cloned())
                    .unwrap_or_default();
                pending = Some((a, name));
            } else if line.starts_with('#') {
                continue;
            } else if let Some((a, name)) = pending.take() {
                if name.is_empty() {
                    continue;
                }
                let tvg = a
                    .get("tvg-id")
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("");
                let id = if !tvg.is_empty() {
                    format!("tvg:{tvg}")
                } else {
                    format!("url:{}", fnv1a(line))
                }
                .replace('|', "-");
                if !seen.insert(id.clone()) {
                    continue;
                }
                let group = a
                    .get("group-title")
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("");
                if !group.is_empty() {
                    groups.insert(group.to_string());
                }
                streams.push(serde_json::json!({
                    "stream_id": id, "name": name, "category_id": group,
                    "stream_icon": a.get("tvg-logo").or_else(|| a.get("logo")).cloned().unwrap_or_default(),
                    "epg_channel_id": tvg, "url": line,
                }));
            }
        }
        if streams.is_empty() {
            return Err("the playlist has no channels".into());
        }
        if let Some(epg) = &declared_epg {
            let _ = std::fs::write(dir.join("epgurl.txt"), epg);
        }
        let cats: Vec<Value> = groups
            .into_iter()
            .map(|g| serde_json::json!({ "category_id": g, "category_name": g }))
            .collect();
        Ok((streams, cats))
    }

    /// Stalker/Ministra live lists, as the app's StalkerApi reads them. Each entry keeps the portal's
    /// "cmd", resolved to a short-lived URL at play time (see stalker_link).
    fn fetch_stalker_lists(&self, p: &Playlist) -> Result<(Vec<Value>, Vec<Value>), String> {
        let genres = self
            .stalker_call_retry(p, "itv", "get_genres", &[])
            .ok_or("the portal didn't answer (check the portal address and MAC)")?;
        let channels = self
            .stalker_call_retry(p, "itv", "get_all_channels", &[])
            .ok_or("the portal didn't answer (check the portal address and MAC)")?;
        let cats: Vec<Value> = genres
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|o| {
                let id = text(o, "id");
                if id.is_empty() {
                    return None;
                }
                let t = text(o, "title");
                let name = if t.is_empty() { id.clone() } else { t };
                Some(serde_json::json!({ "category_id": id, "category_name": name }))
            })
            .collect();
        let data: Vec<Value> = match &channels {
            Value::Array(a) => a.clone(),
            Value::Object(_) => channels
                .get("data")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        if data.is_empty() {
            return Err("the portal has no channels for this MAC".into());
        }
        let endpoint = self
            .stalker_session(p, false)
            .map(|(e, _)| e)
            .unwrap_or_default();
        let streams: Vec<Value> = data.iter().filter_map(|o| {
            let id = text(o, "id");
            let name = text(o, "name");
            if id.is_empty() || name.is_empty() { return None; }
            let logo = text(o, "logo");
            Some(serde_json::json!({
                "stream_id": id, "name": name, "category_id": text(o, "tv_genre_id"),
                "stream_icon": if logo.starts_with("http") || logo.is_empty() { logo } else { format!("{}/{logo}", stalker_origin(&endpoint).trim_end_matches('/')) },
                "epg_channel_id": text(o, "xmltv_id"), "cmd": text(o, "cmd"),
            }))
        }).collect();
        if streams.is_empty() {
            return Err("the portal's channels couldn't be read".into());
        }
        Ok((streams, cats))
    }

    /// A Stalker session: handshake (+ the MAG get_profile real portals expect), token cached per source.
    /// Endpoint, token on success.
    fn stalker_session(&self, p: &Playlist, force: bool) -> Option<(String, String)> {
        let mac = p.mac.trim();
        if mac.is_empty() {
            return None;
        }
        if !force {
            if let Some((e, t, until)) = self.stalker.lock().unwrap().get(&p.key).cloned() {
                if until > now_ms() {
                    return Some((e, t));
                }
            }
        }
        for endpoint in stalker_endpoints(&p.url) {
            let Some((token, random)) = self.stalker_handshake(p, &endpoint) else {
                continue;
            };
            self.stalker_profile(p, &endpoint, &token, &random);
            self.stalker.lock().unwrap().insert(
                p.key.clone(),
                (endpoint.clone(), token.clone(), now_ms() + 4 * 60_000),
            );
            return Some((endpoint, token));
        }
        None
    }

    fn stalker_handshake(&self, p: &Playlist, endpoint: &str) -> Option<(String, String)> {
        let url = format!("{endpoint}?type=stb&action=handshake&token=&JsHttpRequest=1-xml");
        let js = self.stalker_get(p, &url, None)?.get("js")?.clone();
        let token = text(&js, "token");
        (!token.is_empty()).then(|| (token, text(&js, "random")))
    }

    /// The full MAG identity a lot of portals require before serving channels (derived from the MAC,
    /// as the app does; portals that don't check it ignore it).
    fn stalker_profile(&self, p: &Playlist, endpoint: &str, token: &str, random: &str) {
        let mac = p.mac.trim();
        let (sn, device_id) = stb_identity(mac);
        let clean = |s: &str| s.replace('\\', "").replace('"', "");
        let metrics = format!("{{\"mac\":\"{}\",\"sn\":\"{sn}\",\"model\":\"MAG250\",\"type\":\"STB\",\"uid\":\"{device_id}\",\"random\":\"{}\"}}", clean(mac), clean(random));
        let enc = crate::search::enc;
        let url = format!("{endpoint}?type=stb&action=get_profile&hd=1&ver={}&num_banks=2&sn={sn}&stb_type=MAG250&client_type=STB&image_version=218&video_out=hdmi&device_id={device_id}&device_id2={device_id}&signature={}&auth_second_step=0&hw_version=1.7-BD-00&hw_version_2={}&not_valid_token=0&api_signature=262&metrics={}&timestamp={}&prehash=&JsHttpRequest=1-xml",
            enc(STB_VER), sha256_upper(&format!("{sn}{mac}{random}")), sha1_upper(mac), enc(&metrics), now_ms() / 1000);
        let _ = self.stalker_get(p, &url, Some(token));
    }

    /// One portal call's "js". None: the portal refused (a dropped session reads the same way).
    fn stalker_call(
        &self,
        p: &Playlist,
        endpoint: &str,
        token: &str,
        typ: &str,
        action: &str,
        extra: &[(&str, &str)],
    ) -> Option<Value> {
        let mut url = format!("{endpoint}?type={typ}&action={action}");
        for (k, v) in extra {
            url.push_str(&format!(
                "&{}={}",
                crate::search::enc(k),
                crate::search::enc(v)
            ));
        }
        url.push_str("&JsHttpRequest=1-xml");
        self.stalker_get(p, &url, Some(token))?.get("js").cloned()
    }

    /// A call that survives a dropped session: re-handshake once and try again, as the app does.
    fn stalker_call_retry(
        &self,
        p: &Playlist,
        typ: &str,
        action: &str,
        extra: &[(&str, &str)],
    ) -> Option<Value> {
        let (endpoint, token) = self.stalker_session(p, false)?;
        if let Some(v) = self.stalker_call(p, &endpoint, &token, typ, action, extra) {
            return Some(v);
        }
        let (endpoint, token) = self.stalker_session(p, true)?;
        self.stalker_call(p, &endpoint, &token, typ, action, extra)
    }

    fn stalker_get(&self, p: &Playlist, url: &str, token: Option<&str>) -> Option<Value> {
        let mac = p.mac.trim();
        let (_, device_id) = stb_identity(mac);
        let mut cookie = format!(
            "mac={}; stb_lang=en; timezone=Europe/London; adid={}",
            crate::search::enc(mac),
            device_id.to_lowercase()
        );
        if let Some(t) = token {
            cookie.push_str(&format!("; token={t}"));
        }
        let mut req = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .get(url)
            .set("User-Agent", &stb_user_agent(p))
            .set("X-User-Agent", "Model: MAG250; Link: WiFi")
            .set("Referer", &format!("{}/c/", stalker_origin(url)))
            .set("Cookie", &cookie);
        if let Some(t) = token {
            req = req.set("Authorization", &format!("Bearer {t}"));
        }
        // Not `into_string`, which stops at 10 MB: a large portal's channels are more.
        serde_json::from_reader(BufReader::new(req.call().ok()?.into_reader().take(1 << 28))).ok()
    }

    /// The playable URL behind a Stalker's channel cmd, minted now (it is short-lived).
    pub fn stalker_link(&self, url: &str, mac: &str, ua: &str, cmd: &str) -> Option<String> {
        let p = Playlist {
            key: source_key("STALKER", url, ""),
            name: String::new(),
            kind: "STALKER".into(),
            url: url.trim_end_matches('/').into(),
            username: String::new(),
            password: String::new(),
            mac: mac.into(),
            user_agent: ua.into(),
            epg_url: String::new(),
        };
        let js = self.stalker_call_retry(
            &p,
            "itv",
            "create_link",
            &[("cmd", cmd), ("forced_storage", "0"), ("disable_ad", "0")],
        )?;
        let link = js.get("cmd")?.as_str()?.trim();
        let at = link.find("http").unwrap_or(0);
        Some(link[at..].trim().to_string())
    }

    /// Proves a portal + MAC handshake (the add-playlist test).
    pub fn stalker_handshake_ok(&self, url: &str, mac: &str, ua: &str) -> bool {
        let p = Playlist {
            key: source_key("STALKER", url, ""),
            name: String::new(),
            kind: "STALKER".into(),
            url: url.trim_end_matches('/').into(),
            username: String::new(),
            password: String::new(),
            mac: mac.into(),
            user_agent: ua.into(),
            epg_url: String::new(),
        };
        self.stalker_session(&p, true).is_some()
    }

    fn refresh(&self, p: &Playlist, due: &[&str], mut provider_allowed: Option<bool>) {
        let dir = self.dir.join(&p.key);
        let _ = std::fs::create_dir_all(&dir);
        let films = |a: &str| matches!(a, "get_vod_streams" | "get_series");
        let mut films_new = false;
        let mut stamp_moved = false;
        for (n, &action) in due.iter().enumerate() {
            // Breath between lists on embedded Android: each fetch+index burst is
            // seconds of hashing/parsing on the UI's cores.
            // Not for lists that aren't here at all: someone is waiting for them.
            if n > 0 && self.embedded_android() && self.cached_file(&p.key, action).is_some() {
                std::thread::sleep(Duration::from_secs(3));
            }
            let id = format!("{}/{action}", p.key);
            let state = || self.state.lock().unwrap().get(&id).cloned().unwrap_or_default();
            let mut before = state();
            let _one = LIVE.contains(&action).then(|| self.live_fetch.lock().unwrap_or_else(|e| e.into_inner()));
            if _one.is_some() {
                // The other one fetched it while this one waited.
                let now = state();
                if now.fetched_at != before.fetched_at && now.last_error.is_none() {
                    continue;
                }
                before = now;
            }
            let started = std::time::Instant::now();
            match self.fetch(
                p,
                action,
                &dir,
                before.items,
                before.bytes,
                &mut provider_allowed,
            ) {
                Ok((bytes, items, changed)) => {
                    // What changed since the last copy, for devices asking with ?since=. A
                    // byte-identical refetch needs no compare pass (it would re-read the whole
                    // list to find "0 changed") — unless deltas has never indexed this list
                    // (first pass, or its tracking was reset), which still runs below.
                    let tracked = crate::deltas::id_field(action).is_some()
                        && (LIVE.contains(&action) || !self.link.in_app());
                    if let (Some(d), true) = (&self.deltas, tracked) {
                        if changed || d.indexed(&p.key, action).is_none() {
                            let t = std::time::Instant::now();
                            match d.index(&p.key, action, &dir.join(file_name(action))) {
                                Ok((c, r)) if !LIVE.contains(&action) || c + r > 0 => eprintln!(
                                    "provider ({}): {action}: {c} changed, {r} gone ({:.1} s)",
                                    p.name,
                                    t.elapsed().as_secs_f64()
                                ),
                                Ok(_) => {}
                                Err(e) => eprintln!(
                                    "provider ({}): {action}: couldn't compare: {e}",
                                    p.name
                                ),
                            }
                        }
                    }
                    // Live lists every ten minutes would fill the log: only the big ones.
                    if !LIVE.contains(&action) {
                        eprintln!(
                            "provider ({}): {action}: {items} items, {:.1} MB in {:.0} s",
                            p.name,
                            bytes as f64 / 1e6,
                            started.elapsed().as_secs_f64()
                        );
                    }
                    // Before the list counts as here, so there is no moment in which it is neither coming nor to be sorted.
                    if changed && LIVE.contains(&action) {
                        self.slots_version.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    self.state.lock().unwrap().insert(
                        id,
                        ListState {
                            fetched_at: now_ms(),
                            bytes,
                            items,
                            last_error: None,
                        },
                    );
                    films_new |= changed && films(action);
                    stamp_moved |= films(action);
                }
                Err(e) => {
                    eprintln!(
                        "provider ({}): {action}: {e}; keeping the previous copy",
                        p.name
                    );
                    // Retry failures after BUSY_RETRY rather than the normal six-hour list interval.
                    self.state.lock().unwrap().insert(
                        id,
                        ListState {
                            fetched_at: now_ms(),
                            last_error: Some(e),
                            ..before
                        },
                    );
                    stamp_moved |= films(action);
                }
            }
            // Said once for both, so the catalogue takes them in together.
            if films_new && !due[n + 1..].iter().any(|a| films(a)) {
                films_new = false;
                self.vod_moved();
            }
        }
        // A film list's stamp moved (a new copy or its retry time): wake the matcher's rest.
        if stamp_moved {
            self.link.wake_data();
        }
    }

    /// Bumps [Self::vod_version] and wakes whoever waits for the VOD lists.
    fn vod_moved(&self) {
        let _wait = self.vod_wait.lock().unwrap_or_else(|e| e.into_inner());
        self.vod_version.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.vod_cv.notify_all();
        drop(_wait);
        self.link.wake_data();
    }

    /// Waits up to `timeout` for the VOD lists to move past `seen`, returning the version now. One wait, not a check every half second.
    pub fn wait_vod(&self, seen: u64, timeout: Duration) -> u64 {
        let end = Instant::now() + timeout;
        let mut guard = self.vod_wait.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(test)]
        if self.vod_version() == seen {
            self.vod_checks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        loop {
            let now = self.vod_version();
            if now != seen {
                return now;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return now;
            }
            guard = self.vod_cv.wait_timeout(guard, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Downloads one list to a temporary file and keeps it only if it's a JSON array that hasn't collapsed.
    /// Returns (bytes, items, changed): `changed` is false when the download is byte-identical to
    /// the copy already held, which is then left in place (its stamp untouched; its mtime is
    /// refreshed so freshness windows still measure this successful fetch).
    fn fetch(
        &self,
        p: &Playlist,
        action: &str,
        dir: &std::path::Path,
        previous: usize,
        previous_bytes: u64,
        provider_allowed: &mut Option<bool>,
    ) -> Result<(u64, usize, bool), String> {
        if action == GUIDE && crate::free::ours(&p.url) {
            let text = crate::free::guide()?;
            let _ = std::fs::create_dir_all(dir);
            let tmp = dir.join(format!("{action}.part"));
            std::fs::write(&tmp, &text).map_err(|e| e.to_string())?;
            let (len, hex) = (text.len() as u64, sha256_hex(text.as_bytes()));
            return install_tmp(dir, action, &tmp, len, &hex).map(|changed| (len, 0, changed)).map_err(|e| e.to_string());
        }
        let url = if action == GUIDE && p.kind == "M3U" {
            // An M3U playlist's own EPG address: the synced epgUrl, else the url-tvg its last fetch declared.
            let declared = if !p.epg_url.trim().is_empty() {
                p.epg_url.trim().to_string()
            } else {
                std::fs::read_to_string(dir.join("epgurl.txt"))
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            };
            if declared.is_empty() {
                return Err("this playlist has no guide address".into());
            }
            declared
        } else if action == GUIDE {
            // The playlist's own guide address when it has one (as the app does), else the provider's xmltv.php.
            if !p.epg_url.trim().is_empty() {
                p.epg_url.trim().to_string()
            } else {
                format!(
                    "{}/xmltv.php?username={}&password={}",
                    p.url,
                    crate::search::enc(&p.username),
                    crate::search::enc(&p.password)
                )
            }
        } else {
            Self::api_url(p, Some(action))
        };
        // M3U and Stalker live lists are synthesised from the playlist/portal (below), unless a server
        // in the account already has them synthesised.
        let synthetic = p.kind != "XTREAM" && LIVE.contains(&action);
        // Inside a client: the list as a zedTV server in the account already has it (seconds over the home
        // network), else the provider.
        let held = if self.link.in_app() { self.content_stamp(&p.key, action) } else { None };
        let mut server = None;
        let from_server = if self.link.in_app() && !crate::free::ours(&p.url) {
            self.link.servers().into_iter().filter(|(base, _)| !out_of_reach(base)).find_map(|(base, secret)| {
                let a = ureq::AgentBuilder::new()
                    .timeout_connect(Duration::from_secs(2))
                    .timeout(Duration::from_secs(600))
                    .build();
                let mut ask = a
                    .get(&format!("{base}/xtream/{}/{action}", p.key))
                    .set("Authorization", &format!("Bearer {secret}"))
                    .set("Accept-Encoding", "gzip");
                if let Some((_, hex)) = &held {
                    ask = ask.set("If-None-Match", &format!("\"{hex}\""));
                }
                let r = match ask.call() {
                    Ok(r) => r,
                    Err(ureq::Error::Transport(_)) => {
                        AWAY.lock().unwrap().insert(base, Instant::now());
                        return None;
                    }
                    Err(_) => return None,
                };
                server = self.link.server_name(&base);
                eprintln!(
                    "provider ({}): {action}: {} at {base}",
                    p.name,
                    if r.status() == 304 { "unchanged on the zedTV server" } else { "copying from the zedTV server" }
                );
                Some(r)
            })
        } else {
            None
        };
        // With no server to be reached, a list that isn't here at all comes from another of the account's devices.
        // Signed out and paired with nobody there is no other, and none is waited for. The free channels are built in.
        let from_device = (from_server.is_none() && self.link.in_app() && !crate::free::ours(&p.url) && self.link.mesh_identity().is_some() && self.cached_file(&p.key, action).is_none())
            .then(|| crate::home::list_of_another(&p.key, action)).flatten();
        if synthetic && from_server.is_none() && from_device.is_none() {
            return self.fetch_synthetic(p, dir, action);
        }
        // The server's list is the one already here: nothing travels and nothing is written.
        if let (Some(r), Some((bytes, _))) = (&from_server, &held) {
            if r.status() == 304 {
                touch(&dir.join(file_name(action)));
                return Ok((*bytes, previous, false));
            }
        }
        let body: Box<dyn Read> = match (from_server, from_device) {
            (Some(r), _) => crate::list_body(r),
            (None, Some((packed, name))) => {
                eprintln!("provider ({}): {action}: from {name}, {:.1} MB packed", p.name, packed.len() as f64 / 1e6);
                server = Some(name);
                Box::new(flate2::read::GzDecoder::new(std::io::Cursor::new(packed)))
            }
            (None, None) => {
                // Check the provider only if no account server can supply this list (Xtream's one-stream
                // rule; M3U guides and the like have no such check).
                let allowed = if p.kind != "XTREAM" {
                    true
                } else {
                    match *provider_allowed {
                        Some(allowed) => allowed,
                        None => {
                            let allowed = matches!(self.busy(p), Ok(false));
                            *provider_allowed = Some(allowed);
                            allowed
                        }
                    }
                };
                if !allowed {
                    return Err("provider busy or unavailable; waiting to refresh".into());
                }
                let (agent, _) = self.agent(p, Duration::from_secs(15 * 60));
                crate::list_body(agent.get(&url).call().map_err(redact)?)
            }
        };
        let tmp = dir.join(format!("{action}.part"));
        let mut out =
            std::io::BufWriter::new(std::fs::File::create(&tmp).map_err(|e| e.to_string())?);
        // Hash while copying: the stamp costs no extra read of a tens-of-MB list.
        let job = shown_as(action).map(|t| crate::jobs::doing(t, server.as_deref().unwrap_or(&p.name)));
        let mut reader = crate::jobs::Counted { inner: body.take(1 << 30), job: job.as_ref(), of: previous_bytes, read: 0 };
        let (bytes, hex) = copy_hashing(&mut reader, &mut out)
            .map_err(|e| format!("download cut off: {}", e.kind()))?;
        out.flush().map_err(|e| e.to_string())?;
        drop(out);
        if action == GUIDE {
            // XML (or gzip, which the app unpacks itself), and not collapsed to a fraction of the last copy.
            let mut head = [0u8; 64];
            let n = std::fs::File::open(&tmp)
                .and_then(|mut f| f.read(&mut head))
                .unwrap_or(0);
            let first = head[..n]
                .iter()
                .position(|b| !b.is_ascii_whitespace())
                .map(|i| &head[i..n])
                .unwrap_or(&[]);
            let looks_right = first.starts_with(b"<")
                || first.starts_with(&[0x1f, 0x8b])
                || first.starts_with(&[0xef, 0xbb, 0xbf]);
            if !looks_right {
                let _ = std::fs::remove_file(&tmp);
                return Err("the provider didn't send a guide".into());
            }
            // From another address than the copy here (only its hash is kept: it can hold a login), sizes say nothing.
            let (from, here) = (dir.join("xmltv.from"), sha256_hex(url.as_bytes()));
            let moved = std::fs::read_to_string(&from).is_ok_and(|was| was != here);
            // In KB, and as a list's length is judged: a third of what it was, or less.
            if !moved && previous_bytes > 1_000_000 && bytes < previous_bytes / 3 {
                if let Err(e) = lasting(dir, action, (bytes / 1000) as usize, (previous_bytes / 1000) as usize, "KB") {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e);
                }
            }
            let _ = std::fs::write(&from, here);
            let changed = install_tmp(dir, action, &tmp, bytes, &hex).map_err(|e| e.to_string())?;
            return Ok((bytes, 0, changed));
        }
        let items = count_array(&tmp)?;
        if let Err(e) = believable(dir, action, items, previous) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        let changed = install_tmp(dir, action, &tmp, bytes, &hex).map_err(|e| e.to_string())?;
        if changed {
            let _ = std::fs::write(dir.join(format!("{action}.count")), items.to_string());
        }
        Ok((bytes, items, changed))
    }
}

/// Servers that couldn't be reached, and when: not tried again for a minute, so a device away from home doesn't wait for
/// each of them before every list.
static AWAY: std::sync::LazyLock<Mutex<std::collections::HashMap<String, Instant>>> = std::sync::LazyLock::new(Default::default);

fn out_of_reach(base: &str) -> bool {
    AWAY.lock().unwrap().get(base).is_some_and(|at| at.elapsed() < Duration::from_secs(60))
}

/// A list as someone waiting for it knows it. The short ones aren't waited for.
fn shown_as(action: &str) -> Option<&'static str> {
    Some(match action {
        "get_live_streams" => "Live channels",
        "get_vod_streams" => "Films",
        "get_series" => "Shows",
        GUIDE => "TV guide",
        _ => return None,
    })
}

/// A list just made: (bytes, items, whether it changed).
type Made = Result<(u64, usize, bool), String>;

/// Whether a list of `items` can take the place of one of `previous`: not when it is suddenly empty, or half of what it
/// was or less, unless it goes on being so (see [lasting]).
fn believable(dir: &Path, action: &str, items: usize, previous: usize) -> Result<(), String> {
    if (items == 0 && previous > 0) || (previous > 100 && items < previous / 2) {
        return lasting(dir, action, items, previous, "items");
    }
    let _ = std::fs::remove_file(dir.join(format!("{action}.less")));
    Ok(())
}

/// A much smaller copy is a bad reply, until it has come back about the same for three hours: then the provider really
/// has that little. (It was refused for good, and downloaded again every twenty minutes.)
fn lasting(dir: &Path, action: &str, now: usize, was: usize, unit: &str) -> Result<(), String> {
    const HOURS: i64 = 3 * 3_600_000;
    let path = dir.join(format!("{action}.less"));
    let held = std::fs::read_to_string(&path).ok().and_then(|t| {
        let (n, since) = t.trim().split_once(' ')?;
        Some((n.parse::<usize>().ok()?, since.parse::<i64>().ok()?))
    });
    match held {
        Some((n, since)) if n.abs_diff(now) <= n / 10 => {
            if now_ms() - since >= HOURS {
                let _ = std::fs::remove_file(&path);
                return Ok(());
            }
        }
        _ => {
            let _ = std::fs::write(&path, format!("{now} {}", now_ms()));
        }
    }
    Err(format!("only {now} {unit} (was {was}): looks like a bad reply"))
}

fn good_for(state: &ListState, action: &str, bare: bool, now: i64) -> Duration {
    let every = if state.last_error.is_some() || bare { BUSY_RETRY } else { policy(action).0 };
    every.saturating_sub(Duration::from_millis((now - state.fetched_at).max(0) as u64))
}

/// How soon an event category is read: 0 for one named for a followed sport ("US| NBA PPV"), 1 for one of the viewer's
/// countries, 2 for the rest. `name` in capitals.
fn slot_rank(name: &str, sports: &[String], regions: &[String]) -> u8 {
    let plain = |t: &str| {
        let t: String = t.to_uppercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' }).collect();
        format!(" {} ", t.split_whitespace().collect::<Vec<_>>().join(" "))
    };
    let (country, title) = name.split_once('|').unwrap_or(("", name));
    let title = plain(title);
    let named = |s: &String| {
        let s = plain(s);
        !s.trim().is_empty() && title.contains(&s)
    };
    let country = match country.trim() { "GB" => "UK", c => c };
    if sports.iter().any(named) {
        0
    } else if regions.iter().any(|r| match r.as_str() { "GB" => "UK", r => r }.eq_ignore_ascii_case(country)) {
        1
    } else {
        2
    }
}

/// How many elements a JSON array file holds, read as a stream (lists run to tens of MB). Not an array: an error.
fn count_array(path: &std::path::Path) -> Result<usize, String> {
    struct Counter(usize);
    impl<'de> serde::de::Visitor<'de> for Counter {
        type Value = usize;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a JSON array")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            mut self,
            mut seq: A,
        ) -> Result<usize, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                self.0 += 1;
            }
            Ok(self.0)
        }
    }
    let mut reader = BufReader::with_capacity(
        1 << 16,
        std::fs::File::open(path).map_err(|e| e.to_string())?,
    );
    let first = loop {
        let buf = reader.fill_buf().map_err(|e| e.to_string())?;
        match buf.iter().position(|b| !b.is_ascii_whitespace()) {
            Some(i) => break Some(buf[i]),
            None if buf.is_empty() => break None,
            None => {
                let n = buf.len();
                reader.consume(n);
            }
        }
    };
    if first != Some(b'[') {
        return Err("the provider didn't send a list (empty, or an error page)".into());
    }
    let mut de = serde_json::Deserializer::from_reader(reader);
    serde::Deserializer::deserialize_seq(&mut de, Counter(0))
        .map_err(|e| format!("not valid JSON ({})", e.classify() as u8))
}

fn file_name(action: &str) -> String {
    if action == GUIDE {
        "xmltv.xml".into()
    } else {
        format!("{action}.json")
    }
}

/// A list's content stamp file (`<action>.sha256`, "<bytes> <sha256 hex>"), beside the list itself.
fn stamp_path(dir: &Path, action: &str) -> PathBuf {
    dir.join(format!("{action}.sha256"))
}

fn read_stamp(path: &Path) -> Option<(u64, String)> {
    let text = std::fs::read_to_string(path).ok()?;
    let (len, hex) = text.trim().split_once(' ')?;
    let hex = hex.trim();
    if len.is_empty() || hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some((len.parse().ok()?, hex.to_string()))
}

fn write_stamp(dir: &Path, action: &str, len: u64, hex: &str) -> std::io::Result<()> {
    let tmp = dir.join(format!("{action}.sha256.part"));
    std::fs::write(&tmp, format!("{len} {hex}\n"))?;
    std::fs::rename(&tmp, stamp_path(dir, action))
}

fn hex_digest(digest: impl AsRef<[u8]>) -> String {
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_digest(Sha256::digest(bytes))
}

/// Streams a file through sha256 (used once to backfill a missing stamp).
fn hash_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 << 10];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex_digest(h.finalize()))
}

/// Copies a download to its file while hashing it: (bytes copied, sha256 hex).
fn copy_hashing(src: &mut impl Read, dst: &mut impl Write) -> std::io::Result<(u64, String)> {
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 << 10];
    let mut total = 0u64;
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n])?;
        h.update(&buf[..n]);
        total += n as u64;
    }
    Ok((total, hex_digest(h.finalize())))
}

/// Refreshes a held file's mtime without touching its bytes, so freshness windows (how long a
/// cached list may be served) measure the last successful fetch, not the last content change.
fn touch(path: &Path) {
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// Moves a downloaded list into place unless the copy already held is byte-identical (matching
/// length and stamp): then the temporary is dropped and the held file's bytes stand (only its
/// mtime is refreshed, see `touch`). Otherwise the held file is replaced and its stamp rewritten.
/// True: the file's content changed.
fn install_tmp(dir: &Path, action: &str, tmp: &Path, len: u64, hex: &str) -> std::io::Result<bool> {
    let final_path = dir.join(file_name(action));
    if final_path.is_file() && read_stamp(&stamp_path(dir, action)) == Some((len, hex.to_string()))
    {
        let _ = std::fs::remove_file(tmp);
        touch(&final_path);
        return Ok(false);
    }
    std::fs::rename(tmp, &final_path)?;
    let _ = write_stamp(dir, action, len, hex);
    Ok(true)
}

/// The app's `LanCatalogue.sourceKey`: SHA-256 of "<kind>|<url without trailing />|<username>", hex.
fn source_key_bytes(kind: &str, url: &str, username: &str) -> [u8; 64] {
    let mut h = Sha256::new();
    h.update(kind.as_bytes());
    h.update(b"|");
    h.update(url.trim_end_matches('/').as_bytes());
    h.update(b"|");
    h.update(username.as_bytes());
    let digest = h.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = [0u8; 64];
    for (i, &b) in digest.iter().enumerate() {
        out[i * 2] = HEX[(b >> 4) as usize];
        out[i * 2 + 1] = HEX[(b & 15) as usize];
    }
    out
}

pub fn source_key(kind: &str, url: &str, username: &str) -> String {
    let bytes = source_key_bytes(kind, url, username);
    std::str::from_utf8(&bytes).expect("hex is ASCII").to_string()
}

/// Whether `key` is the source key of this playlist, without building the string.
fn source_key_is(key: &str, kind: &str, url: &str, username: &str) -> bool {
    key.as_bytes() == source_key_bytes(kind, url, username).as_slice()
}

/// A portal may write an id as text or as a number.
fn text(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// FNV-1a, as the app's M3uParser stableHash (stable across processes, unlike a hash of the String).
fn fnv1a(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    format!("{h:x}")
}

fn sha256_upper(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect()
}
fn sha1_upper(s: &str) -> String {
    sha1::Sha1::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect()
}
fn md5_upper(s: &str) -> String {
    format!("{:x}", md5::compute(s.as_bytes())).to_uppercase()
}

/// The MAG identity a Stalker portal expects, derived from the MAC (serial, device id), as the app does.
fn stb_identity(mac: &str) -> (String, String) {
    let device_id = sha256_upper(&mac.to_uppercase());
    (md5_upper(mac)[..13].to_string(), device_id)
}

const STB_VER: &str = "ImageDescription: 0.2.18-r23-250; ImageDate: Wed Aug 29 10:49:53 EEST 2018; PORTAL version: 5.6.9; API Version: JS API version: 343; STB API version: 146; Player Engine version: 0x58c";
const DEFAULT_STB_UA: &str = "Mozilla/5.0 (QtEmbedded; U; Linux; C) AppleWebKit/533.3 (KHTML, like Gecko) MAG200 stbapp ver: 2 rev: 250 Safari/533.3";

fn stb_user_agent(p: &Playlist) -> String {
    if p.user_agent.is_empty() || p.user_agent == "OpenTV/0.1 (Android)" {
        DEFAULT_STB_UA.to_string()
    } else {
        p.user_agent.clone()
    }
}

/// scheme://host[:port] of a URL (for Referer and relative logos).
fn stalker_origin(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => format!("{scheme}://{}", rest.split('/').next().unwrap_or("")),
        None => url.to_string(),
    }
}

/// Candidate portal API endpoints for a portal URL, most common first (a trailing /c is the web path).
fn stalker_endpoints(url: &str) -> Vec<String> {
    let root = url.trim().trim_end_matches('/');
    let root = root
        .strip_suffix("/c")
        .unwrap_or(root)
        .trim_end_matches('/');
    [
        "portal.php",
        "c/portal.php",
        "server/load.php",
        "stalker_portal/server/load.php",
        "magLoad.php",
    ]
    .iter()
    .map(|p| format!("{root}/{p}"))
    .collect()
}

/// A fetch error without the address (it holds the provider login).
fn redact(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, _) => format!("the provider answered HTTP {code}"),
        ureq::Error::Transport(t) => format!("can't reach the provider ({})", t.kind()),
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "jasktv-provider-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::create_dir_all(&d);
        d
    }

    #[test]
    fn a_missing_or_old_live_list_is_due_and_a_failed_one_rests() {
        let (now, hour) = (1_800_000_000_000, 3_600_000);
        let due = |fetched_at: i64, error: Option<&str>, bare: bool| {
            let state = ListState { fetched_at, last_error: error.map(String::from), ..Default::default() };
            good_for(&state, LIVE[1], bare, now).is_zero()
        };
        assert!(due(0, None, false), "never fetched");
        assert!(due(now - 7 * hour, None, false) && !due(now - hour, None, false));
        assert!(due(now - hour, Some("busy"), false) && !due(now - 60_000, Some("busy"), false));
        assert!(due(now - hour, None, true) && !due(now - 60_000, None, true), "nothing tracked of it");
    }

    /// A phone or TV puts its lists off for ten minutes after it is opened, but not one it never had, of whichever kind.
    #[test]
    fn a_first_playlist_of_any_kind_is_not_put_off() {
        let dir = temp_dir("first");
        let link = Link::load(dir.join("state.json"), "", 7000, "full", vec![]);
        // The free channels are a playlist too while there is no other.
        link.put_record("st", crate::free::SETTING, serde_json::json!(false)).unwrap();
        let p = Provider::new(dir.join("provider"), link.clone(), true);
        assert!(!p.awaited(), "with no playlist nothing is waited for");
        for kind in ["M3U", "STALKER", "XTREAM"] {
            link.put_record("pl", "one", serde_json::json!({ "kind": kind, "url": "http://made.up", "username": "u" })).unwrap();
            assert!(p.awaited(), "{kind}");
            let here = p.dir.join(&p.playlists()[0].key);
            std::fs::create_dir_all(&here).unwrap();
            for a in actions_for(&p.playlists()[0]).into_iter().filter(|a| *a != GUIDE) { std::fs::write(here.join(file_name(a)), "[]").unwrap(); }
            assert!(!p.awaited(), "{kind}: its lists are here, and a guide that isn't can wait");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn waiting_checks_the_playlists_without_copying_them_or_the_list_state() {
        let dir = temp_dir("deferral-wait");
        let link = Link::load(dir.join("state.json"), "", 7000, "full", vec![]);
        link.set_in_app("launch".into());
        link.put_record("pl", "one", serde_json::json!({ "kind": "M3U", "url": "http://made.up", "username": "u" })).unwrap();
        let p = Provider::new(dir.join("provider"), link.clone(), true);
        let key = p.playlists()[0].key.clone();
        for action in ["get_live_categories", "get_live_streams"] {
            p.state.lock().unwrap().insert(format!("{key}/{action}"), ListState { last_error: Some("busy".into()), ..Default::default() });
        }
        assert!(!p.awaited(), "every missing list was already tried");
        p.playlist_copies.store(0, std::sync::atomic::Ordering::Relaxed);
        p.wait_out_deferral(link.sign_in_epoch(), Duration::from_millis(200));
        assert_eq!(p.playlist_copies(), 0, "the wait copied the playlists each half second");
        let keys: Vec<String> = p.playlists().iter().map(|p| p.key.clone()).collect();
        p.playlist_copies.store(0, std::sync::atomic::Ordering::Relaxed);
        assert!(p.same_playlists(&keys));
        link.remove_and_share("pl", "one", |_| {}).unwrap();
        assert!(!p.same_playlists(&keys), "a removed playlist is noticed");
        assert_eq!(p.playlist_copies(), 0, "the wait copied the playlists each half second");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_provider_deferral_rests_until_a_missing_playlist_comes_or_its_span_ends() {
        let dir = temp_dir("deferral-rest");
        let link = Link::load(dir.join("state.json"), "", 7000, "full", vec![]);
        link.set_in_app("launch".into());
        // The free channels are a playlist too while there is no other.
        link.put_record("st", crate::free::SETTING, serde_json::json!(false)).unwrap();
        let p = Provider::new(dir.join("provider"), link.clone(), true);
        let at = Instant::now();
        p.wait_out_deferral(link.sign_in_epoch(), Duration::from_millis(900));
        assert!(at.elapsed() >= Duration::from_millis(850), "the deferral ended early");
        assert_eq!(p.deferral_checks(), 1, "a quiet deferral checked the lists again");
        let watched = p.clone();
        let other = link.clone();
        let adder = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(2);
            while watched.deferral_checks() < 2 && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            other.put_record("pl", "one", serde_json::json!({ "kind": "M3U", "url": "http://made.up", "username": "u" })).unwrap();
        });
        let at = Instant::now();
        p.wait_out_deferral(link.sign_in_epoch(), Duration::from_secs(5));
        let took = at.elapsed();
        adder.join().unwrap();
        assert!(took < Duration::from_secs(2), "adding a playlist took {took:?} to wake the deferral");
        assert!(p.awaited(), "the added playlist still waited for its first lists");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_list_loop_rests_until_lists_change_or_a_refresh_is_asked() {
        let dir = temp_dir("list-rest");
        let link = Link::load(dir.join("state.json"), "", 7000, "full", vec![]);
        link.set_in_app("launch".into());
        link.put_record("pl", "one", serde_json::json!({ "kind": "M3U", "url": "http://made.up", "username": "u" })).unwrap();
        let p = Provider::new(dir.join("provider"), link.clone(), true);
        let keys: Vec<String> = p.playlists().iter().map(|p| p.key.clone()).collect();
        let epoch = link.sign_in_epoch();
        p.list_checks.store(0, std::sync::atomic::Ordering::Relaxed);
        let at = Instant::now();
        p.rest_until_lists_change(epoch, &keys, Instant::now() + Duration::from_millis(900));
        assert!(at.elapsed() >= Duration::from_millis(850), "the list rest ended early");
        assert_eq!(p.list_checks(), 1, "a quiet list wait checked the playlists again");
        let p2 = p.clone();
        let asker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            p2.refresh_now();
        });
        let at = Instant::now();
        p.rest_until_lists_change(epoch, &keys, Instant::now() + Duration::from_secs(5));
        let took = at.elapsed();
        asker.join().unwrap();
        assert!(took < Duration::from_secs(2), "refresh_now took {took:?} to wake the list rest");
        p.force.store(false, std::sync::atomic::Ordering::SeqCst);
        let other = link.clone();
        let adder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            other.put_record("pl", "two", serde_json::json!({ "kind": "M3U", "url": "http://other.up", "username": "u" })).unwrap();
        });
        let at = Instant::now();
        p.rest_until_lists_change(epoch, &keys, Instant::now() + Duration::from_secs(5));
        let took = at.elapsed();
        adder.join().unwrap();
        assert!(took < Duration::from_secs(2), "adding a playlist took {took:?} to wake the list rest");
        let keys: Vec<String> = p.playlists().iter().map(|p| p.key.clone()).collect();
        let other = link.clone();
        let mover = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            other.sign_in_moved_for_test();
        });
        let at = Instant::now();
        p.rest_until_lists_change(epoch, &keys, Instant::now() + Duration::from_secs(5));
        let took = at.elapsed();
        mover.join().unwrap();
        assert!(took < Duration::from_secs(2), "a sign-in took {took:?} to wake the list rest");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn followed_sports_event_categories_come_first() {
        let (sports, regions) = (["nba", "NBA", "f1", "Formula 1"].map(String::from), ["GB", "AU"].map(String::from));
        let rank = |name: &str| slot_rank(name, &sports, &regions);
        assert_eq!(["US| NBA PASS PPV ⁸ᴷ", "ES| F1 PPV", "UK| FORMULA 1 PPV", "NBA EVENTS"].map(rank), [0; 4]);
        assert_eq!(["UK| UEFA PPV", "AU| STAN PPV"].map(rank), [1; 2]);
        assert_eq!(["US| WNBA PPV", "DE| SOCCER PPV", "PPV"].map(rank), [2; 3]);
    }

    #[test]
    fn copy_hashing_counts_and_hashes_the_stream() {
        let mut out: Vec<u8> = Vec::new();
        let (n, hex) = copy_hashing(&mut &b"abc"[..], &mut out).unwrap();
        assert_eq!(n, 3);
        assert_eq!(out, b"abc");
        // sha256("abc"), the standard test vector.
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn stamp_round_trips_and_rejects_garbage() {
        let dir = temp_dir("stamp-io");
        write_stamp(&dir, "get_vod_streams", 3, &sha256_hex(b"abc")).unwrap();
        assert_eq!(
            read_stamp(&stamp_path(&dir, "get_vod_streams")),
            Some((3, sha256_hex(b"abc")))
        );
        for junk in ["", "3", "x abc", "3 ", "3 zz"] {
            std::fs::write(stamp_path(&dir, "get_vod_streams"), junk).unwrap();
            assert_eq!(
                read_stamp(&stamp_path(&dir, "get_vod_streams")),
                None,
                "stamp {junk:?} must not parse"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_vod_stamp_matches_the_status_it_replaces_without_serialising_it() {
        let dir = temp_dir("vod-stamp");
        let link = Link::load(dir.join("state.json"), "", 7000, "full", vec![]);
        let p = Provider::new(dir.join("provider"), link, true);
        {
            let mut state = p.state.lock().unwrap();
            state.insert("src1/get_vod_streams".into(), ListState { fetched_at: 11, bytes: 100, items: 2, last_error: Some("busy".into()) });
            state.insert("src1/get_series".into(), ListState { fetched_at: 12, bytes: 200, items: 3, last_error: None });
            state.insert("src1/get_live_streams".into(), ListState { fetched_at: 13, bytes: 300, items: 4, last_error: None });
        }
        let status = p.status();
        let mut parts: Vec<String> = status.as_object().into_iter().flatten()
            .filter(|(k, _)| k.ends_with("/get_vod_streams") || k.ends_with("/get_series"))
            .map(|(k, s)| format!("{k}:{}:{}:{}", s["bytes"], s["items"], s["fetched_at"]))
            .collect();
        parts.sort();
        p.reset_status_calls();
        reset_list_state_serialised();
        assert_eq!(p.vod_stamp(), parts.join(","));
        assert_eq!(p.status_calls(), 0, "the stamp serialised the provider's status");
        assert_eq!(list_state_serialised(), 0, "the stamp serialised the list state");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_slot_pass_rests_until_someone_looks_and_wakes_when_they_do() {
        let dir = temp_dir("slots-wait");
        let link = Link::load(dir.join("state.json"), "", 7000, "full", vec![]);
        link.set_in_app("launch".into());
        let p = Provider::new(dir.join("provider"), link, true);
        let other = p.clone();
        std::thread::spawn(move || other.run_slots());
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(p.slots_done.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing was asked of it");
        assert_eq!(p.slot_rests(), 1, "a quiet wait checked more than once");
        let at = Instant::now();
        p.want_slots(vec![], vec![]);
        while p.slots_done.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            assert!(at.elapsed() < Duration::from_millis(500), "wanting slots did not wake the pass");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(at.elapsed() < Duration::from_millis(200), "the look took {:?} to wake the pass", at.elapsed());
        assert!(!p.slots_due());
        let at = Instant::now();
        while p.slot_rests() < 2 {
            assert!(at.elapsed() < Duration::from_millis(500), "the pass did not go back to rest");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Looking again while it is not due must leave it resting, not wake it for nothing.
        p.want_slots(vec![], vec![]);
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(p.slot_rests(), 2, "a look that made it no more due woke it anyway");
        assert!(p.slots_done.load(std::sync::atomic::Ordering::SeqCst) > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn waiting_for_the_vod_lists_rests_until_they_move_or_the_timeout_ends() {
        let dir = temp_dir("vod-wait");
        let link = Link::load(dir.join("state.json"), "", 7000, "full", vec![]);
        let p = Provider::new(dir.join("provider"), link, true);
        let seen = p.vod_version();
        let noisy = p.clone();
        let noise = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            noisy.spurious_vod_wake_for_test();
        });
        let at = Instant::now();
        assert_eq!(p.wait_vod(seen, Duration::from_millis(1200)), seen);
        noise.join().unwrap();
        assert!(at.elapsed() >= Duration::from_millis(1100), "the wait ended early");
        assert_eq!(p.vod_checks(), 1, "a quiet wait checked more than once");
        let other = p.clone();
        let mover = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            other.vod_moved();
        });
        let at = Instant::now();
        let now = p.wait_vod(seen, Duration::from_secs(5));
        let elapsed = at.elapsed();
        mover.join().unwrap();
        assert_eq!(now, seen + 1, "the wait woke on the change");
        assert!(elapsed < Duration::from_millis(200), "the move took {elapsed:?} to wake the wait");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stamp_is_stable_for_identical_bytes_and_moves_with_content() {
        let dir = temp_dir("stamp-content");
        let p = dir.join("get_vod_streams.json");
        std::fs::write(&p, b"[{\"a\":1}]").unwrap();
        let first = hash_file(&p).unwrap();
        // A refetch rewrites the file (new mtime) with the same bytes: the stamp must not move,
        // or every periodic fetch would look like a catalogue change.
        std::fs::write(&p, b"[{\"a\":1}]").unwrap();
        assert_eq!(hash_file(&p).unwrap(), first);
        // Same length, different content (a rename, a swapped copy): the stamp must move, or a
        // genuine change would be mistaken for an identical refetch.
        std::fs::write(&p, b"[{\"a\":2}]").unwrap();
        assert_ne!(hash_file(&p).unwrap(), first);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_tmp_keeps_an_identical_file_and_replaces_a_changed_one() {
        let dir = temp_dir("install");
        let action = "get_vod_streams";
        let final_path = dir.join(file_name(action));
        let tmp = dir.join(format!("{action}.part"));
        std::fs::write(&final_path, b"[1]").unwrap();
        write_stamp(&dir, action, 3, &sha256_hex(b"[1]")).unwrap();

        std::fs::write(&tmp, b"[1]").unwrap();
        assert!(
            !install_tmp(&dir, action, &tmp, 3, &sha256_hex(b"[1]")).unwrap(),
            "byte-identical download must not replace the held file"
        );
        assert_eq!(std::fs::read(&final_path).unwrap(), b"[1]");
        assert!(!tmp.exists(), "the identical temporary is dropped");

        std::fs::write(&tmp, b"[2]").unwrap();
        assert!(
            install_tmp(&dir, action, &tmp, 3, &sha256_hex(b"[2]")).unwrap(),
            "changed content (even at the same length) must replace the held file"
        );
        assert_eq!(std::fs::read(&final_path).unwrap(), b"[2]");
        assert_eq!(
            read_stamp(&stamp_path(&dir, action)),
            Some((3, sha256_hex(b"[2]")))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
