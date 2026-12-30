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

/// How often waiting copies are looked at again.
const LOOK: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 5_000 });
/// How long a playlist's copy waits after its provider refused it or cut it off, and how often that may happen in a row.
const REFUSED: Duration = Duration::from_millis(if cfg!(test) { 60 } else { 120_000 });
const REFUSALS: u32 = 15;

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
}

/// What a provider answers when its account is in use elsewhere, or it is out of order for a while.
fn passing(status: u16) -> bool {
    matches!(status, 401 | 403 | 406 | 408 | 409 | 423 | 429 | 456 | 458 | 500..=599)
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
    /// "queued", "running", "done", "failed".
    pub state: String,
    /// Why a queued copy isn't fetched yet: "playing" (its playlist's stream is in use) or "refused" (the provider said
    /// no; it is tried again). Null: it is only waiting for its turn.
    pub waiting: Option<String>,
    pub error: Option<String>,
    pub size: u64,
    pub got: u64,
    pub added: i64,
    /// The file name in the storage folder.
    pub file: String,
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
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// A file name that is safe on Windows and Linux: "Show S01E02 [id].mkv".
fn file_name(item: &Item, ext: &str) -> String {
    let mut base = match (item.season, item.episode) {
        (Some(s), Some(e)) => format!("{} S{s:02}E{e:02}", item.title),
        _ => match item.year {
            Some(y) => format!("{} ({y})", item.title),
            None => item.title.clone(),
        },
    };
    base.retain(|c| !"<>:\"/\\|?*".contains(c) && !c.is_control());
    let base: String = base.trim().chars().take(100).collect();
    format!("{base} [{}].{ext}", item.id)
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
    queued.first().map_or(Saving::Nothing, |i| Saving::Waiting { title: called(i), more: queued.len() - 1 })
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
        }
    }

    pub fn dir(&self) -> &PathBuf {
        &self.dir
    }

    fn save(&self, items: &[Item]) {
        if let Ok(text) = serde_json::to_string_pretty(items) {
            if let Err(e) = crate::link::write_kept(&self.dir.join("library.json"), &text) {
                eprintln!("library: can't write its list: {e}");
            }
        }
    }

    fn free_bytes_cached(&self) -> Option<u64> {
        let dir = &self.dir;
        self.free
            .lock()
            .unwrap()
            .get(Instant::now(), FREE_TTL, || free_bytes(dir))
    }

    fn invalidate_free(&self) {
        self.free.lock().unwrap().invalidate();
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
        // The same copy again: the existing entry, retried if it had failed.
        if let Some(i) = items.iter_mut().find(|i| i.source == url) {
            // Only a requeued failure changes state (as in retry); a running copy keeps its live speed sample.
            if i.state == "failed" {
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

    /// Stops and deletes a copy (its file and its entry).
    pub fn remove(&self, id: &str) -> bool {
        let mut items = self.items.lock().unwrap();
        let Some(pos) = items.iter().position(|i| i.id == id) else {
            return false;
        };
        let item = items.remove(pos);
        if !item.file.is_empty() {
            let _ = std::fs::remove_file(self.dir.join(&item.file));
            let _ = std::fs::remove_file(self.dir.join(format!("{}.part", item.file)));
        }
        self.save(&items);
        drop(items);
        self.invalidate_free();
        self.say(None);
        true
    }

    /// Requeues a failed download (only a failed one, so a queued or running copy isn't started twice).
    pub fn retry(&self, id: &str) -> bool {
        let mut items = self.items.lock().unwrap();
        let Some(i) = items.iter_mut().find(|i| i.id == id && i.state == "failed") else {
            return false;
        };
        i.state = "queued".into();
        i.error = None;
        i.speed = 0;
        i.updated_at = now_ms();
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
            .map(|i| (self.dir.join(&i.file), i.file.clone()))
    }

    /// The next copy that may be fetched. Waits for one.
    fn next(&self, refused: &HashMap<String, (u32, Instant)>) -> (Item, Option<Permit>) {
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
                let later = refused.get(&item.id).is_some_and(|(_, until)| Instant::now() < *until);
                let may = if later { May::Wait } else { self.may.lock().unwrap().as_ref().map_or(May::Go(None), |may| may(&item)) };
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
                    May::Wait => i.waiting = Some(if later { "refused" } else { "playing" }.into()),
                }
            }
            let items = self.items.lock().unwrap();
            drop(self.wake.wait_timeout(items, LOOK).unwrap());
        }
    }

    /// Fetches queued copies, one at a time, for as long as core runs.
    pub fn run(&self) {
        let mut refused: HashMap<String, (u32, Instant)> = HashMap::new();
        loop {
            let (next, permit) = self.next(&refused);
            self.say(None);
            let result = self.fetch(&next, permit.as_ref());
            // The connection is closed by now: whoever waits for the login may have it.
            drop(permit);
            let mut items = self.items.lock().unwrap();
            refused.retain(|id, _| items.iter().any(|i| i.id == *id));
            if let Some(i) = items.iter_mut().find(|i| i.id == next.id) {
                i.speed = 0;
                i.updated_at = now_ms();
                // Some of it came: it isn't refused for good.
                if i.got > next.got {
                    refused.remove(&next.id);
                }
                let times = refused.get(&next.id).map_or(0, |(n, _)| *n) + 1;
                match result {
                    Ok(End::Done) => {
                        i.state = "done".into();
                        i.error = None;
                        eprintln!("library: saved {}", i.file);
                        if let Some(f) = self.on_done.lock().unwrap().as_ref() {
                            f();
                        }
                    }
                    Ok(End::Paused) => {
                        i.state = "queued".into();
                        i.waiting = Some("playing".into());
                    }
                    Ok(End::Refused(e)) if times < REFUSALS => {
                        eprintln!("library: {} waits: {e}", i.title);
                        i.state = "queued".into();
                        i.waiting = Some("refused".into());
                        refused.insert(next.id.clone(), (times, Instant::now() + REFUSED));
                    }
                    Err(e) | Ok(End::Refused(e)) => {
                        i.state = "failed".into();
                        eprintln!("library: {} failed: {e}", i.title);
                        i.error = Some(e);
                        refused.remove(&next.id);
                    }
                }
            }
            let ended = items.iter().find(|i| i.id == next.id && matches!(i.state.as_str(), "done" | "failed"))
                .map(|i| Saved { id: i.id.clone(), title: called(i), done: i.state == "done", tmdb: i.tmdb, show: i.kind == "episode", name: i.title.clone(), by: i.by.clone() });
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

    fn fetch(&self, item: &Item, permit: Option<&Permit>) -> Result<End, String> {
        let mut name = item.file.clone();
        let part = |n: &str| self.dir.join(format!("{n}.part"));
        let have = if name.is_empty() {
            0
        } else {
            std::fs::metadata(part(&name)).map(|m| m.len()).unwrap_or(0)
        };
        let mut request = self.http.get(&item.source);
        let token = self.own_token.lock().unwrap().as_ref().and_then(|t| t(&item.source));
        if let Some(token) = token {
            request = request.set("Authorization", &format!("Bearer {token}"));
        }
        if have > 0 {
            request = request.set("Range", &format!("bytes={have}-"));
        }
        let response = match request.call() {
            Ok(r) => r,
            Err(ureq::Error::Status(416, _)) if have > 0 => {
                // Nothing after what is here: the file on the other side changed. From the start next time.
                let _ = std::fs::remove_file(part(&name));
                return Ok(End::Refused("The source has a different file now.".into()));
            }
            Err(ureq::Error::Status(code, _)) => {
                let e = format!("The source refused the download (HTTP {code}).");
                return if permit.is_some() && passing(code) { Ok(End::Refused(e)) } else { Err(e) };
            }
            Err(e) => {
                // Never the address: it can hold a login, and this is shown and logged.
                let e = format!("Couldn't reach the source: {}", e.kind());
                return if permit.is_some() { Ok(End::Refused(e)) } else { Err(e) };
            }
        };
        let refused = |e: String| if permit.is_some() { Ok(End::Refused(e)) } else { Err(e) };
        // An error page sent as if it were the film.
        let kind = response.header("Content-Type").unwrap_or("").to_ascii_lowercase();
        if ["text/html", "application/json", "text/xml", "application/xml"].iter().any(|t| kind.starts_with(t)) {
            return refused("The source answered with a page, not the movie.".into());
        }
        let length: u64 = response.header("Content-Length").and_then(|l| l.parse().ok()).unwrap_or(0);
        // The rest has to be of the same file, from where this one ends.
        let resumed = have > 0 && response.status() == 206;
        if resumed && !continues(response.header("Content-Range"), have, item.size, length) {
            let _ = std::fs::remove_file(part(&name));
            return Ok(End::Refused("The source has a different file now.".into()));
        }
        // The whole of it again, from a source that doesn't send parts: what is here already is read past, not thrown away.
        let mut skip = if have > 0 && !resumed && length > have && length == item.size { have } else { 0 };
        if have > 0 && !resumed && skip == 0 && length <= have && response.header("Content-Length").is_some() {
            return refused("The source didn't send the rest of the movie.".into());
        }
        if name.is_empty() {
            name = file_name(
                item,
                &extension(response.get_url(), response.header("Content-Type")),
            );
            let n = name.clone();
            self.set(&item.id, |i| i.file = n);
        }
        let append = resumed || skip > 0;
        let start = if append { have } else { 0 };
        let total = if length > 0 && resumed { start + length } else { length };
        if total > 0 && free_bytes(&self.dir).is_some_and(|f| f + start < total) {
            return Err("Not enough free space in the server's storage for this download.".into());
        }
        let mut out = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(append)
            .truncate(!append)
            .open(part(&name))
            .map_err(|e| format!("Couldn't write the download to the server's storage: {e}"))?;
        let mut reader = response.into_reader();
        let mut buf = vec![0u8; 1 << 20];
        let (mut got, mut shown, mut last_got) = (start, std::time::Instant::now(), start);
        self.set(&item.id, |i| {
            i.size = total;
            i.got = got;
            i.speed = 0;
            i.updated_at = now_ms();
        });
        // Its name and size on the disk now: they are how a core that is stopped meanwhile goes on from here.
        self.save(&self.items.lock().unwrap());
        loop {
            if permit.is_some_and(|p| (p.stopped)()) {
                self.set(&item.id, |i| i.got = got);
                return Ok(End::Paused);
            }
            let n = match reader.read(&mut buf) {
                Ok(n) => n,
                Err(e) => {
                    let e = if e.kind() == std::io::ErrorKind::UnexpectedEof {
                        "The source closed the connection before the download finished.".to_string()
                    } else {
                        format!("The download stopped: {e}")
                    };
                    self.set(&item.id, |i| i.got = got);
                    return if permit.is_some() { Ok(End::Refused(e)) } else { Err(e) };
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
            let (buf, n) = (&buf[past..n], n - past);
            out.write_all(buf)
                .map_err(|e| format!("Couldn't write the download to the server's storage: {e}"))?;
            got += n as u64;
            if shown.elapsed() > Duration::from_millis(500) {
                let elapsed = shown.elapsed();
                shown = std::time::Instant::now();
                let speed = if elapsed.as_secs_f64() > 0.0 {
                    ((got.saturating_sub(last_got)) as f64 / elapsed.as_secs_f64()).max(0.0) as u64
                } else {
                    0
                };
                last_got = got;
                let updated = now_ms();
                // Removed while downloading: stop and drop the partial file.
                if !self.set(&item.id, |i| {
                    i.got = got;
                    i.speed = speed;
                    i.updated_at = updated;
                }) {
                    drop(out);
                    let _ = std::fs::remove_file(part(&name));
                    return Err("removed".into());
                }
                self.say(None);
            }
        }
        // On the disk before it counts as saved.
        let _ = out.sync_all();
        drop(out);
        if got == 0 {
            let _ = std::fs::remove_file(part(&name));
            return refused("The source sent an empty file.".into());
        }
        if total > 0 && got < total {
            let e = format!("The source stopped after {got} of {total} bytes.");
            self.set(&item.id, |i| i.got = got);
            return if permit.is_some() { Ok(End::Refused(e)) } else { Err(e) };
        }
        // Cancelled while downloading (the loop only notices at a progress sample): don't keep its file.
        if !self.set(&item.id, |_| {}) {
            let _ = std::fs::remove_file(part(&name));
            return Err("removed".into());
        }
        std::fs::rename(part(&name), self.dir.join(&name)).map_err(|e| {
            format!("Couldn't finish saving the download to the server's storage: {e}")
        })?;
        self.set(&item.id, |i| {
            i.got = got;
            i.size = got;
            i.speed = 0;
            i.updated_at = now_ms();
        });
        Ok(End::Done)
    }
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

/// Free space on the disk holding [dir]; None where it can't be read.
pub(crate) fn free_bytes(dir: &PathBuf) -> Option<u64> {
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
