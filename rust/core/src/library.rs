//! Core's own library: films and episodes it has downloaded into its storage folder, served to devices on the home
//! network. A device asks core to fetch a copy (a playlist file, or a torrent through core's TorrServer); core saves
//! it one at a time, keeps an index (library.json) matched by TMDB id, and serves each file with byte ranges so
//! players can seek. Only a full core has a library; a helper never stores or streams.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

mod filing;
mod pieces;
mod receive;
mod send;
#[cfg(test)]
mod flow_tests;
pub use send::Copying;
pub(crate) use send::{Place as ServerPlace, Servers};
/// The most one request to /api/receive may bring.
pub(crate) const RECEIVE_MOST: u64 = 10 << 20;

/// How often waiting copies are looked at again.
const LOOK: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 5_000 });
/// How long a playlist's copy waits after its provider refused it or cut it off, and how often that may happen in a row.
const REFUSED: Duration = Duration::from_millis(if cfg!(test) { 60 } else { 120_000 });
const REFUSALS: u32 = 15;
/// How long one waits after its source couldn't be reached, once more each time and at most this many times that, and how
/// often in a row: a night without the network costs nothing.
const UNREACHED: Duration = Duration::from_millis(if cfg!(test) { 15 } else { 30_000 });
const LONGEST: u32 = 20;
const TRIES: u32 = if cfg!(test) { 20 } else { 80 };
/// What is left free on the disk for everything else.
pub(crate) const SPARE: u64 = if cfg!(test) { 0 } else if cfg!(target_os = "android") { 500 << 20 } else { 1 << 30 };
/// How long a reading of the free space counts for one that waits for room.
const ROOM_TTL: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 30 });
/// How much is written between two looks at the free space.
const LOOK_EVERY: u64 = 256 << 20;

/// Whether a copy may be fetched now. A playlist's file takes the stream its account allows: players go first.
pub enum May {
    Go(Option<Permit>),
    Wait,
}

/// The login a copy is fetched through, for as long as this is held.
pub struct Permit {
    /// Something plays: let go of the connection.
    pub stopped: Box<dyn Fn() -> bool + Send>,
    pub held: Option<Box<dyn std::any::Any + Send>>,
}

/// How a fetch ended, when it didn't fail for good.
enum End {
    Done,
    /// It gave way to a player: the rest later.
    Paused,
    /// The provider said no, or stopped sending: later too.
    Refused(String),
    /// The source couldn't be reached, or the connection broke.
    Unreached(String),
    /// It can't go on now for a reason of this device's own ("mobile", "full", "folder"): see [`Library::hold`].
    Held(&'static str),
    /// Somebody paused it, or took it out: its entry says what it is now.
    Left,
}

/// What a provider answers when its account is in use elsewhere, or it is out of order for a while.
fn passing(status: u16) -> bool {
    matches!(status, 401 | 403 | 406 | 408 | 409 | 423 | 500..=599) || jasktv_engine::codes::taken(status)
}

/// How long `/api/saves` reuses a free-space reading before probing the disk again.
const FREE_TTL: Duration = Duration::from_secs(2);

#[derive(Default)]
struct FreeCache {
    /// Last probe time and its answer (`None` when the disk couldn't be read).
    last: Option<(Instant, Option<u64>)>,
}

impl FreeCache {
    fn get(
        &mut self,
        now: Instant,
        ttl: Duration,
        probe: impl FnOnce() -> Option<u64>,
    ) -> Option<u64> {
        if let Some((at, bytes)) = self.last {
            if now.saturating_duration_since(at) < ttl {
                return bytes;
            }
        }
        let bytes = probe();
        self.last = Some((now, bytes));
        bytes
    }

    fn invalidate(&mut self) {
        self.last = None;
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Item {
    pub id: String,
    /// "movie" or "episode".
    pub kind: String,
    pub tmdb: Option<i64>,
    /// The film's title, or the show's name for an episode.
    pub title: String,
    pub year: Option<i32>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub episode_title: Option<String>,
    /// Where the copy came from, as shown to people ("Provider · 1080p", "Torrent · 2160p HDR").
    pub label: String,
    pub poster: Option<String>,
    /// "queued", "running", "paused", "done", "failed", or "incoming": another device sends it here (receive.rs).
    pub state: String,
    /// Why a queued copy isn't fetched yet: "playing" (its playlist's stream is in use), "refused" (the provider said
    /// no; it is tried again), "network" (its source couldn't be reached), "mobile" (this device is on mobile data),
    /// "full" (the disk is) or "folder" (its folder isn't there: a drive that is unplugged). Null: it is only waiting for its turn.
    pub waiting: Option<String>,
    pub error: Option<String>,
    pub size: u64,
    pub got: u64,
    pub added: i64,
    /// The folder it is in, when that isn't the storage folder itself.
    pub root: String,
    /// Its file under that folder, parts divided by "/".
    pub file: String,
    /// How the playlist wants its player to call itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Of a stream that comes in pieces: how many are here, and how many there are.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pieces: Option<(u32, u32)>,
    /// A finished one whose file isn't where it was put: "gone", or "away" when its whole folder can't be reached.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing: Option<String>,
    /// On its way to the media server, or there too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copying: Option<Copying>,
    /// The device that sent it here, by name, and what it is there ("<device>:<id>").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Where to fetch it from. Can hold provider credentials: kept in the index, never listed to devices.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source: String,
    /// The source media key it came from (matches a Source.key in /api/sources); not a credential.
    pub source_key: Option<String>,
    /// The profile that asked for it, where the app said.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub by: String,
    /// Bytes per second last measured while downloading; 0 when not running.
    pub speed: u64,
    /// Unix ms of the last progress or state update.
    pub updated_at: i64,
}

/// What was chosen for downloads on this device: downloads.json, beside the list.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
pub struct Choices {
    /// Where the Download button sends one: "here" or "server". Empty: never chosen.
    pub to: String,
    /// Mobile data may be used.
    pub mobile: bool,
    /// Where new ones go. Empty: the storage folder.
    pub dir: String,
}

/// A finished copy, for the media library (media.rs): it is one of your files without its folder being added.
#[derive(Clone)]
pub struct Kept {
    pub root: PathBuf,
    pub path: PathBuf,
    pub item: Item,
}

pub struct Library {
    dir: PathBuf,
    items: Mutex<Vec<Item>>,
    wake: Condvar,
    http: ureq::Agent,
    /// Last free-space probe, so `/api/saves` polling doesn't spawn `df`/stat every second.
    free: Mutex<FreeCache>,
    /// Called after each finished download (core rescans its media, so the new file plays everywhere).
    pub on_done: Mutex<Option<Box<dyn Fn() + Send>>>,
    /// The token to send when a copy is fetched from this core itself (saved addresses don't hold it).
    pub own_token: Mutex<Option<Box<dyn Fn(&str) -> Option<String> + Send>>>,
    /// Asked before each fetch; without it everything may go.
    pub may: Mutex<Option<Box<dyn Fn(&Item) -> May + Send>>>,
    said: Mutex<Option<Saving>>,
    choices: Mutex<Choices>,
    /// Where a copy is fetched from now, by its key: an address kept on disk may have run out, or name a port core no longer has.
    pub address: Mutex<Option<Box<dyn Fn(&Item) -> Option<(String, Option<String>)> + Send>>>,
    /// Whether this device is on mobile data.
    pub on_mobile: Mutex<fn() -> bool>,
    /// The free space where one waits for room.
    room: Mutex<FreeCache>,
    /// The media server's addresses, and what this device is there (send.rs).
    pub servers: Mutex<Option<Servers>>,
    /// Told when a send is asked for or its entry changes.
    sends: Condvar,
    receiving: Mutex<receive::Checks>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn extension(url: &str, content_type: Option<&str>) -> String {
    let path = url.split(['?', '#']).next().unwrap_or("");
    let ext = path
        .rsplit('/')
        .next()
        .and_then(|f| f.rsplit_once('.'))
        .map(|(_, e)| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some(e @ ("mkv" | "mp4" | "m4v" | "avi" | "ts" | "webm" | "mov")) => e.to_string(),
        _ => match content_type.unwrap_or("") {
            t if t.contains("matroska") => "mkv".into(),
            t if t.contains("mp2t") => "ts".into(),
            _ => "mp4".into(),
        },
    }
}

/// What is being saved, for the app to show outside its own window.
#[derive(Clone, Debug, PartialEq)]
pub enum Saving {
    /// `percent`: none while its size isn't known. `more`: how many wait behind it.
    Running { title: String, percent: Option<u8>, more: usize },
    /// One is to come, and can't now: its playlist's stream is in use, or it was refused.
    Waiting { title: String, more: usize },
    Nothing,
}

/// One that has ended, for good or in failure.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved { pub id: String, pub title: String, pub done: bool, pub tmdb: Option<i64>, pub show: bool, pub name: String, pub by: String }

type Tell = Box<dyn Fn(Saving, Option<Saved>) + Send + Sync>;
static TELL: OnceLock<Tell> = OnceLock::new();

/// `tell` hears what is being saved, each time that changes by a percent or more, and with it the one that has just ended.
pub fn on_saving(tell: impl Fn(Saving, Option<Saved>) + Send + Sync + 'static) { let _ = TELL.set(Box::new(tell)); }

/// "A Show S1 E2", or a film's title.
fn called(i: &Item) -> String {
    match (i.season, i.episode) { (Some(s), Some(e)) => format!("{} S{s} E{e}", i.title), _ => i.title.clone() }
}

fn saving(items: &[Item]) -> Saving {
    let queued: Vec<&Item> = items.iter().filter(|i| i.state == "queued").collect();
    if let Some(i) = items.iter().find(|i| i.state == "running") {
        return Saving::Running { title: called(i), percent: (i.size > 0).then(|| (i.got.min(i.size) * 100 / i.size) as u8), more: queued.len() };
    }
    // One on its way to the server keeps a phone awake as a download does.
    if let Some((i, c)) = items.iter().find_map(|i| Some((i, i.copying.as_ref().filter(|c| matches!(c.state.as_str(), "running" | "checking"))?))) {
        return Saving::Running { title: format!("{} to {}", called(i), c.to), percent: (i.size > 0).then(|| (c.got.min(i.size) * 100 / i.size) as u8), more: 0 };
    }
    queued.first().map_or(Saving::Nothing, |i| Saving::Waiting { title: called(i), more: queued.len() - 1 })
}

/// The destination policy for one library fetch: the initial host may be local (a home add-on or provider), on any
/// port except core's own; a public source gets no local allowance at all.
struct Gate { allow: Option<String>, through_core: bool }

impl Gate {
    fn for_url(url: &str) -> Gate {
        Gate { allow: crate::api::addons::local_authority(url), through_core: crate::api::addons::is_core_address(url) }
    }
}

impl Library {
    /// Tells the app how things stand, if that isn't what it was last told.
    fn say(&self, ended: Option<Saved>) {
        let Some(tell) = TELL.get() else { return };
        let now = saving(&self.items.lock().unwrap());
        let mut said = self.said.lock().unwrap();
        if ended.is_none() && said.as_ref() == Some(&now) { return; }
        *said = Some(now.clone());
        tell(now, ended);
    }

    pub fn new(dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        let mut items: Vec<Item> = crate::link::read_kept(&dir.join("library.json")).unwrap_or_default();
        // A download that was running when core stopped carries on from where it got to.
        for i in items.iter_mut().filter(|i| i.state == "running") {
            i.state = "queued".into();
            i.speed = 0;
            i.updated_at = now_ms();
        }
        for c in items.iter_mut().filter_map(|i| i.copying.as_mut()).filter(|c| c.state == "running") { (c.state, c.speed) = ("queued".into(), 0); }
        let choices = crate::link::read_kept(&dir.join("downloads.json")).unwrap_or_default();
        let http = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(120))
            .build();
        Library {
            dir,
            items: Mutex::new(items),
            wake: Condvar::new(),
            http,
            free: Mutex::new(FreeCache::default()),
            on_done: Mutex::new(None),
            own_token: Mutex::new(None),
            may: Mutex::new(None),
            said: Mutex::new(None),
            choices: Mutex::new(choices),
            address: Mutex::new(None),
            on_mobile: Mutex::new(crate::home::metered as fn() -> bool),
            room: Mutex::new(FreeCache::default()),
            servers: Mutex::new(None),
            sends: Condvar::new(),
            receiving: Mutex::default(),
        }
    }

    /// The storage folder: the list is kept in it, and the copies too unless another was chosen.
    pub fn dir(&self) -> &PathBuf {
        &self.dir
    }

    /// Where new copies go.
    pub fn folder(&self) -> PathBuf {
        let c = self.choices.lock().unwrap();
        if c.dir.is_empty() { self.dir.clone() } else { PathBuf::from(&c.dir) }
    }

    pub fn choices(&self) -> Choices {
        self.choices.lock().unwrap().clone()
    }

    /// What was changed counts at once: those that waited for it are looked at again.
    pub fn choose(&self, change: impl FnOnce(&mut Choices)) {
        let mut c = self.choices.lock().unwrap();
        change(&mut c);
        if let Ok(text) = serde_json::to_string(&*c) {
            if let Err(e) = crate::link::write_kept(&self.dir.join("downloads.json"), &text) { eprintln!("library: can't write what was chosen: {e}"); }
        }
        drop(c);
        self.invalidate_free();
        self.wake.notify_all();
        self.sends.notify_all();
    }

    /// Whether new copies can be put in `dir`: in words when they can't. It is made if its parent is there.
    pub fn usable(dir: &Path) -> Result<(), String> {
        if !dir.is_absolute() { return Err("Give the folder’s whole address.".into()); }
        if !dir.is_dir() { std::fs::create_dir(dir).map_err(|_| "That folder isn’t there.".to_string())?; }
        let probe = dir.join(".jasktv-try");
        std::fs::write(&probe, b"").map_err(|_| "zedTV can’t write in that folder.".to_string())?;
        let _ = std::fs::remove_file(probe);
        Ok(())
    }

    fn root_of(&self, i: &Item) -> PathBuf {
        if i.root.is_empty() { self.dir.clone() } else { PathBuf::from(&i.root) }
    }

    /// The file of a copy, whole or not.
    fn place(&self, i: &Item) -> PathBuf {
        filing::place(&self.root_of(i), &i.file)
    }

    /// Every finished copy, for the media library.
    pub fn kept(&self) -> Vec<Kept> {
        let items = self.items.lock().unwrap();
        items.iter().filter(|i| i.state == "done" && !i.file.is_empty())
            .map(|i| Kept { root: self.root_of(i), path: self.place(i), item: Item { source: String::new(), ..i.clone() } }).collect()
    }

    /// Looks whether the finished files are where they were put. It asks the disk, so not from a thread somebody waits for.
    /// True when that changed.
    pub fn look_for_files(&self) -> bool {
        let all: Vec<(String, PathBuf, PathBuf)> = self.items.lock().unwrap().iter().filter(|i| i.state == "done").map(|i| (i.id.clone(), self.root_of(i), self.place(i))).collect();
        let mut roots: HashMap<PathBuf, bool> = HashMap::new();
        let mut changed = false;
        for (id, root, file) in all {
            let is = if file.is_file() { None } else if *roots.entry(root.clone()).or_insert_with(|| root.is_dir()) { Some("gone") } else { Some("away") };
            self.set(&id, |i| if i.missing.as_deref() != is { i.missing = is.map(Into::into); changed = true; });
        }
        if changed { self.save(&self.items.lock().unwrap()); }
        changed
    }

    /// Bytes of finished copies and of the parts of others.
    pub fn used(&self) -> u64 {
        self.items.lock().unwrap().iter().filter(|i| i.missing.is_none()).map(|i| if i.state == "done" { i.size } else { i.got }).sum()
    }

    fn save(&self, items: &[Item]) {
        if let Ok(text) = serde_json::to_string_pretty(items) {
            if let Err(e) = crate::link::write_kept(&self.dir.join("library.json"), &text) {
                eprintln!("library: can't write its list: {e}");
            }
        }
    }

    fn free_bytes_cached(&self) -> Option<u64> {
        let dir = self.folder();
        self.free
            .lock()
            .unwrap()
            .get(Instant::now(), FREE_TTL, || free_bytes(&dir))
    }

    fn invalidate_free(&self) {
        self.free.lock().unwrap().invalidate();
        self.room.lock().unwrap().invalidate();
    }

    /// Everything in the library and queue, newest first, without sources.
    pub fn list(&self) -> Value {
        self.list_with_free(|| self.free_bytes_cached().unwrap_or(0))
    }

    fn list_with_free(&self, free: impl FnOnce() -> u64) -> Value {
        // Snapshot under the lock, then serialize and inspect the disk without blocking add,
        // remove or download-progress updates.
        let mut snapshot: Vec<Item> = {
            let items = self.items.lock().unwrap();
            items
                .iter()
                .map(|i| {
                    let mut i = i.clone();
                    i.source.clear();
                    (i.agent, i.origin) = (None, None);
                    i
                })
                .collect()
        };
        snapshot.reverse();
        let out: Vec<Value> = snapshot
            .into_iter()
            .map(|i| serde_json::to_value(i).unwrap_or(Value::Null))
            .collect();
        // Unknown free space reads as 0 ("don't show it"), never null: clients parse `free` as a plain number.
        json!({ "items": out, "free": free() })
    }

    /// Everything as the Downloads list has it: what is fetched, what comes from another device, the queue in its order, those
    /// that are paused or failed, and then the finished ones, newest first. At most `most`; with how many more there are.
    pub fn rows(&self, most: usize) -> (Vec<Value>, usize) {
        let mut all: Vec<(u8, usize, Item, PathBuf)> = {
            let items = self.items.lock().unwrap();
            items.iter().enumerate().map(|(n, i)| {
                let rank = match i.state.as_str() { "running" => 0, "incoming" => 1, "queued" => 2, "paused" => 3, "failed" => 4, _ => 5 };
                (rank, if rank == 5 { usize::MAX - n } else { n }, Item { source: String::new(), agent: None, origin: None, ..i.clone() }, self.place(i))
            }).collect()
        };
        all.sort_by_key(|(rank, n, ..)| (*rank, *n));
        let more = all.len().saturating_sub(most);
        let rows = all.into_iter().take(most).map(|(_, _, i, path)| {
            let filed = !i.file.is_empty();
            let mut v = serde_json::to_value(i).unwrap_or(Value::Null);
            if filed { v["path"] = json!(path.to_string_lossy()); }
            v
        });
        (rows.collect(), more)
    }

    /// The free space where new copies go.
    pub fn free(&self) -> u64 { self.free_bytes_cached().unwrap_or(0) }

    /// The finished copy whose file is at `path`.
    pub fn at(&self, path: &Path) -> Option<String> {
        self.items.lock().unwrap().iter().find(|i| i.state == "done" && self.place(i) == path).map(|i| i.id.clone())
    }

    /// Adds a copy to fetch. The body: kind, tmdb, title, year, season, episode, episode_title, label, poster, url, key.
    pub fn add(&self, body: &Value) -> Result<String, String> {
        let url = body["url"]
            .as_str()
            .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
            .ok_or("url missing")?;
        let title = body["title"]
            .as_str()
            .filter(|t| !t.trim().is_empty())
            .ok_or("title missing")?;
        let source_key: Option<String> = body["key"].as_str().map(Into::into);
        let mut items = self.items.lock().unwrap();
        // The same copy again: the existing entry, retried if it had failed or its file is gone. By its key too: the address
        // of one file isn't always the same.
        if let Some(i) = items.iter_mut().find(|i| i.state != "incoming" && (i.source == url || source_key.is_some() && i.source_key == source_key)) {
            // Only a requeued failure changes state (as in retry); a running copy keeps its live speed sample.
            if i.state == "failed" || i.missing.as_deref() == Some("gone") {
                if i.missing.take().is_some() { (i.file, i.root, i.got) = (String::new(), String::new(), 0); }
                i.source = url.into();
                i.state = "queued".into();
                i.error = None;
                i.speed = 0;
                i.updated_at = now_ms();
            }
            if source_key.is_some() {
                i.source_key = source_key.clone();
            }
            let id = i.id.clone();
            self.save(&items);
            self.wake.notify_all();
            return Ok(id);
        }
        let now = now_ms();
        let id = format!(
            "{:x}",
            now as u64 ^ (items.len() as u64).wrapping_mul(0x9e37_79b9)
        );
        let int = |k: &str| body[k].as_i64();
        items.push(Item {
            id: id.clone(),
            kind: body["kind"].as_str().unwrap_or("movie").into(),
            tmdb: int("tmdb"),
            title: title.trim().into(),
            year: int("year").map(|v| v as i32),
            season: int("season").map(|v| v as i32),
            episode: int("episode").map(|v| v as i32),
            episode_title: body["episode_title"].as_str().map(Into::into),
            label: body["label"].as_str().unwrap_or("").into(),
            poster: body["poster"].as_str().map(Into::into),
            state: "queued".into(),
            error: None,
            size: 0,
            got: 0,
            added: now,
            source: url.into(),
            source_key,
            agent: body["agent"].as_str().map(Into::into),
            by: body["by"].as_str().unwrap_or("").into(),
            speed: 0,
            updated_at: now,
            ..Default::default()
        });
        self.save(&items);
        self.wake.notify_all();
        drop(items);
        self.say(None);
        Ok(id)
    }

    /// Stops and deletes a copy (its file and its entry). A file that can't be deleted keeps its entry, so it isn't lost sight of.
    pub fn remove(&self, id: &str) -> bool {
        let mut items = self.items.lock().unwrap();
        let Some(pos) = items.iter().position(|i| i.id == id) else {
            return false;
        };
        if let Err(e) = filing::delete(&self.root_of(&items[pos]), &items[pos].file) {
            eprintln!("library: {} can't be deleted: {}", items[pos].file, e.kind());
            return false;
        }
        items.remove(pos);
        self.save(&items);
        drop(items);
        self.invalidate_free();
        self.wake.notify_all();
        self.sends.notify_all();
        self.say(None);
        true
    }

    /// Requeues a failed download, or one whose file is gone (no other, so a queued or running copy isn't started twice).
    pub fn retry(&self, id: &str) -> bool {
        let mut items = self.items.lock().unwrap();
        let Some(i) = items.iter_mut().find(|i| i.id == id && (i.state == "failed" || i.missing.as_deref() == Some("gone"))) else {
            return false;
        };
        if i.missing.take().is_some() { (i.file, i.root, i.got, i.copying) = (String::new(), String::new(), 0, None); }
        i.state = "queued".into();
        i.error = None;
        i.speed = 0;
        i.updated_at = now_ms();
        self.save(&items);
        self.wake.notify_all();
        true
    }

    /// Stops one until it is told to go on. What is here of it stays.
    pub fn pause(&self, id: &str) -> bool {
        self.turn(id, &["queued", "running"], "paused")
    }

    pub fn resume(&self, id: &str) -> bool {
        self.turn(id, &["paused"], "queued")
    }

    fn turn(&self, id: &str, from: &[&str], to: &str) -> bool {
        let mut items = self.items.lock().unwrap();
        let Some(i) = items.iter_mut().find(|i| i.id == id && from.contains(&i.state.as_str())) else { return false };
        (i.state, i.waiting, i.speed, i.updated_at) = (to.into(), None, 0, now_ms());
        self.save(&items);
        drop(items);
        self.wake.notify_all();
        self.say(None);
        true
    }

    /// Lets one go before the others that wait.
    pub fn first(&self, id: &str) -> bool {
        let mut items = self.items.lock().unwrap();
        let Some(at) = items.iter().position(|i| i.id == id && i.state == "queued") else { return false };
        let Some(to) = items.iter().position(|i| i.state == "queued").filter(|to| *to < at) else { return true };
        let one = items.remove(at);
        items.insert(to, one);
        self.save(&items);
        self.wake.notify_all();
        true
    }

    /// The finished file for [id], to serve.
    pub fn file(&self, id: &str) -> Option<(PathBuf, String)> {
        let items = self.items.lock().unwrap();
        items
            .iter()
            .find(|i| i.id == id && i.state == "done")
            .map(|i| (self.place(i), i.file.clone()))
    }

    /// Why one can't be fetched now, for a reason of this device's own.
    fn hold(&self, i: &Item) -> Option<&'static str> {
        if !self.choices.lock().unwrap().mobile && (*self.on_mobile.lock().unwrap())() { return Some("mobile"); }
        let root = if i.file.is_empty() { self.folder() } else { self.root_of(i) };
        if root == self.dir { let _ = std::fs::create_dir_all(&root); }
        // Not made anew: where a drive is unplugged that would be a folder on another one.
        if !root.is_dir() { return Some("folder"); }
        let free = if root == self.folder() { self.room.lock().unwrap().get(Instant::now(), ROOM_TTL, || free_bytes(&root)) } else { free_bytes(&root) };
        let needs = SPARE + i.size.saturating_sub(i.got);
        free.is_some_and(|f| f < needs).then_some("full")
    }

    /// The next copy that may be fetched. Waits for one.
    fn next(&self, refused: &HashMap<String, (u32, Instant, &'static str)>) -> (Item, Option<Permit>) {
        loop {
            let queued: Vec<Item> = {
                let mut items = self.items.lock().unwrap();
                while !items.iter().any(|i| i.state == "queued") {
                    items = self.wake.wait(items).unwrap();
                }
                items.iter().filter(|i| i.state == "queued").cloned().collect()
            };
            // Asked without the list's lock: it may take a moment. One that has to wait doesn't hold up the others.
            for item in queued {
                let later = refused.get(&item.id).filter(|(_, until, _)| Instant::now() < *until).map(|(_, _, why)| *why).or_else(|| self.hold(&item));
                let may = if later.is_some() { May::Wait } else { self.may.lock().unwrap().as_ref().map_or(May::Go(None), |may| may(&item)) };
                let mut items = self.items.lock().unwrap();
                let Some(i) = items.iter_mut().find(|i| i.id == item.id && i.state == "queued") else { continue };
                match may {
                    May::Go(permit) => {
                        i.state = "running".into();
                        i.waiting = None;
                        i.speed = 0;
                        i.updated_at = now_ms();
                        return (i.clone(), permit);
                    }
                    May::Wait => i.waiting = Some(later.unwrap_or("playing").into()),
                }
            }
            let items = self.items.lock().unwrap();
            drop(self.wake.wait_timeout(items, LOOK).unwrap());
        }
    }

    /// Fetches queued copies, one at a time, for as long as core runs.
    pub fn run(&self) {
        // How often in a row each one was put off, until when, and why.
        let mut refused: HashMap<String, (u32, Instant, &'static str)> = HashMap::new();
        loop {
            let (mut next, permit) = self.next(&refused);
            self.say(None);
            let before = next.got;
            // Its address as it is now; the one it was asked with when it can't be told.
            let now = self.address.lock().unwrap().as_ref().and_then(|a| a(&next));
            let (address, agent) = now.unwrap_or_else(|| (next.source.clone(), next.agent.clone()));
            let result = self.fetch(&mut next, &address, agent.as_deref(), permit.as_ref());
            // The connection is closed by now: whoever waits for the login may have it.
            drop(permit);
            let mut items = self.items.lock().unwrap();
            refused.retain(|id, _| items.iter().any(|i| i.id == *id));
            let mut ended = None;
            match items.iter_mut().find(|i| i.id == next.id) {
                // Taken out while it was fetched: what was written since goes too.
                None => { let _ = filing::delete(&self.root_of(&next), &next.file); }
                Some(i) => {
                    i.speed = 0;
                    i.updated_at = now_ms();
                    // Some of it came: it isn't refused for good.
                    if i.got > before {
                        refused.remove(&next.id);
                    }
                    let times = refused.get(&next.id).map_or(0, |(n, ..)| *n) + 1;
                    let running = i.state == "running";
                    let mut put_off = |i: &mut Item, why: &'static str, e: &str, wait: Duration| {
                        eprintln!("library: {} waits: {e}", i.title);
                        (i.state, i.waiting) = ("queued".into(), Some(why.into()));
                        refused.insert(i.id.clone(), (times, Instant::now() + wait, why));
                    };
                    match result {
                        // Even one that was paused in its last moment: it is here.
                        Ok(End::Done) => {
                            (i.state, i.waiting, i.error, i.missing) = ("done".into(), None, None, None);
                            eprintln!("library: saved {}", i.file);
                            if let Some(f) = self.on_done.lock().unwrap().as_ref() {
                                f();
                            }
                        }
                        _ if !running => {}
                        Ok(End::Left) => i.state = "queued".into(),
                        Ok(End::Paused) => (i.state, i.waiting) = ("queued".into(), Some("playing".into())),
                        Ok(End::Held(why)) => (i.state, i.waiting) = ("queued".into(), Some(why.into())),
                        Ok(End::Refused(e)) if times < REFUSALS => put_off(i, "refused", &e, REFUSED),
                        Ok(End::Unreached(e)) if times < TRIES => put_off(i, "network", &e, UNREACHED * times.min(LONGEST)),
                        Err(e) | Ok(End::Refused(e) | End::Unreached(e)) => {
                            i.state = "failed".into();
                            i.waiting = None;
                            eprintln!("library: {} failed: {e}", i.title);
                            i.error = Some(e);
                            refused.remove(&next.id);
                        }
                    }
                    if matches!(i.state.as_str(), "done" | "failed") {
                        ended = Some(Saved { id: i.id.clone(), title: called(i), done: i.state == "done", tmdb: i.tmdb, show: i.kind == "episode", name: i.title.clone(), by: i.by.clone() });
                    }
                }
            }
            self.save(&items);
            drop(items);
            self.invalidate_free();
            self.say(ended);
        }
    }

    fn set(&self, id: &str, f: impl FnOnce(&mut Item)) -> bool {
        let mut items = self.items.lock().unwrap();
        match items.iter_mut().find(|i| i.id == id) {
            Some(i) => {
                f(i);
                true
            }
            None => false,
        }
    }

    /// Gives one its place in the folder for new copies.
    fn file_it(&self, item: &mut Item, ext: &str) -> Result<(), End> {
        let root = self.folder();
        if !root.is_dir() { return Err(End::Held("folder")); }
        let mut items = self.items.lock().unwrap();
        let taken = items.iter().filter(|i| !i.file.is_empty() && self.root_of(i) == root).map(|i| i.file.to_lowercase()).collect();
        item.file = filing::claim(&root, item, ext, &taken);
        item.root = if root == self.dir { String::new() } else { root.to_string_lossy().into_owned() };
        match items.iter_mut().find(|i| i.id == item.id) {
            Some(i) => (i.file, i.root) = (item.file.clone(), item.root.clone()),
            None => return Err(End::Left),
        }
        Ok(())
    }

    /// Its part, opened to be written on from `have`: everything after that goes.
    fn open_part(&self, item: &Item, have: u64) -> Result<std::fs::File, String> {
        let part = filing::part_of(&self.place(item));
        let words = |e: std::io::Error| format!("Couldn’t write the download: {}", said(&e));
        if let Some(dir) = part.parent() { std::fs::create_dir_all(dir).map_err(words)?; }
        let mut out = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(part).map_err(words)?;
        out.set_len(have).map_err(words)?;
        out.seek(SeekFrom::End(0)).map_err(words)?;
        Ok(out)
    }

    /// The part becomes the file. Never over another: one that turned up there meanwhile keeps its name.
    fn finish(&self, item: &mut Item, got: u64) -> Result<(), String> {
        let words = |e: std::io::Error| format!("Couldn’t finish the download: {}", said(&e));
        let part = filing::part_of(&self.place(item));
        if self.place(item).exists() {
            let ext = item.file.rsplit('.').next().unwrap_or("mkv").to_string();
            let mut items = self.items.lock().unwrap();
            let taken = items.iter().filter(|i| self.root_of(i) == self.root_of(item)).map(|i| i.file.to_lowercase()).collect();
            item.file = filing::claim(&self.root_of(item), item, &ext, &taken);
            if let Some(i) = items.iter_mut().find(|i| i.id == item.id) { i.file = item.file.clone(); }
        }
        std::fs::rename(part, self.place(item)).map_err(words)?;
        self.set(&item.id, |i| (i.got, i.size, i.speed, i.updated_at) = (got, got, 0, now_ms()));
        Ok(())
    }

    /// Notes how far one is, a few times a second at most, and says when it has to stop.
    fn tick(&self, id: &str, m: &mut Meter, got: u64) -> Option<End> {
        let elapsed = m.shown.elapsed();
        if elapsed <= Duration::from_millis(500) { return None; }
        let now = got.saturating_sub(m.last) as f64 / elapsed.as_secs_f64();
        m.speed = if m.speed == 0.0 { now } else { m.speed * 0.7 + now * 0.3 };
        (m.shown, m.last) = (Instant::now(), got);
        let mut running = false;
        self.set(id, |i| {
            running = i.state == "running";
            (i.got, i.updated_at) = (got, now_ms());
            i.speed = if running { m.speed as u64 } else { 0 };
        });
        if !running { return Some(End::Left); }
        self.say(None);
        if !self.choices.lock().unwrap().mobile && (*self.on_mobile.lock().unwrap())() { return Some(End::Held("mobile")); }
        if got.saturating_sub(m.room) >= LOOK_EVERY {
            m.room = got;
            if free_bytes(&m.root).is_some_and(|f| f < SPARE) { return Some(End::Held("full")); }
        }
        None
    }

    /// One request with every redirect resolved and checked against the same destination policy, one hop at a time.
    fn get_url(&self, url: &str, agent: Option<&str>, range: Option<&str>, gate: &Gate) -> Result<ureq::Response, ureq::Error> {
        let mut at = url.to_string();
        for hop in 0..8 {
            let builder = ureq::AgentBuilder::new().redirects(0)
                .timeout_connect(Duration::from_secs(15)).timeout_read(Duration::from_secs(120));
            let http = crate::api::addons::gated_with(builder, gate.allow.clone(), gate.through_core);
            let mut request = http.get(&at);
            if let Some(token) = self.own_token.lock().unwrap().as_ref().and_then(|t| t(&at)) {
                request = request.set("Authorization", &format!("Bearer {token}"));
            }
            if let Some(agent) = agent { request = request.set("User-Agent", agent); }
            if let Some(range) = range { request = request.set("Range", range); }
            let response = match request.call() {
                Ok(r) => r,
                Err(ureq::Error::Status(code, r)) if (300..400).contains(&code) => r,
                Err(e) => return Err(e),
            };
            if !(300..400).contains(&response.status()) {
                return Ok(response);
            }
            let Some(location) = response.header("Location").map(|l| l.trim().to_string()) else {
                return Err(ureq::Error::Status(502, response));
            };
            let current = match self.http.get(&at).request_url() { Ok(u) => u, Err(_) => return Err(ureq::Error::Status(502, response)) };
            let next = match current.as_url().join(&location) { Ok(u) => u, Err(_) => return Err(ureq::Error::Status(502, response)) };
            if !matches!(next.scheme(), "http" | "https") || next.host_str().is_none() || !next.username().is_empty() || next.password().is_some() {
                return Err(ureq::Error::Status(502, response));
            }
            if hop == 7 { return Err(ureq::Error::Status(502, response)); }
            at = next.as_str().to_string();
        }
        unreachable!("the eighth redirect returns")
    }

    fn fetch(&self, item: &mut Item, address: &str, agent: Option<&str>, permit: Option<&Permit>) -> Result<End, String> {
        let part = |i: &Item| filing::part_of(&self.place(i));
        // Of one that comes in pieces, what is whole is known by their number.
        let have = if item.file.is_empty() || item.pieces.is_some() { 0 } else { std::fs::metadata(part(item)).map(|m| m.len()).unwrap_or(0) };
        let gate = Gate::for_url(address);
        let range = (have > 0).then(|| format!("bytes={have}-"));
        let response = match self.get_url(address, agent, range.as_deref(), &gate) {
            Ok(r) => r,
            Err(ureq::Error::Status(416, _)) if have > 0 => {
                // Nothing after what is here: the file on the other side changed. From the start next time.
                let _ = std::fs::remove_file(part(item));
                return Ok(End::Refused("The source has a different file now.".into()));
            }
            Err(e) => return not_given(e, permit.is_some()),
        };
        let refused = |e: String| if permit.is_some() { Ok(End::Refused(e)) } else { Err(e) };
        // An error page sent as if it were the film.
        let kind = response.header("Content-Type").unwrap_or("").to_ascii_lowercase();
        if ["text/html", "application/json", "text/xml", "application/xml"].iter().any(|t| kind.starts_with(t)) {
            return refused("The source answered with a page, not the movie.".into());
        }
        let named = |url: &str, ext: &str| url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase().ends_with(ext);
        if kind.contains("dash+xml") || named(response.get_url(), ".mpd") { return Err("This kind of stream can’t be downloaded.".into()); }
        if kind.contains("mpegurl") || named(response.get_url(), ".m3u8") { return self.fetch_pieces(item, response, agent, &gate, permit); }
        let length: u64 = response.header("Content-Length").and_then(|l| l.parse().ok()).unwrap_or(0);
        // The rest has to be of the same file, from where this one ends.
        let resumed = have > 0 && response.status() == 206;
        if resumed && !continues(response.header("Content-Range"), have, item.size, length) {
            let _ = std::fs::remove_file(part(item));
            return Ok(End::Refused("The source has a different file now.".into()));
        }
        // The whole of it again, from a source that doesn't send parts: what is here already is read past, not thrown away.
        let mut skip = if have > 0 && !resumed && length > have && length == item.size { have } else { 0 };
        if have > 0 && !resumed && skip == 0 && length <= have && response.header("Content-Length").is_some() {
            return refused("The source didn't send the rest of the movie.".into());
        }
        if item.file.is_empty() {
            if let Err(end) = self.file_it(item, &extension(response.get_url(), response.header("Content-Type"))) { return Ok(end); }
        }
        let start = if resumed || skip > 0 { have } else { 0 };
        let total = if length > 0 && resumed { start + length } else { length };
        let root = self.root_of(item);
        if total > 0 && free_bytes(&root).is_some_and(|f| f < SPARE + (total - start)) {
            // With its size known it isn't asked for again before there's room.
            self.set(&item.id, |i| (i.size, i.got) = (total, start));
            return Ok(End::Held("full"));
        }
        let mut out = self.open_part(item, start)?;
        let mut reader = response.into_reader();
        let mut buf = vec![0u8; 256 << 10];
        let mut got = start;
        let mut meter = Meter::new(start, root);
        self.set(&item.id, |i| (i.size, i.got, i.speed, i.updated_at, i.pieces) = (total, got, 0, now_ms(), None));
        // Its name and size on the disk now: they are how a core that is stopped meanwhile goes on from here.
        self.save(&self.items.lock().unwrap());
        loop {
            let ended = if permit.is_some_and(|p| (p.stopped)()) { Some(End::Paused) } else { self.tick(&item.id, &mut meter, got) };
            if let Some(end) = ended {
                self.set(&item.id, |i| i.got = got);
                return Ok(end);
            }
            let n = match reader.read(&mut buf) {
                Ok(n) => n,
                Err(e) => {
                    self.set(&item.id, |i| i.got = got);
                    return Ok(broke(&e, permit.is_some()));
                }
            };
            if n == 0 {
                break;
            }
            let past = skip.min(n as u64) as usize;
            skip -= past as u64;
            if past == n {
                continue;
            }
            if let Err(e) = out.write_all(&buf[past..n]) { return self.not_written(item, got, &e); }
            got += (n - past) as u64;
        }
        // On the disk before it counts as saved.
        if let Err(e) = out.sync_all() { return self.not_written(item, got, &e); }
        drop(out);
        if got == 0 {
            let _ = std::fs::remove_file(part(item));
            return refused("The source sent an empty file.".into());
        }
        if total > 0 && got < total {
            let e = format!("The source stopped after {got} of {total} bytes.");
            self.set(&item.id, |i| i.got = got);
            return Ok(if permit.is_some() { End::Refused(e) } else { End::Unreached(e) });
        }
        // Cancelled while downloading (the loop only notices at a progress sample): don't keep its file.
        if !self.set(&item.id, |_| {}) { return Ok(End::Left); }
        self.finish(item, got)?;
        Ok(End::Done)
    }

    /// The disk said no. When it's full the rest waits for room.
    fn not_written(&self, item: &Item, got: u64, e: &std::io::Error) -> Result<End, String> {
        self.set(&item.id, |i| i.got = got);
        if free_bytes(&self.root_of(item)).is_some_and(|f| f < SPARE.max(16 << 20)) { return Ok(End::Held("full")); }
        if !self.root_of(item).is_dir() { return Ok(End::Held("folder")); }
        Err(format!("Couldn’t write the download: {}", said(e)))
    }

    /// One that comes in pieces (pieces.rs): one after the other into the part. It goes on after the last whole one.
    /// Every list and segment request goes through the same destination gate as the first request.
    fn fetch_pieces(&self, item: &mut Item, list: ureq::Response, agent: Option<&str>, gate: &Gate, permit: Option<&Permit>) -> Result<End, String> {
        let text = |r: ureq::Response| {
            let (at, mut text) = (r.get_url().to_string(), String::new());
            r.into_reader().take(8 << 20).read_to_string(&mut text).map_err(|e| broke(&e, permit.is_some()))?;
            Ok::<_, End>((at, text))
        };
        let (mut at, mut list) = match text(list) { Ok(l) => l, Err(end) => return Ok(end) };
        let mut deeper = 0;
        let (all, ext) = loop {
            match pieces::read(&list, &at)? {
                pieces::List::Pieces { all, ext } => break (all, ext),
                pieces::List::Best(to) if deeper < 3 => {
                    deeper += 1;
                    let r = match self.get_url(&to, agent, None, gate) { Ok(r) => r, Err(e) => return not_given(e, permit.is_some()) };
                    (at, list) = match text(r) { Ok(l) => l, Err(end) => return Ok(end) };
                }
                pieces::List::Best(_) => return Err("The source answered with something else than a stream.".into()),
            }
        };
        if item.file.is_empty() {
            if let Err(end) = self.file_it(item, ext) { return Ok(end); }
        }
        let of = all.len() as u32;
        // The same list, and as much of it here as there was: on from there. Otherwise from the start.
        let here = std::fs::metadata(filing::part_of(&self.place(item))).map(|m| m.len()).unwrap_or(0);
        let (mut done, mut got) = item.pieces.filter(|(_, n)| *n == of && item.got <= here).map_or((0, 0), |(d, _)| (d, item.got));
        let mut out = self.open_part(item, got)?;
        let mut meter = Meter::new(got, self.root_of(item));
        let mut buf = vec![0u8; 128 << 10];
        let mut kept = Instant::now();
        self.set(&item.id, |i| (i.pieces, i.got) = (Some((done, of)), got));
        self.save(&self.items.lock().unwrap());
        for url in &all[done as usize..] {
            let mut reader = match self.get_url(url, agent, None, gate) {
                Ok(r) => r.into_reader(),
                Err(e) => { self.set(&item.id, |i| i.got = got); return not_given(e, permit.is_some()); }
            };
            let mut now = got;
            loop {
                let ended = if permit.is_some_and(|p| (p.stopped)()) { Some(End::Paused) } else { self.tick(&item.id, &mut meter, now) };
                let n = match ended {
                    Some(end) => Err(end),
                    None => reader.read(&mut buf).map_err(|e| broke(&e, permit.is_some())),
                };
                match n {
                    Ok(0) => break,
                    Ok(n) => {
                        if let Err(e) = out.write_all(&buf[..n]) { return self.not_written(item, got, &e); }
                        now += n as u64;
                    }
                    // Only whole pieces count.
                    Err(end) => { self.set(&item.id, |i| i.got = got); return Ok(end); }
                }
            }
            (got, done) = (now, done + 1);
            // How large it will be, going by those that are here.
            self.set(&item.id, |i| (i.pieces, i.got, i.size) = (Some((done, of)), got, got / u64::from(done) * u64::from(of)));
            if kept.elapsed() > Duration::from_secs(10) {
                // What the list says is here has to be on the disk first.
                let _ = out.sync_data();
                self.save(&self.items.lock().unwrap());
                kept = Instant::now();
            }
        }
        if let Err(e) = out.sync_all() { return self.not_written(item, got, &e); }
        drop(out);
        if got == 0 { return Err("The source sent an empty file.".into()); }
        if !self.set(&item.id, |_| {}) { return Ok(End::Left); }
        self.finish(item, got)?;
        Ok(End::Done)
    }
}

/// How fast one goes.
struct Meter { shown: Instant, last: u64, speed: f64, room: u64, root: PathBuf }

impl Meter {
    fn new(got: u64, root: PathBuf) -> Meter { Meter { shown: Instant::now(), last: got, speed: 0.0, room: got, root } }
}

/// What went wrong on the disk, in words.
fn said(e: &std::io::Error) -> &'static str {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => "zedTV may not write in that folder.",
        std::io::ErrorKind::NotFound => "the folder isn’t there.",
        _ => "the disk refused it.",
    }
}

/// The source didn't give it. Never the address: it can hold a login, and this is shown and logged.
fn not_given(e: ureq::Error, playlists: bool) -> Result<End, String> {
    match e {
        ureq::Error::Status(code, _) => {
            let e = match code {
                404 | 410 => format!("The source doesn’t have it any more (HTTP {code})."),
                _ => format!("The source refused the download (HTTP {code})."),
            };
            if playlists && passing(code) { Ok(End::Refused(e)) } else { Err(e) }
        }
        // A provider that hangs up is a busy one, too: that is waited for as a refusal is.
        e => {
            let words = format!("Couldn't reach the source: {}", e.kind());
            let away = matches!(e.kind(), ureq::ErrorKind::Dns | ureq::ErrorKind::ConnectionFailed);
            Ok(if playlists && !away { End::Refused(words) } else { End::Unreached(words) })
        }
    }
}

/// The connection broke on the way.
fn broke(e: &std::io::Error, playlists: bool) -> End {
    let e = if e.kind() == std::io::ErrorKind::UnexpectedEof { "The source closed the connection before the download finished.".to_string() } else { format!("The download stopped: {}", e.kind()) };
    if playlists { End::Refused(e) } else { End::Unreached(e) }
}

/// Whether a part answered with `range` ("bytes 100-199/200") goes on from `have` in a file of `size` (0: not known).
/// `length`: how much is coming.
fn continues(range: Option<&str>, have: u64, size: u64, length: u64) -> bool {
    let Some(range) = range.and_then(|r| r.trim().strip_prefix("bytes")) else {
        return size == 0 || length == 0 || have + length == size;
    };
    let (part, total) = range.trim().split_once('/').unwrap_or((range.trim(), "*"));
    let from = part.split('-').next().and_then(|n| n.trim().parse::<u64>().ok());
    from == Some(have) && (size == 0 || total.trim().parse::<u64>().map_or(true, |t| t == size))
}

#[cfg(test)]
static FREE_READS: Mutex<Vec<(PathBuf, usize)>> = Mutex::new(Vec::new());

/// How many times the disk was asked for free space in `dir`, for tests counting probes.
#[cfg(test)]
pub(crate) fn free_reads(dir: &Path) -> usize {
    FREE_READS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(p, _)| p == dir).map_or(0, |(_, n)| *n)
}

/// Test answers for [free_bytes], so a test can change the free space or fail the read without changing the disk.
#[cfg(test)]
static FREE_FAKE: Mutex<Vec<(PathBuf, Option<u64>)>> = Mutex::new(Vec::new());

#[cfg(test)]
pub(crate) fn set_free_fake(dir: &Path, bytes: Option<u64>) {
    let mut all = FREE_FAKE.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|(p, _)| p != dir);
    all.push((dir.to_path_buf(), bytes));
}

#[cfg(test)]
pub(crate) fn clear_free_fake(dir: &Path) {
    FREE_FAKE.lock().unwrap_or_else(|e| e.into_inner()).retain(|(p, _)| p != dir);
}

/// Free space on the disk holding [dir]; None where it can't be read.
pub(crate) fn free_bytes(dir: &PathBuf) -> Option<u64> {
    #[cfg(test)]
    {
        let mut reads = FREE_READS.lock().unwrap_or_else(|e| e.into_inner());
        match reads.iter_mut().find(|(p, _)| p == dir) {
            Some((_, n)) => *n += 1,
            None => reads.push((dir.clone(), 1)),
        }
        let fake = FREE_FAKE.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(p, _)| p == dir).map(|(_, v)| *v);
        if let Some(bytes) = fake {
            return bytes;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetDiskFreeSpaceExW(
                dir: *const u16,
                free: *mut u64,
                total: *mut u64,
                total_free: *mut u64,
            ) -> i32;
        }
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut free = 0u64;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok != 0 {
            Some(free)
        } else {
            None
        }
    }
    #[cfg(not(windows))]
    {
        let out = std::process::Command::new("df")
            .arg("-Pk")
            .arg(dir)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        text.lines()
            .nth(1)?
            .split_whitespace()
            .nth(3)?
            .parse::<u64>()
            .ok()
            .map(|k| k.saturating_mul(1024))
    }
}

/// The free-space caches' clock. In tests a thread can move it forward without sleeping through a TTL.
#[cfg(not(test))]
fn free_now() -> Instant { Instant::now() }

#[cfg(test)]
fn free_now() -> Instant {
    let ahead = FREE_AHEAD.with(|c| c.get());
    Instant::now().checked_add(ahead).unwrap_or_else(Instant::now)
}

#[cfg(test)]
thread_local! {
    static FREE_AHEAD: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
}

/// Moves this test thread's free-space caches `by` forward for the next read.
#[cfg(test)]
pub(crate) fn set_free_ahead(by: Duration) { FREE_AHEAD.with(|c| c.set(by)); }

/// Free space where frequent wakes check it: read again only after [FREE_TTL], so a wake doesn't spawn `df`.
pub(crate) fn free_bytes_kept(dir: &PathBuf) -> Option<u64> {
    static LAST: std::sync::LazyLock<Mutex<HashMap<PathBuf, (Instant, Option<u64>)>>> =
        std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
    let now = free_now();
    let mut all = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, bytes)) = all.get(dir) {
        if now.saturating_duration_since(*at) < FREE_TTL { return *bytes; }
    }
    let bytes = free_bytes(dir);
    all.retain(|_, (at, _)| now.saturating_duration_since(*at) < FREE_TTL);
    all.insert(dir.clone(), (now, bytes));
    bytes
}

/// How long the free space in a device's presence is reused. Presence heartbeats arrive every few seconds; spawning
/// `df` for each one costs a process on a TV and tells nobody anything new.
const FREE_REPORT_TTL: Duration = Duration::from_secs(60);

/// Free space as recorder presence reports it, kept longer than [free_bytes_kept] so heartbeats and playback ticks
/// don't ask the disk every few seconds. Only a reading is kept this long; a failure falls back to [free_bytes_kept]'s
/// short hold so a folder that appears or comes back is tried again soon.
pub(crate) fn free_bytes_presence(dir: &PathBuf) -> Option<u64> {
    static LAST: std::sync::LazyLock<Mutex<HashMap<PathBuf, (Instant, u64)>>> =
        std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
    let now = free_now();
    let mut all = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, bytes)) = all.get(dir) {
        if now.saturating_duration_since(*at) < FREE_REPORT_TTL { return Some(*bytes); }
    }
    let bytes = free_bytes_kept(dir);
    all.retain(|_, (at, _)| now.saturating_duration_since(*at) < FREE_REPORT_TTL);
    match bytes {
        Some(b) => { all.insert(dir.clone(), (now, b)); }
        None => { all.remove(dir); }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rest_of_a_film_has_to_be_of_the_same_one() {
        for (range, size, length, want) in [
            (Some("bytes 100-199/200"), 200, 100, true),
            (Some("bytes 100-199/*"), 200, 100, true),
            (Some("bytes 100-199/200"), 0, 100, true),
            (Some("bytes 0-199/200"), 200, 200, false),
            (Some("bytes 100-299/300"), 200, 200, false),
            (None, 200, 100, true),
            (None, 200, 200, false),
            (None, 0, 200, true),
        ] {
            assert_eq!(continues(range, 100, size, length), want, "{range:?} {size} {length}");
        }
    }

    #[test]
    fn a_range_header_never_asks_for_more_than_there_is() {
        let bytes = |start, count| Part::Bytes { start, count };
        for (range, len, want) in [
            ("bytes=0-0", 1000, bytes(0, 1)),
            ("bytes=0-", 1000, bytes(0, 1000)),
            ("bytes=100-199", 1000, bytes(100, 100)),
            ("Bytes=100-199", 1000, bytes(100, 100)),
            ("bytes=999-", 1000, bytes(999, 1)),
            ("bytes=500-99999", 1000, bytes(500, 500)),
            ("bytes=0-18446744073709551615", 1000, bytes(0, 1000)),
            ("bytes=0-99999999999999999999999", 1000, bytes(0, 1000)),
            ("bytes=-100", 1000, bytes(900, 100)),
            ("bytes=-5000", 1000, bytes(0, 1000)),
            // Past the end, and the last no bytes: valid, and there is nothing to send.
            ("bytes=1000-", 1000, Part::Outside),
            ("bytes=99999999999999999999999-", 1000, Part::Outside),
            ("bytes=-0", 1000, Part::Outside),
            ("bytes=0-", 0, Part::Outside),
            ("bytes=0-0", 0, Part::Outside),
            ("bytes=-5", 0, Part::Outside),
            // Not a range (the end before the start included): the whole file.
            ("bytes=500-100", 1000, Part::Whole),
            ("bytes=5000-100", 1000, Part::Whole),
            ("bytes=0-1,5-9", 1000, Part::Whole),
            ("bytes=-", 1000, Part::Whole),
            ("bytes=", 1000, Part::Whole),
            ("bytes=+5-9", 1000, Part::Whole),
            ("bytes=a-b", 1000, Part::Whole),
            ("bytes=--5", 1000, Part::Whole),
            ("items=0-5", 1000, Part::Whole),
            ("", 1000, Part::Whole),
        ] {
            assert_eq!(part(range, len), want, "{range:?} of {len}");
        }
    }

    #[test]
    fn a_full_room_leaves_the_others_alone() {
        static ROOM: Room = Room::new(2);
        let held = (ROOM.enter().unwrap(), ROOM.enter().unwrap());
        assert!(ROOM.enter().is_none() && ROOM.enter().is_none(), "being refused takes no place");
        assert!(SENDING.enter().is_some());
        drop(held.0);
        assert!(ROOM.enter().is_some());
    }

    /// One request over a real connection: the head and the body.
    fn ask(port: u16, range: &str) -> (String, Vec<u8>) {
        let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let range = if range.is_empty() { String::new() } else { format!("Range: {range}\r\n") };
        write!(c, "GET / HTTP/1.1\r\nHost: x\r\n{range}Connection: close\r\n\r\n").unwrap();
        let mut all = Vec::new();
        c.read_to_end(&mut all).unwrap();
        let at = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (String::from_utf8(all[..at].to_vec()).unwrap(), all[at + 4..].to_vec())
    }

    #[test]
    fn a_player_that_stops_reading_doesnt_hold_the_worker() {
        let dir = temp_dir("serve");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("film.mkv");
        std::fs::write(&path, vec![7u8; 32 << 20]).unwrap();
        let empty = dir.join("empty.mkv");
        std::fs::write(&empty, b"").unwrap();
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        // One worker, as core's media workers do it.
        std::thread::spawn(move || {
            for request in server.incoming_requests() {
                let file = if request.url() == "/empty" { &empty } else { &path };
                serve(request, file);
            }
        });
        // Paused players: asked for the whole film, never read it.
        let paused: Vec<_> = (0..6)
            .map(|_| {
                let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                c.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
                c
            })
            .collect();
        let (head, body) = ask(port, "bytes=10-19");
        assert!(head.starts_with("HTTP/1.1 206") && body == [7u8; 10], "{head}");
        assert!(head.contains("Content-Range: bytes 10-19/33554432"), "{head}");
        let (head, body) = ask(port, "bytes=500-100");
        // At least: tiny_http sends a long answer in chunks, whose own framing is counted here.
        assert!(head.starts_with("HTTP/1.1 200") && body.len() >= 32 << 20, "{head}");
        let (head, _) = ask(port, "bytes=99999999-");
        assert!(head.starts_with("HTTP/1.1 416") && head.contains("bytes */33554432"), "{head}");
        drop(paused);
        let _ = std::fs::remove_dir_all(dir);
    }
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir(tag: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("jasktv-library-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// A source that sends slowly and keeps to ranges. `refuse`: how many requests it answers with 503 first. Returns its
    /// address and what was asked for.
    fn source(file: &'static [u8], refuse: usize) -> (String, std::sync::Arc<Mutex<Vec<String>>>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}/movie/me/pw/1.mkv", l.local_addr().unwrap());
        let asked = std::sync::Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        std::thread::spawn(move || {
            for (n, c) in l.incoming().enumerate() {
                let mut c = c.unwrap();
                let mut head = String::new();
                let mut r = std::io::BufReader::new(c.try_clone().unwrap());
                while !head.ends_with("\r\n\r\n") {
                    std::io::BufRead::read_line(&mut r, &mut head).unwrap();
                }
                let from = head.to_lowercase().lines().find_map(|l| Some(l.strip_prefix("range: bytes=")?.trim_end_matches('-').parse::<usize>().unwrap()));
                seen.lock().unwrap().push(from.map_or("all".to_string(), |f| f.to_string()));
                if n < refuse {
                    let _ = write!(c, "HTTP/1.1 503 Busy\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                let rest = &file[from.unwrap_or(0)..];
                let _ = write!(c, "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", if from.is_some() { "206 Part" } else { "200 OK" }, rest.len());
                for piece in rest.chunks(10_000) {
                    if c.write_all(piece).is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        });
        (at, asked)
    }

    fn film() -> &'static [u8] {
        (0..600_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect::<Vec<_>>().leak()
    }

    fn until(what: &str, f: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !f() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn running(may: impl Fn(&Item) -> May + Send + 'static) -> std::sync::Arc<Library> {
        let lib = std::sync::Arc::new(Library::new(temp_dir("may")));
        *lib.may.lock().unwrap() = Some(Box::new(may));
        let l = lib.clone();
        std::thread::spawn(move || l.run());
        lib
    }

    #[test]
    fn what_is_being_saved_is_told_in_words() {
        let item = |state: &str, got: u64, size: u64| Item { title: "A Show".into(), kind: "episode".into(), season: Some(1), episode: Some(2), state: state.into(), got, size, ..Default::default() };
        assert_eq!(saving(&[item("done", 9, 9), item("failed", 1, 9)]), Saving::Nothing);
        assert_eq!(saving(&[item("queued", 0, 0), item("running", 50, 200), item("queued", 0, 0)]), Saving::Running { title: "A Show S1 E2".into(), percent: Some(25), more: 2 });
        assert_eq!(saving(&[item("running", 50, 0)]), Saving::Running { title: "A Show S1 E2".into(), percent: None, more: 0 });
        assert_eq!(saving(&[item("queued", 0, 0)]), Saving::Waiting { title: "A Show S1 E2".into(), more: 0 });
    }

    #[test]
    fn a_save_pauses_for_a_player_and_goes_on_from_there() {
        use std::sync::{atomic::AtomicBool, Arc};
        let (plays, holds) = (Arc::new(AtomicBool::new(false)), Arc::new(()));
        let (p, h) = (plays.clone(), holds.clone());
        let lib = running(move |item| {
            if !item.source.contains("/movie/") {
                return May::Go(None);
            }
            if p.load(Ordering::SeqCst) {
                return May::Wait;
            }
            let p = p.clone();
            May::Go(Some(Permit { stopped: Box::new(move || p.load(Ordering::SeqCst)), held: Some(Box::new(h.clone())) }))
        });
        let (at, asked) = source(film(), 0);
        let id = lib.add(&body("Film", &at)).unwrap();
        let state = |id: &str| lib.items.lock().unwrap().iter().find(|i| i.id == id).cloned().unwrap();
        until("it begins", || state(&id).got > 0 || std::fs::metadata(lib.dir.join(format!("{}.part", state(&id).file))).is_ok_and(|m| m.len() > 50_000));
        plays.store(true, Ordering::SeqCst);
        until("it pauses", || state(&id).waiting.as_deref() == Some("playing"));
        assert_eq!((state(&id).state.as_str(), Arc::strong_count(&holds)), ("queued", 2), "the login is free");
        let got = state(&id).got;
        assert!(got > 0 && got < 600_000);
        // What needs no login doesn't wait behind it.
        let other = lib.add(&body("Own", &at.replace("/movie/", "/own/"))).unwrap();
        until("the other is saved", || state(&other).state == "done");
        assert_eq!(state(&id).state, "queued");
        plays.store(false, Ordering::SeqCst);
        until("it is saved", || state(&id).state == "done");
        assert_eq!(*asked.lock().unwrap(), ["all", "all", &got.to_string()], "it went on from where it was");
        assert!(std::fs::read(lib.dir.join(state(&id).file)).unwrap() == film());
        assert_eq!(state(&id).waiting, None);
        let _ = std::fs::remove_dir_all(&lib.dir);
    }

    #[test]
    fn a_refusal_is_tried_again_only_for_a_playlists_file() {
        let lib = running(|item| if item.title == "Film" { May::Go(Some(Permit { stopped: Box::new(|| false), held: None })) } else { May::Go(None) });
        let (at, asked) = source(film(), 2);
        let id = lib.add(&body("Film", &at)).unwrap();
        let state = |id: &str| lib.items.lock().unwrap().iter().find(|i| i.id == id).cloned().unwrap();
        until("it waits", || state(&id).waiting.as_deref() == Some("refused"));
        until("it is saved", || state(&id).state == "done");
        assert_eq!(asked.lock().unwrap().len(), 3);
        let (at, _) = source(film(), 1);
        let id = lib.add(&body("Other", &at)).unwrap();
        until("it fails", || state(&id).state == "failed");
        // One that hangs up every time: tried for a while, then it fails, and what is shown doesn't hold the address.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}/movie/me/secretpw/2.mkv", l.local_addr().unwrap());
        std::thread::spawn(move || l.incoming().for_each(drop));
        let id = lib.add(&body("Film", &at)).unwrap();
        until("it gives up", || state(&id).state == "failed");
        assert!(!state(&id).error.unwrap().contains("secretpw"));
        let _ = std::fs::remove_dir_all(&lib.dir);
    }

    fn body(title: &str, url: &str) -> Value {
        json!({ "title": title, "url": url, "kind": "movie" })
    }

    #[test]
    fn a_copy_remembers_whose_it_is_and_one_from_before_is_nobodys() {
        let dir = temp_dir("by");
        let lib = Library::new(dir.clone());
        lib.add(&json!({ "title": "Mine", "url": "https://example.test/mine", "kind": "movie", "by": "sam" })).unwrap();
        lib.add(&body("Older", "https://example.test/older")).unwrap();
        // As it is after a restart.
        let again = Library::new(dir.clone());
        let by = |t: &str| again.items.lock().unwrap().iter().find(|i| i.title == t).unwrap().by.clone();
        assert_eq!((by("Mine").as_str(), by("Older").as_str()), ("sam", ""));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn list_snapshots_newest_first_without_source_and_unlocks_items() {
        let dir = temp_dir("list");
        let lib = Library::new(dir.clone());
        lib.add(&body("Older", "https://example.test/older"))
            .unwrap();
        lib.add(&body("Newer", "https://example.test/newer"))
            .unwrap();
        // The free-space callback runs after snapshotting: the items lock must be free there.
        let v = lib.list_with_free(|| {
            assert!(
                lib.items.try_lock().is_ok(),
                "items lock held while computing free space"
            );
            123u64
        });
        assert_eq!(v["free"], 123);
        let items = v["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["title"], "Newer");
        assert_eq!(items[1]["title"], "Older");
        assert!(
            items[0].get("source").is_none(),
            "source must never be listed"
        );
        assert_eq!(items[0]["state"], "queued");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn free_cache_reuses_readings_for_the_ttl_and_invalidates() {
        let t0 = Instant::now();
        let ttl = Duration::from_secs(2);
        let mut cache = FreeCache::default();
        let mut probes = 0u32;
        assert_eq!(
            cache.get(t0, ttl, || {
                probes += 1;
                Some(u64::from(probes) * 100)
            }),
            Some(100)
        );
        assert_eq!(
            cache.get(t0 + Duration::from_millis(1999), ttl, || {
                probes += 1;
                Some(u64::from(probes) * 100)
            }),
            Some(100)
        );
        assert_eq!(probes, 1);
        assert_eq!(
            cache.get(t0 + ttl, ttl, || {
                probes += 1;
                Some(u64::from(probes) * 100)
            }),
            Some(200)
        );
        assert_eq!(probes, 2);
        cache.invalidate();
        assert_eq!(
            cache.get(t0 + Duration::from_millis(2100), ttl, || {
                probes += 1;
                Some(u64::from(probes) * 100)
            }),
            Some(300)
        );
        assert_eq!(probes, 3);
        // A failed probe is cached briefly too, so a missing `df` doesn't spawn every poll.
        let mut failed = FreeCache::default();
        let mut failed_probes = 0u32;
        assert_eq!(
            failed.get(t0, ttl, || {
                failed_probes += 1;
                None::<u64>
            }),
            None
        );
        assert_eq!(
            failed.get(t0 + Duration::from_millis(500), ttl, || {
                failed_probes += 1;
                None::<u64>
            }),
            None
        );
        assert_eq!(failed_probes, 1);
    }

    #[test]
    fn remove_invalidates_free_cache() {
        let dir = temp_dir("remove");
        let lib = Library::new(dir.clone());
        let id = lib.add(&body("Film", "https://example.test/film")).unwrap();
        lib.free.lock().unwrap().last = Some((Instant::now(), Some(42)));
        assert!(lib.remove(&id));
        assert!(lib.free.lock().unwrap().last.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn free_bytes_returns_none_for_missing_directory() {
        let dir = temp_dir("missing");
        assert_eq!(free_bytes(&dir), None);
    }

    #[test]
    fn an_addon_save_follows_no_redirect_to_core_and_no_local_playlist_segment() {
        use std::sync::{Arc, Mutex};
        let target = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let target_port = target.server_addr().to_ip().unwrap().port();
        let hits = Arc::new(Mutex::new(0usize));
        let seen = hits.clone();
        std::thread::spawn(move || {
            for r in target.incoming_requests() {
                *seen.lock().unwrap() += 1;
                let _ = r.respond(tiny_http::Response::from_string("film").with_header(
                    tiny_http::Header::from_bytes("Content-Type", "video/mp4").unwrap()));
            }
        });
        let red = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let red_base = format!("http://{}", red.server_addr());
        let to = format!("http://127.0.0.1:{target_port}/film.mkv");
        std::thread::spawn(move || {
            for r in red.incoming_requests() {
                let location = tiny_http::Header::from_bytes("Location", to.as_str()).unwrap();
                let _ = r.respond(tiny_http::Response::from_string("").with_status_code(302).with_header(location));
            }
        });
        let list = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let list_base = format!("http://{}", list.server_addr());
        let body_text = format!("#EXTM3U\n#EXTINF:4,\nhttp://localhost:{target_port}/seg.ts\n#EXT-X-ENDLIST\n");
        std::thread::spawn(move || {
            for r in list.incoming_requests() {
                let _ = r.respond(tiny_http::Response::from_string(body_text.clone()).with_header(
                    tiny_http::Header::from_bytes("Content-Type", "application/vnd.apple.mpegurl").unwrap()));
            }
        });
        let dir = temp_dir("addon-gate");
        let lib = Library::new(dir.clone());
        crate::api::addons::hold_core_port(target_port);
        let at = format!("{red_base}/film.mkv");
        let id = lib.add(&json!({ "title": "Film", "url": at.clone(), "key": "add|a|movie:1|4.g.f", "kind": "movie" })).unwrap();
        let mut item = lib.items.lock().unwrap().iter().find(|i| i.id == id).cloned().unwrap();
        let redirected = lib.fetch(&mut item, &at, None, None);
        let at = format!("{list_base}/list.m3u8");
        let id = lib.add(&json!({ "title": "Show", "url": at.clone(), "key": "add|a|show:1:1:1|4.g.f", "kind": "movie" })).unwrap();
        let mut item = lib.items.lock().unwrap().iter().find(|i| i.id == id).cloned().unwrap();
        let listed = lib.fetch(&mut item, &at, None, None);
        crate::api::addons::release_core_port(target_port);
        let hits = *hits.lock().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!matches!(redirected, Ok(End::Done)), "an add-on save followed a redirect to core");
        assert!(!matches!(listed, Ok(End::Done)), "an add-on playlist fetched a local segment");
        assert_eq!(hits, 0, "the local target was asked");
    }
}

/// Serves [path] with byte ranges (players seek by asking for a range).
pub fn serve(request: tiny_http::Request, path: &PathBuf) {
    let Ok(file) = std::fs::File::open(path) else {
        let _ =
            request.respond(tiny_http::Response::from_string("not found").with_status_code(404));
        return;
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    serve_from(request, path, len, |start| {
        let mut file = file;
        file.seek(SeekFrom::Start(start)).ok().map(|_| file)
    });
}

/// Serves what is `len` bytes long, from wherever `open` finds it: asked once, for where to start.
pub fn serve_from<R: Read + Send + 'static>(request: tiny_http::Request, path: &Path, len: u64, open: impl FnOnce(u64) -> Option<R>) {
    let header =
        |n: &str, v: &str| tiny_http::Header::from_bytes(n.as_bytes(), v.as_bytes()).unwrap();
    let kind = match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "mkv" => "video/x-matroska",
        "ts" => "video/mp2t",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        _ => "video/mp4",
    };
    let asked = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Range"))
        .map(|h| h.value.as_str());
    let (start, count, status) = match asked.map_or(Part::Whole, |r| part(r, len)) {
        Part::Whole => (0, len, 200),
        Part::Bytes { start, count } => (start, count, 206),
        Part::Outside => {
            let _ = request.respond(
                tiny_http::Response::empty(416)
                    .with_header(header("Content-Range", &format!("bytes */{len}"))),
            );
            return;
        }
    };
    let Some(file) = open(start) else {
        let _ = request.respond(tiny_http::Response::empty(500));
        return;
    };
    let mut headers = vec![
        header("Content-Type", kind),
        header("Accept-Ranges", "bytes"),
    ];
    if status == 206 {
        headers.push(header(
            "Content-Range",
            &format!("bytes {start}-{}/{len}", start + count - 1),
        ));
    }
    let response = tiny_http::Response::new(
        tiny_http::StatusCode(status),
        headers,
        file.take(count),
        // More than a 32-bit device can count goes without a length.
        usize::try_from(count).ok(),
        None,
    );
    on_its_own(request, move |request| {
        let _ = request.respond(response);
    });
}

/// What a Range header asks of a file of `len` bytes (RFC 9110, 14.1.2 and 14.2).
#[derive(Debug, PartialEq)]
enum Part {
    /// No range, or one that isn't valid or asks for several parts: the whole file.
    Whole,
    /// Never empty.
    Bytes { start: u64, count: u64 },
    /// Valid, but the file has no such bytes.
    Outside,
}

fn part(range: &str, len: u64) -> Part {
    let number = |s: &str| {
        // Digits only (`parse` takes a sign too); one too large for u64 is past any file's end.
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<u64>().unwrap_or(u64::MAX))
    };
    let Some((first, last)) = range
        .trim()
        .split_once('=')
        .filter(|(unit, _)| unit.eq_ignore_ascii_case("bytes"))
        .and_then(|(_, r)| r.trim().split_once('-'))
    else {
        return Part::Whole;
    };
    let (start, end) = match (first, number(first), last, number(last)) {
        (_, Some(a), "", _) => (a, u64::MAX),
        (_, Some(a), _, Some(b)) if b >= a => (a, b),
        ("", _, _, Some(0)) => return Part::Outside,
        ("", _, _, Some(n)) => (len.saturating_sub(n), u64::MAX),
        _ => return Part::Whole,
    };
    if start >= len {
        return Part::Outside;
    }
    Part::Bytes { start, count: end.min(len - 1) - start + 1 }
}

/// How many requests of one sort have a thread of their own.
pub(crate) struct Room {
    most: usize,
    taken: AtomicUsize,
}

impl Room {
    pub(crate) const fn new(most: usize) -> Room {
        Room { most, taken: AtomicUsize::new(0) }
    }

    fn enter(&'static self) -> Option<Place> {
        let place = Place(self);
        (self.taken.fetch_add(1, Ordering::SeqCst) < self.most).then_some(place)
    }
}

struct Place(&'static Room);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.taken.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Files and streams going out at once. A paused player keeps its own.
static SENDING: Room = Room::new(48);

/// Answers a request from a thread of its own: a film takes as long as it is watched, and core has only a few
/// workers. Too many already: 503.
pub(crate) fn on_its_own(request: tiny_http::Request, answer: impl FnOnce(tiny_http::Request) + Send + 'static) {
    in_room(&SENDING, request, answer);
}

/// [`on_its_own`] for requests that mustn't take a player's place.
pub(crate) fn in_room(room: &'static Room, request: tiny_http::Request, answer: impl FnOnce(tiny_http::Request) + Send + 'static) {
    let Some(place) = room.enter() else {
        let _ = request.respond(tiny_http::Response::empty(503));
        return;
    };
    // No thread to be had: the closure is dropped, and tiny_http answers 500 for the request inside it.
    let _ = std::thread::Builder::new().name("core-send".into()).spawn(move || {
        let _place = place;
        answer(request);
    });
}
