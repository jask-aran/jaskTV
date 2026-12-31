//! Recording a live channel to the disk: a raw MPEG-TS response, or an HLS playlist of TS or fMP4 parts. One thread
//! records and a small one keeps the disk synced; a lost connection is tried again with the same file and only whole
//! packets or parts are ever kept. Nothing here logs an address, a header or a login: messages name only what happened.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How often what was written is flushed to the disk, on a clock of its own.
const SYNC_EVERY: Duration = Duration::from_secs(5);
/// How often a rest looks at `until` again: it has no wake path of its own.
const REST_STEP: Duration = Duration::from_millis(50);
/// Longest playlist taken as a playlist.
const PLAYLIST_MOST: usize = 4 << 20;
/// Longest part, and longest init, taken before the answer is called wrong.
const PART_MOST: u64 = 512 << 20;
const INIT_MOST: usize = 4 << 20;

/// How a recording ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// Someone asked it to stop.
    Asked,
    /// The playlist ended and every part was written.
    Done,
    /// The playlist ended but this many parts could not be had (they left the window, or were missed): a gap each.
    Incomplete(u64),
    /// The source or the disk failed in a way retrying won't mend.
    Lost(String),
    /// The disk filled up; what was written before is kept whole.
    Full,
    /// The provider said its account was busy before anything was recorded.
    Refused(u16),
}

/// What the recorder is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Going,
    /// Waiting to try again; the number is how many tries have failed in a row.
    Again(u32),
}

/// A progress report from the recording thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub bytes: u64,
    pub at: Instant,
    pub state: State,
}

/// A writer the recorder can put whole chunks into and pull back to a mark. A file on the disk, or a small one
/// in a test that fills up.
trait Store: Write + Send {
    fn sync(&mut self) -> io::Result<()>;
    fn cut(&mut self, len: u64) -> io::Result<()>;
}

impl Store for File {
    fn sync(&mut self) -> io::Result<()> { self.sync_all() }

    fn cut(&mut self, len: u64) -> io::Result<()> {
        self.set_len(len)?;
        self.seek(SeekFrom::Start(len))?;
        Ok(())
    }
}

/// What the recording thread, the sync thread and wait() share, all under one lock so that a file is never written
/// after wait() has taken its snapshot.
struct View {
    paths: Vec<PathBuf>,
    bytes: u64,
    store: Option<Box<dyn Store>>,
    /// Written since the last sync, and when that was.
    dirty: bool,
    synced: Instant,
    /// Nothing may be written any more.
    closed: bool,
    /// While a part is on its way to the disk: the file length and total that are whole without it.
    safe: Option<(u64, u64)>,
    /// Duration of committed HLS parts, absent for a raw stream.
    duration_ms: Option<i64>,
}

impl View {
    /// Close the file for writing, with an unfinished part cut off.
    fn seal(&mut self) {
        if let Some((len, total)) = self.safe.take() {
            if let Some(store) = self.store.as_mut() {
                let _ = store.cut(len);
            }
            self.bytes = total;
        }
        self.closed = true;
    }
}

struct Shared {
    stop: AtomicBool,
    wait: Mutex<()>,
    wake: Condvar,
    state: Mutex<View>,
    /// Wakes keep_synced when a write made it dirty, its deadline came or the file is closed.
    sync_cv: Condvar,
    done: Mutex<Option<(End, Vec<PathBuf>, u64)>>,
    done_cv: Condvar,
    #[cfg(test)]
    sync_wakes: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    wait_wakes: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    rest_checks: std::sync::atomic::AtomicUsize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Stops the recorder under the wait lock, so a recorder between its check and its wait cannot sleep through the stop.
fn stop_wait(shared: &Shared) {
    let _wait = lock(&shared.wait);
    shared.stop.store(true, Ordering::SeqCst);
    shared.wake.notify_all();
}

impl Shared {
    fn new(path: PathBuf) -> Arc<Self> {
        Arc::new(Shared {
            stop: AtomicBool::new(false),
            wait: Mutex::new(()),
            wake: Condvar::new(),
            state: Mutex::new(View { paths: vec![path], bytes: 0, store: None, dirty: false, synced: Instant::now(), closed: false, safe: None, duration_ms: None }),
            sync_cv: Condvar::new(),
            done: Mutex::new(None),
            done_cv: Condvar::new(),
            #[cfg(test)]
            sync_wakes: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            wait_wakes: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            rest_checks: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// Say how it ended, once: the first to say it wins.
    fn publish(&self, end: End) {
        let (paths, bytes) = {
            let view = lock(&self.state);
            (view.paths.clone(), view.bytes)
        };
        let mut done = lock(&self.done);
        if done.is_none() {
            *done = Some((end, paths, bytes));
        }
        drop(done);
        self.done_cv.notify_all();
    }
}

/// A recording in progress.
#[derive(Clone)]
pub struct Capture {
    shared: Arc<Shared>,
}

impl Capture {
    /// Ask the recording to stop, and wake it if it is between tries.
    pub fn stop(&self) {
        stop_wait(&self.shared);
        self.shared.done_cv.notify_all();
    }

    /// Read after wait: a sealed file cannot acquire another part.
    pub(super) fn duration_ms(&self) -> Option<i64> {
        lock(&self.shared.state).duration_ms
    }

    /// Wait for the recording: how it ended, every file it made and how many whole bytes they hold. After stop() it
    /// gives up waiting on a thread that is only sitting in a read: under the same lock the writes use, an unfinished
    /// part is cut off, the file is synced and closed for writing, so nobody writes to it after this returns.
    pub fn wait(self) -> (End, Vec<PathBuf>, u64) {
        let shared = self.shared;
        let mut stopped: Option<Instant> = None;
        let mut done = lock(&shared.done);
        loop {
            #[cfg(test)]
            shared.wait_wakes.fetch_add(1, Ordering::Relaxed);
            if let Some(result) = done.take() {
                return result;
            }
            let wait = if let Some(at) = stopped {
                let left = Duration::from_millis(250).saturating_sub(at.elapsed());
                if left.is_zero() {
                    break;
                }
                left
            } else if shared.stop.load(Ordering::Acquire) {
                stopped = Some(Instant::now());
                Duration::from_millis(250)
            } else {
                done = shared.done_cv.wait(done).unwrap_or_else(|e| e.into_inner());
                continue;
            };
            done = shared.done_cv.wait_timeout(done, wait).unwrap_or_else(|e| e.into_inner()).0;
        }
        drop(done);
        let mut view = lock(&shared.state);
        if let Some(result) = lock(&shared.done).take() {
            return result;
        }
        view.seal();
        shared.sync_cv.notify_all();
        let mut end = End::Asked;
        if let Some(store) = view.store.as_mut() {
            if let Err(e) = store.sync() {
                end = end_of(&e);
            }
        }
        (end, view.paths.clone(), view.bytes)
    }
}

enum WriteFail {
    Full,
    Lost,
    Asked,
}

fn fail_of(e: &io::Error) -> WriteFail {
    if e.kind() == io::ErrorKind::StorageFull { WriteFail::Full } else { WriteFail::Lost }
}

fn end_of(e: &io::Error) -> End {
    if e.kind() == io::ErrorKind::StorageFull { End::Full } else { End::Lost("The recording couldn't be written.".into()) }
}

/// Syncs what was written every few seconds although nothing arrives, and ends the recording if the disk says no.
/// Sleeps until a write needs syncing, its deadline or the end, rather than looking every fifth of a second.
fn keep_synced(shared: Arc<Shared>) {
    let mut view = lock(&shared.state);
    loop {
        #[cfg(test)]
        shared.sync_wakes.fetch_add(1, Ordering::Relaxed);
        if view.closed {
            return;
        }
        if !view.dirty {
            view = shared.sync_cv.wait(view).unwrap_or_else(|e| e.into_inner());
            continue;
        }
        let left = SYNC_EVERY.saturating_sub(view.synced.elapsed());
        if !left.is_zero() {
            view = shared.sync_cv.wait_timeout(view, left).unwrap_or_else(|e| e.into_inner()).0;
            continue;
        }
        let result = match view.store.as_mut() {
            Some(store) => store.sync(),
            None => Ok(()),
        };
        match result {
            Ok(()) => {
                view.dirty = false;
                view.synced = Instant::now();
            }
            Err(e) => {
                view.seal();
                drop(view);
                shared.publish(end_of(&e));
                return;
            }
        }
    }
}

type Make = Box<dyn FnMut(&Path) -> io::Result<Box<dyn Store>> + Send>;

/// The files of one recording: made with a name nobody has, written in whole units, cut back to a mark when a part fails.
struct Out {
    make: Make,
    on_file: Box<dyn FnMut(&Path) + Send>,
    shared: Arc<Shared>,
    dir: PathBuf,
    name: String,
    /// Which " (n)" of the name was free for the first file; later files keep it.
    k: u32,
    index: u32,
    file_bytes: u64,
    bytes: u64,
    /// Media written, not counting inits: what "something was recorded" means.
    media: u64,
    mark_media: u64,
}

impl Out {
    fn new(dir: &Path, name: &str, make: Make, on_file: Box<dyn FnMut(&Path) + Send>, shared: Arc<Shared>) -> Out {
        Out { make, on_file, shared, dir: dir.to_path_buf(), name: name.to_string(), k: 0, index: 0, file_bytes: 0, bytes: 0, media: 0, mark_media: 0 }
    }

    /// A new file that did not exist: "name.ext", else "name (2).ext" and so on; later files "name.2.ext".
    fn create(&mut self, index: u32, ext: &str) -> io::Result<(PathBuf, Box<dyn Store>)> {
        for k in self.k..self.k.saturating_add(1000) {
            let stem = if k == 0 { self.name.clone() } else { format!("{} ({})", self.name, k + 1) };
            let file = if index <= 1 { format!("{stem}.{ext}") } else { format!("{stem}.{index}.{ext}") };
            let path = self.dir.join(file);
            match (self.make)(&path) {
                Ok(store) => {
                    (self.on_file)(&path);
                    self.k = k;
                    return Ok((path, store));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(io::ErrorKind::AlreadyExists, "every name is taken"))
    }

    fn open(&mut self, ext: &str) -> Result<(), WriteFail> {
        let shared = self.shared.clone();
        let mut view = lock(&shared.state);
        if view.closed || shared.stop.load(Ordering::Acquire) {
            return Err(WriteFail::Asked);
        }
        if view.store.is_some() {
            return Ok(());
        }
        let (path, store) = self.create(1, ext).map_err(|e| fail_of(&e))?;
        self.index = 1;
        self.file_bytes = 0;
        view.paths = vec![path];
        view.store = Some(store);
        view.dirty = false;
        view.synced = Instant::now();
        Ok(())
    }

    /// Finish this file (its sync must work) and begin the next, for a break the player can't cross.
    fn rotate(&mut self, ext: &str) -> Result<(), WriteFail> {
        let shared = self.shared.clone();
        let mut view = lock(&shared.state);
        if view.closed || shared.stop.load(Ordering::Acquire) {
            return Err(WriteFail::Asked);
        }
        if let Some(store) = view.store.as_mut() {
            store.sync().map_err(|e| fail_of(&e))?;
        }
        view.store = None;
        let index = self.index.max(1) + 1;
        let (path, store) = self.create(index, ext).map_err(|e| fail_of(&e))?;
        self.index = index;
        self.file_bytes = 0;
        view.paths.push(path);
        view.store = Some(store);
        view.dirty = false;
        view.synced = Instant::now();
        Ok(())
    }

    /// A part starts: what is whole now is where it is cut back to.
    fn begin(&mut self) {
        let mut view = lock(&self.shared.state);
        view.safe = Some((self.file_bytes, self.bytes));
        self.mark_media = self.media;
    }

    fn commit(&mut self, duration_ms: i64) {
        let mut view = lock(&self.shared.state);
        // A stop may already have cut this part off the file.
        if view.safe.take().is_some() {
            view.duration_ms = Some(view.duration_ms.unwrap_or(0).saturating_add(duration_ms));
        }
    }

    /// A part failed: cut the file back to where it was whole.
    fn rollback(&mut self) -> Result<(), WriteFail> {
        let shared = self.shared.clone();
        let mut view = lock(&shared.state);
        let Some((len, total)) = view.safe.take() else {
            return Ok(());
        };
        if let Some(store) = view.store.as_mut() {
            store.cut(len).map_err(|e| fail_of(&e))?;
        }
        self.file_bytes = len;
        self.bytes = total;
        self.media = self.mark_media;
        view.bytes = total;
        Ok(())
    }

    /// Write `data` whole, or as many whole `unit`s of it as the disk takes, the rest cut off.
    fn write_units(&mut self, data: &[u8], unit: usize, media: bool) -> Result<(), WriteFail> {
        let shared = self.shared.clone();
        let mut view = lock(&shared.state);
        if view.closed || shared.stop.load(Ordering::Acquire) {
            return Err(WriteFail::Asked);
        }
        let v = &mut *view;
        let Some(store) = v.store.as_mut() else {
            return Err(WriteFail::Lost);
        };
        let mut done = 0usize;
        let mut failed = None;
        while done < data.len() {
            match store.write(&data[done..]) {
                Ok(0) => {
                    failed = Some(WriteFail::Lost);
                    break;
                }
                Ok(n) => done += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    failed = Some(fail_of(&e));
                    break;
                }
            }
        }
        let kept = if failed.is_none() { data.len() } else if unit > 0 { done / unit * unit } else { 0 };
        if failed.is_some() {
            let _ = store.cut(self.file_bytes + kept as u64);
        }
        self.file_bytes += kept as u64;
        self.bytes += kept as u64;
        if media {
            self.media += kept as u64;
        }
        let was_clean = !v.dirty;
        v.bytes = self.bytes;
        v.dirty = true;
        if was_clean {
            shared.sync_cv.notify_all();
        }
        match failed {
            Some(fail) => Err(fail),
            None => Ok(()),
        }
    }

    /// The last way out: sync (its failure counts), close, and drop a rotated file that got nothing.
    fn finish(&mut self, end: End) -> End {
        let shared = self.shared.clone();
        let mut view = lock(&shared.state);
        if view.closed {
            return end;
        }
        view.seal();
        shared.sync_cv.notify_all();
        let mut end = end;
        if let Some(store) = view.store.as_mut() {
            if let Err(e) = store.sync() {
                if matches!(end, End::Asked | End::Done | End::Incomplete(_)) {
                    end = end_of(&e);
                }
            }
        }
        view.store = None;
        if self.index > 1 && self.file_bytes == 0 {
            if let Some(path) = view.paths.pop() {
                let _ = std::fs::remove_file(path);
            }
        }
        end
    }
}

/// A busy provider answers with one of these, whether or not its account is really in use.
fn busy(status: u16) -> bool {
    matches!(status, 401 | 403 | 429 | 458 | 460 | 509)
}

fn retry_secs(try_no: u32) -> u64 {
    match try_no {
        1 => 1,
        2 => 2,
        3 => 4,
        4 => 8,
        _ => 10,
    }
}

#[derive(Debug)]
enum Fail {
    Status(u16),
    Transport,
}

#[derive(Debug)]
enum Gather {
    Lost,
    Big,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Auto,
    Ts,
    Hls,
}

/// What became of a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Written,
    Skipped,
}

/// A resource, or a byte range of it: (first byte, length).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Ref {
    uri: String,
    range: Option<(u64, u64)>,
}

/// Where the recording is in an HLS playlist: what was done with each part, so that duplicates, restarts, skips and
/// "finished whole" all come from one place.
#[derive(Default)]
struct Playlist {
    /// The media playlist address now (after any master list and redirects); the first address is the way back.
    url: String,
    /// The next sequence number to take, for lists that have a media sequence.
    next_seq: Option<u64>,
    /// For lists that have none: the parts dealt with, written or skipped, newest last.
    seen: VecDeque<String>,
    /// The last EXT-X-MAP seen, and the one the current file begins with.
    map: Option<Ref>,
    init: Option<Ref>,
    init_bytes: Option<(Ref, Vec<u8>)>,
    written: u64,
    skipped: u64,
    /// Parts that left the window before they were seen.
    missed: u64,
    /// Failures of the part in hand, and the part that answered "gone" once.
    fails: u32,
    pending: Option<String>,
    /// A skipped part carried a discontinuity: the next one begins a new file.
    carry_cut: bool,
}

impl Playlist {
    fn gaps(&self) -> u64 {
        self.skipped + self.missed
    }

    /// The server began its numbers again: take them as new.
    fn restart(&mut self, ms: u64) {
        self.next_seq = Some(ms);
        self.pending = None;
        self.fails = 0;
    }

    fn done(&mut self, seq: Option<u64>, key: String, fate: Fate) {
        match seq {
            Some(s) => self.next_seq = Some(s + 1),
            None => {
                self.seen.push_back(key);
                if self.seen.len() > 2048 {
                    self.seen.pop_front();
                }
            }
        }
        match fate {
            Fate::Written => self.written += 1,
            Fate::Skipped => self.skipped += 1,
        }
    }
}

enum Step {
    Stop(End),
    Again,
    Wait(Duration),
}

enum PartErr {
    Missing(u16),
    Again,
    Stop(End),
}

struct Recorder {
    url: String,
    /// Host and port of the first address: the only one that gets the caller's headers.
    home: String,
    headers: Vec<(String, String)>,
    agent: ureq::Agent,
    shared: Arc<Shared>,
    until: Box<dyn Fn() -> bool + Send>,
    on: Box<dyn Fn(Progress) + Send>,
    out: Out,
    kind: Kind,
    pl: Playlist,
    shown: Option<State>,
    /// Tries that failed in a row; back to 0 only after media was written.
    tries: u32,
    /// Answers of "gone" before anything was recorded, and playlists that were not playlists.
    missing: u32,
    bad: u32,
}

/// A file that must not exist yet.
fn open_file(path: &Path) -> io::Result<Box<dyn Store>> {
    let file = OpenOptions::new().create_new(true).write(true).open(path)?;
    Ok(Box::new(file))
}

/// Start recording `url` into `to/name.ts` or `to/name.mp4`, depending on what comes (a taken name gets " (2)"). `until`
/// is asked between reads and tries; true stops it. `on` is called on the recording thread.
pub fn start(
    url: &str,
    headers: &[(String, String)],
    to: &Path,
    name: &str,
    until: impl Fn() -> bool + Send + 'static,
    on: impl Fn(Progress) + Send + 'static,
) -> Capture {
    start_with(url, headers, to, name, until, on, |path| open_file(path))
}

/// Like [start], calling `on_file` as soon as each new file has been exclusively created.
pub fn start_tracked(
    url: &str,
    headers: &[(String, String)],
    to: &Path,
    name: &str,
    until: impl Fn() -> bool + Send + 'static,
    on: impl Fn(Progress) + Send + 'static,
    on_file: impl Fn(&Path) + Send + 'static,
) -> Capture {
    start_with_files(url, headers, to, name, until, on, |path| open_file(path), on_file)
}

fn start_with<F>(
    url: &str,
    headers: &[(String, String)],
    to: &Path,
    name: &str,
    until: impl Fn() -> bool + Send + 'static,
    on: impl Fn(Progress) + Send + 'static,
    make: F,
) -> Capture
where
    F: FnMut(&Path) -> io::Result<Box<dyn Store>> + Send + 'static,
{
    start_with_files(url, headers, to, name, until, on, make, |_| {})
}

fn start_with_files<F, G>(
    url: &str,
    headers: &[(String, String)],
    to: &Path,
    name: &str,
    until: impl Fn() -> bool + Send + 'static,
    on: impl Fn(Progress) + Send + 'static,
    make: F,
    on_file: G,
) -> Capture
where
    F: FnMut(&Path) -> io::Result<Box<dyn Store>> + Send + 'static,
    G: Fn(&Path) + Send + 'static,
{
    let shared = Shared::new(to.join(format!("{name}.ts")));
    let url = url.to_string();
    let headers = headers.to_vec();
    let dir = to.to_path_buf();
    let name = name.to_string();
    let thread_shared = shared.clone();
    let out_shared = shared.clone();
    let mut kind = Kind::Auto;
    if url.split('?').next().is_some_and(|p| p.to_ascii_lowercase().ends_with(".m3u8")) {
        kind = Kind::Hls;
    }
    let spawned = std::thread::Builder::new().name("jasktv-capture".into()).spawn(move || {
        // Redirects are followed by hand so that the caller's headers never go to another host.
        let agent = ureq::AgentBuilder::new().redirects(0).timeout_connect(Duration::from_secs(5)).timeout_read(Duration::from_secs(15)).build();
        let make: Make = Box::new(make);
        let on_file: Box<dyn FnMut(&Path) + Send> = Box::new(on_file);
        let mut rec = Recorder {
            home: host_of(&url),
            url: url.clone(),
            headers,
            agent,
            shared: thread_shared,
            until: Box::new(until),
            on: Box::new(on),
            out: Out::new(&dir, &name, make, on_file, out_shared),
            kind,
            pl: Playlist { url, ..Default::default() },
            shown: None,
            tries: 0,
            missing: 0,
            bad: 0,
        };
        let end = rec.run();
        let end = rec.out.finish(end);
        rec.shared.publish(end);
    });
    if spawned.is_err() {
        shared.publish(End::Lost("The recorder couldn't start.".into()));
    } else {
        let sync_shared = shared.clone();
        let _ = std::thread::Builder::new().name("jasktv-sync".into()).spawn(move || keep_synced(sync_shared));
    }
    Capture { shared }
}

/// Host and port of an address, lower case, without any login in front.
fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    auth.rsplit('@').next().unwrap_or(auth).to_ascii_lowercase()
}

/// Waits up to `d` for `asked` to say stop, woken at once by [stop_wait] and asking again every [REST_STEP] so an
/// `until` closure is still noticed while resting.
fn wait_rest(shared: &Shared, asked: impl Fn() -> bool, d: Duration) -> bool {
    let end = Instant::now() + d;
    let mut guard = lock(&shared.wait);
    loop {
        #[cfg(test)]
        shared.rest_checks.fetch_add(1, Ordering::Relaxed);
        if asked() {
            return true;
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        guard = shared.wake.wait_timeout(guard, left.min(REST_STEP)).unwrap_or_else(|e| e.into_inner()).0;
    }
}

impl Recorder {
    fn asked(&self) -> bool {
        self.shared.stop.load(Ordering::Acquire) || (self.until)()
    }

    /// Wait for `d`, waking early when stop is asked or `until` says so; [stop_wait] holds the lock while it says so.
    fn rest(&mut self, d: Duration) -> bool {
        let shared = self.shared.clone();
        let until = &self.until;
        wait_rest(&shared, || shared.stop.load(Ordering::Acquire) || until(), d)
    }

    fn tell(&mut self, state: State) {
        self.shown = Some(state);
        let p = Progress { bytes: self.out.bytes, at: Instant::now(), state };
        (self.on)(p);
    }

    /// Media reached the disk: the tries start from the short wait again.
    fn wrote(&mut self) {
        self.tries = 0;
        self.missing = 0;
        self.tell(State::Going);
    }

    fn write_end(&self, fail: WriteFail) -> End {
        match fail {
            WriteFail::Full => End::Full,
            WriteFail::Lost => End::Lost("The recording couldn't be written.".into()),
            WriteFail::Asked => End::Asked,
        }
    }

    /// What a bad answer means. Once media is recorded no status ends the recording; before, a busy one refuses it,
    /// "gone" ends it after three tries, and a server error is tried again.
    fn fail(&mut self, fail: Fail) -> Step {
        let got = self.out.media > 0;
        match fail {
            Fail::Transport => Step::Again,
            Fail::Status(code) if busy(code) => if got { Step::Again } else { Step::Stop(End::Refused(code)) },
            Fail::Status(_) if got => Step::Again,
            Fail::Status(500..=599) => Step::Again,
            Fail::Status(code) if code == 404 || code == 410 => {
                self.missing = self.missing.saturating_add(1);
                if self.missing >= 3 { Step::Stop(End::Lost(format!("The source answered with HTTP {code}."))) } else { Step::Again }
            }
            Fail::Status(code) => Step::Stop(End::Lost(format!("The source answered with HTTP {code}."))),
        }
    }

    /// One request, redirects followed by hand. The caller's headers go only to the host of the first address; any
    /// other host gets the User-Agent and Referer if they were given. Returns the answer and where it came from.
    fn get(&self, url: &str, range: Option<(u64, u64)>) -> Result<(ureq::Response, String), Fail> {
        let mut at = url.to_string();
        for _ in 0..6 {
            let own = host_of(&at) == self.home;
            let mut req = self.agent.get(&at);
            if !self.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("user-agent")) {
                req = req.set("User-Agent", "jasktv");
            }
            for (k, v) in &self.headers {
                if own || k.eq_ignore_ascii_case("user-agent") || k.eq_ignore_ascii_case("referer") {
                    req = req.set(k.as_str(), v.as_str());
                }
            }
            if let Some((from, len)) = range {
                req = req.set("Range", &format!("bytes={from}-{}", from + len - 1));
            }
            match req.call() {
                Ok(r) if matches!(r.status(), 301 | 302 | 303 | 307 | 308) => {
                    let Some(to) = r.header("location").map(|l| beside(&at, l)) else {
                        return Err(Fail::Status(r.status()));
                    };
                    at = to;
                }
                Ok(r) if (200..300).contains(&r.status()) => return Ok((r, at)),
                Ok(r) => return Err(Fail::Status(r.status())),
                Err(ureq::Error::Status(code, _)) => return Err(Fail::Status(code)),
                Err(ureq::Error::Transport(_)) => return Err(Fail::Transport),
            }
        }
        Err(Fail::Status(310))
    }

    /// The body of a part or an init. A byte range is asked for; an answer of 200 (the whole) is cut to the range.
    /// The second is how many bytes the range promises.
    fn body(&self, url: &str, range: Option<(u64, u64)>) -> Result<(Box<dyn Read + Send>, Option<u64>), Fail> {
        let (resp, _) = self.get(url, range)?;
        let partial = resp.status() == 206;
        let mut reader = resp.into_reader();
        match range {
            Some((from, len)) => {
                if !partial && io::copy(&mut reader.by_ref().take(from), &mut io::sink()).map_or(true, |n| n < from) {
                    return Err(Fail::Transport);
                }
                let taken: Box<dyn Read + Send> = Box::new(reader.take(len));
                Ok((taken, Some(len)))
            }
            None => {
                let whole: Box<dyn Read + Send> = reader;
                Ok((whole, None))
            }
        }
    }

    fn run(&mut self) -> End {
        loop {
            if self.asked() {
                return End::Asked;
            }
            match self.attempt() {
                Step::Stop(end) => return end,
                Step::Wait(d) => {
                    if self.rest(d) {
                        return End::Asked;
                    }
                }
                Step::Again => {
                    if self.asked() {
                        return End::Asked;
                    }
                    self.tries = self.tries.saturating_add(1);
                    self.tell(State::Again(self.tries));
                    if self.rest(Duration::from_secs(retry_secs(self.tries))) {
                        return End::Asked;
                    }
                }
            }
        }
    }

    fn attempt(&mut self) -> Step {
        match self.kind {
            Kind::Hls => self.hls_step(),
            Kind::Ts => {
                let url = self.url.clone();
                let resp = match self.get(&url, None) {
                    Ok((r, _)) => r,
                    Err(f) => return self.fail(f),
                };
                self.raw_stream(resp.into_reader(), Vec::new())
            }
            Kind::Auto => {
                let url = self.url.clone();
                let (resp, at) = match self.get(&url, None) {
                    Ok(r) => r,
                    Err(f) => return self.fail(f),
                };
                self.sniff(resp.into_reader(), at)
            }
        }
    }

    fn sniff<R: Read>(&mut self, mut reader: R, at: String) -> Step {
        let mut head = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            if self.asked() {
                return Step::Stop(End::Asked);
            }
            match reader.read(&mut buf) {
                Ok(0) => return Step::Again,
                Ok(n) => {
                    head.extend_from_slice(&buf[..n]);
                    match playlist_prefix(&head) {
                        2 => {
                            let text = match gather(reader, head) {
                                Ok(t) => t,
                                Err(Gather::Lost) => return Step::Again,
                                Err(Gather::Big) => return Step::Stop(End::Lost("The playlist is too large.".into())),
                            };
                            self.kind = Kind::Hls;
                            self.pl.url = at.clone();
                            return self.accept_playlist(text, at);
                        }
                        3 => {
                            if looks_like_words(&head) {
                                return Step::Stop(End::Lost("The source didn't send a stream.".into()));
                            }
                            self.kind = Kind::Ts;
                            return self.raw_stream(reader, head);
                        }
                        _ => {
                            if head.len() > 8192 {
                                return Step::Stop(End::Lost("The source didn't send a stream.".into()));
                            }
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Step::Again,
            }
        }
    }

    fn fetch_text(&mut self, url: &str) -> Result<(String, String), Step> {
        if self.asked() {
            return Err(Step::Stop(End::Asked));
        }
        let (resp, at) = match self.get(url, None) {
            Ok(r) => r,
            Err(f) => return Err(self.fail(f)),
        };
        match gather(resp.into_reader(), Vec::new()) {
            Ok(text) => Ok((at, text)),
            Err(Gather::Lost) => Err(Step::Again),
            Err(Gather::Big) => Err(Step::Stop(End::Lost("The playlist is too large.".into()))),
        }
    }

    fn hls_step(&mut self) -> Step {
        let url = self.pl.url.clone();
        match self.fetch_text(&url) {
            Ok((at, text)) => self.accept_playlist(text, at),
            Err(step) => {
                self.pl.url = self.url.clone();
                step
            }
        }
    }

    /// An answer that is not a playlist (a login page, an empty body): begin again from the first address, and give up
    /// only if nothing was ever recorded and it keeps happening.
    fn bad_list(&mut self) -> Step {
        self.pl.url = self.url.clone();
        self.bad += 1;
        if self.out.media == 0 && self.bad >= 3 {
            Step::Stop(End::Lost("The source didn't send a playlist.".into()))
        } else {
            Step::Again
        }
    }

    fn accept_playlist(&mut self, mut text: String, mut at: String) -> Step {
        for _ in 0..4 {
            if !is_playlist(&text) {
                return self.bad_list();
            }
            if let Some(next) = best_variant(&text, &at) {
                match self.fetch_text(&next) {
                    Ok((next_at, next_text)) => {
                        at = next_at;
                        text = next_text;
                        continue;
                    }
                    Err(step) => {
                        self.pl.url = self.url.clone();
                        return step;
                    }
                }
            }
            self.pl.url = at.clone();
            return self.media_step(&text, &at);
        }
        Step::Stop(End::Lost("The playlist has too many levels.".into()))
    }

    fn media_step(&mut self, text: &str, at: &str) -> Step {
        if self.asked() {
            return Step::Stop(End::Asked);
        }
        let media = parse_media(text, at);
        if media.protected {
            return Step::Stop(End::Lost("This channel is protected and can't be recorded.".into()));
        }
        self.bad = 0;
        let fallback = self.pl.map.clone();
        if let Some(map) = media.last_map.clone() {
            self.pl.map = Some(map);
        }
        let mut first = 0usize;
        if let Some(ms) = media.seq {
            // A list that ends 1 or 2 numbers behind is only another server's older copy; further back, the server began again.
            let last = ms.saturating_add(media.segments.len().saturating_sub(1) as u64);
            let current = self.pl.next_seq;
            match current {
                Some(next) if last.saturating_add(3) < next => self.pl.restart(ms),
                Some(next) if ms > next => {
                    self.pl.missed += ms - next;
                    self.pl.next_seq = Some(ms);
                }
                None => self.pl.next_seq = Some(ms),
                _ => {}
            }
        } else {
            let keys: Vec<String> = media.segments.iter().map(Part::key).collect();
            first = overlap(&self.pl.seen, &keys);
        }
        let mut any = false;
        for (i, seg) in media.segments.iter().enumerate().skip(first) {
            let seq = media.seq.map(|ms| ms.saturating_add(i as u64));
            if seq.is_some_and(|s| s < self.pl.next_seq.unwrap_or(0)) {
                continue;
            }
            let map = seg.map.clone().or_else(|| fallback.clone());
            match self.part(seg, map.as_ref()) {
                Ok(fate) => {
                    self.pl.done(seq, seg.key(), fate);
                    any |= fate == Fate::Written;
                }
                Err(step) => return step,
            }
        }
        if media.ended {
            return Step::Stop(match (self.pl.written, self.pl.gaps()) {
                (0, 0) => End::Lost("The playlist had no parts.".into()),
                (_, 0) => End::Done,
                (_, gaps) => End::Incomplete(gaps),
            });
        }
        if !any && self.shown != Some(State::Going) {
            self.tell(State::Going);
        }
        Step::Wait(poll_delay(media.target))
    }

    /// One failure of the part in hand. After three, begin again from the first address (keeping the place), which
    /// is how a login token that ran out is replaced; the backoff is not touched by that.
    fn part_failed(&mut self) -> Step {
        self.pl.fails += 1;
        if self.pl.fails >= 3 {
            self.pl.fails = 0;
            self.pl.url = self.url.clone();
        }
        Step::Again
    }

    fn failed(&mut self, e: PartErr) -> Step {
        match e {
            PartErr::Stop(end) => Step::Stop(end),
            PartErr::Missing(code) => match self.fail(Fail::Status(code)) {
                Step::Stop(end) => Step::Stop(end),
                _ => self.part_failed(),
            },
            PartErr::Again => self.part_failed(),
        }
    }

    /// Take one part of a playlist: written, or skipped when it left the window (it is asked for once more first).
    /// An init is fetched first when the file needs one, and goes to the disk only together with the part.
    fn part(&mut self, seg: &Part, map: Option<&Ref>) -> Result<Fate, Step> {
        let key = seg.key();
        let cut = seg.cut || self.pl.carry_cut;
        let mut init = None;
        let mut rotate = false;
        if let Some(m) = map {
            rotate = self.out.file_bytes > 0 && (cut || self.pl.init.as_ref() != Some(m));
            if rotate || self.out.file_bytes == 0 {
                init = Some(self.init_bytes(m)?);
            }
        }
        match self.stream_part(seg, map.is_none(), init.as_deref(), rotate) {
            Ok(()) => {
                if map.is_some() {
                    self.pl.init = map.cloned();
                }
                self.pl.carry_cut = false;
                self.pl.pending = None;
                self.pl.fails = 0;
                Ok(Fate::Written)
            }
            Err(PartErr::Missing(_)) => {
                if self.pl.pending.as_deref() == Some(key.as_str()) {
                    self.pl.pending = None;
                    self.pl.fails = 0;
                    self.pl.carry_cut = cut;
                    Ok(Fate::Skipped)
                } else {
                    self.pl.pending = Some(key);
                    Err(Step::Again)
                }
            }
            Err(e) => Err(self.failed(e)),
        }
    }

    fn init_bytes(&mut self, map: &Ref) -> Result<Vec<u8>, Step> {
        if let Some((have, bytes)) = &self.pl.init_bytes {
            if have == map {
                return Ok(bytes.clone());
            }
        }
        match self.fetch_init(map) {
            Ok(bytes) => {
                self.pl.init_bytes = Some((map.clone(), bytes.clone()));
                Ok(bytes)
            }
            Err(e) => Err(self.failed(e)),
        }
    }

    /// An init is small: held in memory, and checked to be whole boxes before it counts.
    fn fetch_init(&mut self, map: &Ref) -> Result<Vec<u8>, PartErr> {
        if self.asked() {
            return Err(PartErr::Stop(End::Asked));
        }
        let (mut reader, expect) = match self.body(&map.uri, map.range) {
            Ok(x) => x,
            Err(Fail::Status(code)) if code == 404 || code == 410 => return Err(PartErr::Missing(code)),
            Err(f) => return Err(match self.fail(f) { Step::Stop(end) => PartErr::Stop(end), _ => PartErr::Again }),
        };
        let mut data = Vec::new();
        let mut boxes = Boxes::default();
        let mut buf = [0u8; 16 * 1024];
        loop {
            if self.asked() {
                return Err(PartErr::Stop(End::Asked));
            }
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    data.extend_from_slice(&buf[..n]);
                    if data.len() > INIT_MOST || !boxes.feed(&buf[..n]) {
                        return Err(PartErr::Again);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(PartErr::Again),
            }
        }
        if data.is_empty() || !boxes.whole() || expect.is_some_and(|l| (data.len() as u64) < l) {
            return Err(PartErr::Again);
        }
        Ok(data)
    }

    /// Put a failed part off the disk again; if even that fails, the recording is over.
    fn undo(&mut self, then: PartErr) -> PartErr {
        match self.out.rollback() {
            Ok(()) => then,
            Err(fail) => PartErr::Stop(self.write_end(fail)),
        }
    }

    /// The file is opened, a new one begun for a break, a mark made, and the init written, all only once the part's
    /// first bytes have shown it to be a part.
    fn begin_part(&mut self, ext: &str, rotate: bool, init: Option<&[u8]>) -> Result<(), WriteFail> {
        self.out.open(ext)?;
        if rotate {
            self.out.rotate(ext)?;
        }
        self.out.begin();
        if let Some(init) = init {
            if self.out.file_bytes == 0 {
                self.out.write_units(init, init.len(), false)?;
            }
        }
        Ok(())
    }

    /// Stream one part to the disk, never holding it whole: TS must be whole packets that begin with 0x47 (an odd
    /// tail is cut off), fMP4 must be whole boxes that begin with a known one. Anything else (a page, a cut body) is
    /// taken back off the disk and counts as a failure.
    fn stream_part(&mut self, seg: &Part, ts: bool, init: Option<&[u8]>, rotate: bool) -> Result<(), PartErr> {
        let at = &seg.at;
        if self.asked() {
            return Err(PartErr::Stop(End::Asked));
        }
        let (mut reader, expect) = match self.body(&at.uri, at.range) {
            Ok(x) => x,
            Err(Fail::Status(code)) if code == 404 || code == 410 => return Err(PartErr::Missing(code)),
            Err(f) => return Err(match self.fail(f) { Step::Stop(end) => PartErr::Stop(end), _ => PartErr::Again }),
        };
        let ext = if ts { "ts" } else { "mp4" };
        let mut buf = vec![0u8; 64 * 1024];
        let mut carry: Vec<u8> = Vec::new();
        let mut boxes = Boxes::default();
        let (mut total, mut wrote, mut started) = (0u64, 0u64, false);
        loop {
            if self.asked() {
                return Err(self.undo(PartErr::Stop(End::Asked)));
            }
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(self.undo(PartErr::Again)),
            };
            total += n as u64;
            if total > PART_MOST {
                return Err(self.undo(PartErr::Stop(End::Lost("The part is too large.".into()))));
            }
            let whole = if ts {
                carry.extend_from_slice(&buf[..n]);
                let whole = carry.len() / 188 * 188;
                if carry[..whole].iter().step_by(188).any(|&b| b != 0x47) {
                    return Err(self.undo(PartErr::Again));
                }
                whole
            } else {
                if !boxes.feed(&buf[..n]) {
                    return Err(self.undo(PartErr::Again));
                }
                n
            };
            if whole == 0 {
                continue;
            }
            if !started {
                if let Err(fail) = self.begin_part(ext, rotate, init) {
                    return Err(PartErr::Stop(self.write_end(fail)));
                }
                started = true;
            }
            let data: &[u8] = if ts { &carry[..whole] } else { &buf[..n] };
            if let Err(fail) = self.out.write_units(data, data.len(), true) {
                return Err(self.undo(PartErr::Stop(self.write_end(fail))));
            }
            wrote += whole as u64;
            if ts {
                carry.drain(..whole);
            }
        }
        if wrote == 0 || expect.is_some_and(|l| total < l) || (!ts && !boxes.whole()) {
            return Err(self.undo(PartErr::Again));
        }
        self.out.commit(seg.duration_ms);
        self.wrote();
        Ok(())
    }

    fn raw_stream<R: Read>(&mut self, mut reader: R, first: Vec<u8>) -> Step {
        let mut carry = Vec::new();
        let mut aligned = true;
        if !first.is_empty() {
            match self.feed_ts(&mut carry, &first, &mut aligned) {
                Ok(wrote) => {
                    if wrote > 0 {
                        self.wrote();
                    }
                }
                Err(end) => return Step::Stop(end),
            }
        }
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            if self.asked() {
                return Step::Stop(End::Asked);
            }
            match reader.read(&mut buf) {
                Ok(0) => return Step::Again,
                Ok(n) => {
                    if self.asked() {
                        return Step::Stop(End::Asked);
                    }
                    match self.feed_ts(&mut carry, &buf[..n], &mut aligned) {
                        Ok(wrote) => {
                            if wrote > 0 {
                                self.wrote();
                            }
                        }
                        Err(end) => return Step::Stop(end),
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Step::Again,
            }
        }
    }

    /// Whole packets go to the disk in runs; a half packet waits in `carry` for the rest, and is dropped if the
    /// connection ends first.
    fn feed_ts(&mut self, carry: &mut Vec<u8>, data: &[u8], aligned: &mut bool) -> Result<u64, End> {
        carry.extend_from_slice(data);
        let mut at = 0usize;
        let mut wrote = 0u64;
        loop {
            if at >= carry.len() {
                break;
            }
            if *aligned {
                if carry[at] == 0x47 {
                    if carry.len() - at < 188 {
                        break;
                    }
                    let mut end = at;
                    while end + 188 <= carry.len() && carry[end] == 0x47 {
                        end += 188;
                    }
                    if self.asked() {
                        return Err(End::Asked);
                    }
                    if let Err(fail) = self.out.open("ts") {
                        return Err(self.write_end(fail));
                    }
                    if let Err(fail) = self.out.write_units(&carry[at..end], 188, true) {
                        return Err(self.write_end(fail));
                    }
                    wrote += (end - at) as u64;
                    at = end;
                    continue;
                }
                *aligned = false;
            }
            let rel = match carry[at..].iter().position(|&b| b == 0x47) {
                Some(rel) => rel,
                None => {
                    at = carry.len();
                    break;
                }
            };
            let cand = at + rel;
            if cand + 188 >= carry.len() {
                at = cand;
                break;
            }
            if carry[cand + 188] != 0x47 {
                at = cand + 1;
                continue;
            }
            at = cand;
            *aligned = true;
        }
        carry.drain(..at);
        Ok(wrote)
    }
}

/// The top-level boxes of an MP4 as they stream past: the first must be a known one, each size must make sense, and
/// at the end nothing may be half a box.
#[derive(Default)]
struct Boxes {
    head: Vec<u8>,
    left: u64,
    open: bool,
    count: u32,
}

const FIRST_BOXES: [&[u8; 4]; 9] = [b"ftyp", b"styp", b"moov", b"moof", b"sidx", b"emsg", b"prft", b"free", b"skip"];

impl Boxes {
    fn want(head: &[u8]) -> usize {
        if head.len() >= 8 && head[..4] == [0, 0, 0, 1] { 16 } else { 8 }
    }

    /// False when these bytes can't be the boxes of an MP4.
    fn feed(&mut self, mut d: &[u8]) -> bool {
        while !d.is_empty() {
            if self.open {
                return true;
            }
            if self.left > 0 {
                let n = self.left.min(d.len() as u64);
                self.left -= n;
                d = &d[n as usize..];
                continue;
            }
            let take = (Self::want(&self.head) - self.head.len()).min(d.len());
            self.head.extend_from_slice(&d[..take]);
            d = &d[take..];
            if self.head.len() >= 8 {
                let kind = &self.head[4..8];
                let ok = if self.count == 0 { FIRST_BOXES.iter().any(|k| &k[..] == kind) } else { kind.iter().all(|&b| b >= 0x20 && b != 0x7f) };
                if !ok {
                    return false;
                }
            }
            let want = Self::want(&self.head);
            if self.head.len() < want {
                continue;
            }
            let size = u32::from_be_bytes([self.head[0], self.head[1], self.head[2], self.head[3]]) as u64;
            let (size, head_len) = match size {
                0 => (0, 8),
                1 => (u64::from_be_bytes([self.head[8], self.head[9], self.head[10], self.head[11], self.head[12], self.head[13], self.head[14], self.head[15]]), 16),
                n => (n, 8),
            };
            if size == 0 {
                self.open = true;
            } else if size < head_len {
                return false;
            } else {
                self.left = size - head_len;
            }
            self.count += 1;
            self.head.clear();
        }
        true
    }

    fn whole(&self) -> bool {
        self.count > 0 && (self.open || (self.head.is_empty() && self.left == 0))
    }
}

fn playlist_prefix(bytes: &[u8]) -> u8 {
    let bytes = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &bytes[3..]
    } else if !bytes.is_empty() && (&[0xEFu8, 0xBB, 0xBF][..]).starts_with(bytes) {
        return 1;
    } else {
        bytes
    };
    let Some(i) = bytes.iter().position(|b| !b.is_ascii_whitespace()) else {
        return 1;
    };
    let rest = &bytes[i..];
    if rest[0] != b'#' {
        return 3;
    }
    let tag = b"#EXTM3U";
    let take = rest.len().min(tag.len());
    if rest[..take] != tag[..take] {
        return 3;
    }
    if rest.len() >= tag.len() { 2 } else { 1 }
}

fn looks_like_words(bytes: &[u8]) -> bool {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let first = bytes.iter().copied().find(|b| !b.is_ascii_whitespace());
    matches!(first, Some(b'<' | b'{' | b'['))
}

fn gather<R: Read>(mut reader: R, mut bytes: Vec<u8>) -> Result<String, Gather> {
    let mut buf = [0u8; 16 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                bytes.extend_from_slice(&buf[..n]);
                if bytes.len() > PLAYLIST_MOST {
                    return Err(Gather::Big);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(Gather::Lost),
        }
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn is_playlist(text: &str) -> bool {
    text.trim_start_matches('\u{feff}').trim_start().starts_with("#EXTM3U")
}

fn beside(list: &str, part: &str) -> String {
    if part.starts_with("http://") || part.starts_with("https://") {
        return part.into();
    }
    let path = list.split(['?', '#']).next().unwrap_or(list);
    let host = path.find("://").map(|i| i + 3).and_then(|i| path[i..].find('/').map(|j| i + j)).unwrap_or(path.len());
    if part.starts_with("//") {
        return format!("{}:{part}", path.split("://").next().unwrap_or("https"));
    }
    if part.starts_with('/') {
        return format!("{}{part}", &path[..host]);
    }
    let folder = path.rfind('/').filter(|i| *i >= host).map_or(format!("{path}/"), |i| path[..=i].to_string());
    format!("{folder}{part}")
}

fn attr<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = line.split_once(':')?.1;
    while !rest.is_empty() {
        let (k, v) = rest.split_once('=')?;
        let (v, after) = match v.strip_prefix('"') {
            Some(q) => {
                let (v, after) = q.split_once('"')?;
                (v, after.trim_start_matches(','))
            }
            None => v.split_once(',').unwrap_or((v, "")),
        };
        if k.trim() == name {
            return Some(v);
        }
        rest = after;
    }
    None
}

fn best_variant(text: &str, at: &str) -> Option<String> {
    let lines: Vec<&str> = text.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let mut best: Option<(u64, String)> = None;
    for (i, line) in lines.iter().enumerate() {
        if !line.starts_with("#EXT-X-STREAM-INF") {
            continue;
        }
        let Some(uri) = lines[i + 1..].iter().find(|l| !l.starts_with('#')) else {
            continue;
        };
        let rate = attr(line, "BANDWIDTH").and_then(|b| b.parse::<u64>().ok()).unwrap_or(0);
        if best.as_ref().is_none_or(|(r, _)| rate > *r) {
            best = Some((rate, beside(at, uri)));
        }
    }
    best.map(|(_, uri)| uri)
}

struct Part {
    at: Ref,
    duration_ms: i64,
    map: Option<Ref>,
    cut: bool,
}

impl Part {
    /// What the part is: its address and byte range.
    fn key(&self) -> String {
        format!("{}|{:?}", self.at.uri, self.at.range)
    }
}

struct Media {
    seq: Option<u64>,
    target: Option<f64>,
    segments: Vec<Part>,
    last_map: Option<Ref>,
    ended: bool,
    protected: bool,
}

/// "length" or "length@offset" of a byte range.
fn byte_range(s: &str) -> Option<(u64, Option<u64>)> {
    let (len, off) = match s.trim().split_once('@') {
        Some((l, o)) => (l, Some(o.trim().parse::<u64>().ok()?)),
        None => (s.trim(), None),
    };
    Some((len.trim().parse::<u64>().ok().filter(|l| *l > 0)?, off))
}

fn parse_media(text: &str, at: &str) -> Media {
    let mut media = Media { seq: None, target: None, segments: Vec::new(), last_map: None, ended: false, protected: false };
    let mut map: Option<Ref> = None;
    let mut cut = false;
    let mut duration_ms = 0;
    // A range with no offset goes on where the last one of the same resource ended.
    let mut range: Option<(u64, Option<u64>)> = None;
    let mut ended_at: Option<(String, u64)> = None;
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if line.is_empty() {
            continue;
        }
        if line.starts_with("#EXT-X-KEY") || line.starts_with("#EXT-X-SESSION-KEY") {
            if attr(line, "METHOD") != Some("NONE") {
                media.protected = true;
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            if let Ok(n) = rest.trim().parse::<u64>() {
                media.seq = Some(n);
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            if let Ok(n) = rest.trim().parse::<f64>() {
                media.target = Some(n);
            }
        } else if let Some(rest) = line.strip_prefix("#EXTINF:") {
            // Only the next part gets this duration. An absent or bad length proves no coverage.
            duration_ms = rest.split(',').next().and_then(|s| s.trim().parse::<f64>().ok())
                .filter(|&s| s > 0.0 && s <= 86_400.0).map_or(0, |s| (s * 1000.0).round() as i64);
        } else if let Some(rest) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            range = byte_range(rest);
        } else if line.starts_with("#EXT-X-MAP:") {
            if let Some(uri) = attr(line, "URI") {
                let span = attr(line, "BYTERANGE").and_then(byte_range).map(|(len, off)| (off.unwrap_or(0), len));
                let one = Ref { uri: beside(at, uri), range: span };
                map = Some(one.clone());
                media.last_map = Some(one);
            }
        } else if line == "#EXT-X-ENDLIST" {
            media.ended = true;
        } else if line == "#EXT-X-DISCONTINUITY" {
            cut = true;
        } else if !line.starts_with('#') {
            let uri = beside(at, line);
            let span = range.take().map(|(len, off)| {
                let from = off.unwrap_or_else(|| ended_at.as_ref().filter(|(u, _)| *u == uri).map_or(0, |(_, e)| *e));
                ended_at = Some((uri.clone(), from + len));
                (from, len)
            });
            media.segments.push(Part { at: Ref { uri, range: span }, map: map.clone(), cut, duration_ms });
            duration_ms = 0;
            cut = false;
        }
    }
    media
}

/// How many parts at the start of `now` are the last ones of `seen`: the window slid over what was dealt with.
fn overlap(seen: &VecDeque<String>, now: &[String]) -> usize {
    for k in (1..=seen.len().min(now.len())).rev() {
        if seen.iter().skip(seen.len() - k).zip(now).all(|(a, b)| a == b) {
            return k;
        }
    }
    0
}

fn poll_delay(target: Option<f64>) -> Duration {
    if cfg!(test) {
        return Duration::from_millis(80);
    }
    let secs = target.unwrap_or(2.0).clamp(0.25, 10.0);
    Duration::from_millis(((secs * 500.0) as u64).clamp(250, 5000))
}


/// Cut a file left by a crash back to what is whole: a `.ts` to whole 188-byte packets that begin with 0x47, an `.mp4`
/// to its last complete top-level moof+mdat pair (keeping the init boxes if there is no pair yet). Returns its length.
pub fn mend(path: &Path) -> io::Result<u64> {
    let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("ts") => {
            let mut file = OpenOptions::new().read(true).write(true).open(path)?;
            mend_ts(&mut file)
        }
        Some("mp4") => {
            let mut file = OpenOptions::new().read(true).write(true).open(path)?;
            mend_mp4(&mut file)
        }
        _ => Ok(std::fs::metadata(path)?.len()),
    }
}

/// Repairs a file only when the path is still the regular file with identity `expected`, through that open handle.
/// A missing file, link or replacement is left untouched and returns None.
pub(crate) fn mend_if_owned(path: &Path, expected: &str) -> io::Result<Option<u64>> {
    let before = std::fs::symlink_metadata(path)?;
    if !before.file_type().is_file() || crate::recordings_routes::file_id_of(&before) != expected {
        return Ok(None);
    }
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let handle = file.metadata()?;
    if !handle.is_file() || crate::recordings_routes::file_id_of(&handle) != expected {
        return Ok(None);
    }
    let after = std::fs::symlink_metadata(path)?;
    if !after.file_type().is_file() || crate::recordings_routes::file_id_of(&after) != expected {
        return Ok(None);
    }
    let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
    let len = match ext.as_deref() {
        Some("ts") => mend_ts(&mut file)?,
        Some("mp4") => mend_mp4(&mut file)?,
        _ => handle.len(),
    };
    Ok(Some(len))
}

fn mend_ts(file: &mut File) -> io::Result<u64> {
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(0))?;
    let mut valid = 0u64;
    let mut buf = vec![0u8; 188 * 256];
    let mut filled = 0usize;
    {
        let mut reader = BufReader::with_capacity(188 * 256, &mut *file);
        loop {
            let n = reader.read(&mut buf[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
            let whole = filled / 188 * 188;
            if let Some(off) = (0..whole).step_by(188).find(|&off| buf[off] != 0x47) {
                valid += off as u64;
                break;
            }
            valid += whole as u64;
            let rest = filled - whole;
            if rest > 0 {
                buf.copy_within(whole..filled, 0);
            }
            filled = rest;
        }
    }
    if valid < len {
        file.set_len(valid)?;
        file.sync_all()?;
    }
    Ok(valid)
}

fn box_header(file: &mut File, pos: u64, len: u64) -> io::Result<Option<(u64, [u8; 4])>> {
    if pos.checked_add(8).is_none_or(|p| p > len) {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(pos))?;
    let mut h = [0u8; 8];
    file.read_exact(&mut h)?;
    let mut size = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
    let mut head = 8u64;
    let kind = [h[4], h[5], h[6], h[7]];
    if size == 1 {
        if pos.checked_add(16).is_none_or(|p| p > len) {
            return Ok(None);
        }
        let mut big = [0u8; 8];
        file.read_exact(&mut big)?;
        size = u64::from_be_bytes(big);
        head = 16;
    } else if size == 0 {
        size = len.saturating_sub(pos);
    }
    if size < head {
        return Ok(None);
    }
    let Some(end) = pos.checked_add(size) else {
        return Ok(None);
    };
    if end > len {
        return Ok(None);
    }
    Ok(Some((end, kind)))
}

fn mend_mp4(file: &mut File) -> io::Result<u64> {
    let len = file.metadata()?.len();
    let mut pos = 0u64;
    let mut moof = false;
    let mut last_pair: Option<u64> = None;
    let mut init_end: Option<u64> = None;
    let mut seen_pair = false;
    while let Some((end, kind)) = box_header(file, pos, len)? {
        if &kind == b"moof" {
            moof = true;
        } else if &kind == b"mdat" {
            if moof {
                last_pair = Some(end);
                seen_pair = true;
            }
            moof = false;
        } else {
            moof = false;
            if !seen_pair {
                init_end = Some(end);
            }
        }
        pos = end;
    }
    let keep = last_pair.or(init_end).unwrap_or(0);
    if keep < len {
        file.set_len(keep)?;
        file.sync_all()?;
    }
    Ok(keep)
}

/// A filename from what a recording is, safe on Windows, Android and Linux: no path or control characters, no device
/// names, at most 120 characters (and bytes), never empty. `at_local` is the local date or time shown in the name.
pub fn name(title: &str, episode: Option<&str>, channel: &str, at_local: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for part in [Some(title), episode, Some(channel), Some(at_local)].into_iter().flatten() {
        let clean = clean_part(part);
        if !clean.is_empty() {
            parts.push(clean);
        }
    }
    fit(&mut parts, 120);
    let joined = if parts.is_empty() { "Recording".to_string() } else { parts.join(" - ") };
    let mut out = String::new();
    if reserved_head(&joined) {
        out.push('_');
    }
    for c in joined.chars() {
        if out.chars().count() >= 120 || out.len() + c.len_utf8() > 120 {
            break;
        }
        out.push(c);
    }
    let out = out.trim_matches(|c: char| c == '.' || c == ' ').to_string();
    if out.is_empty() { "Recording".into() } else { out }
}

/// Shorten the longest part, one character at a time, until all fit: a long title must not push the channel and the time
/// (what tells two recordings apart) out of the name.
fn fit(parts: &mut [String], most: usize) {
    let seps = parts.len().saturating_sub(1) * 3;
    while parts.iter().map(|p| p.chars().count()).sum::<usize>() + seps > most {
        let Some(i) = (0..parts.len()).max_by_key(|&i| (parts[i].chars().count(), std::cmp::Reverse(i))) else { return };
        parts[i].pop();
    }
    for p in parts.iter_mut() {
        let t = p.trim_end_matches(|c: char| c == '.' || c == ' ').len();
        p.truncate(t);
    }
}

fn clean_part(s: &str) -> String {
    let kept: String = s.chars().filter(|c| !"<>:\"/\\|?*".contains(*c) && !c.is_control()).collect();
    let spaced = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    spaced.trim_matches(|c: char| c == '.' || c == ' ').to_string()
}

fn reserved_head(s: &str) -> bool {
    let base = s.split('.').next().unwrap_or("");
    let token = base.split(|c: char| c.is_whitespace() || c == '-' || c == '_').next().unwrap_or("");
    let up = token.to_ascii_uppercase();
    if ["CON", "PRN", "AUX", "NUL"].contains(&up.as_str()) {
        return true;
    }
    // COM1 to COM9 and LPT1 to LPT9, and Windows also reserves them with a superscript digit.
    let c: Vec<char> = up.chars().collect();
    (up.starts_with("COM") || up.starts_with("LPT")) && c.len() == 4 && (c[3].is_ascii_digit() || matches!(c[3], '\u{b9}' | '\u{b2}' | '\u{b3}'))
}

/// Reads a recording while it is still growing, waiting for more until `going` is false and everything written has
/// been read. With `from` None a TS starts about 4 MB before the end on a packet edge, and an mp4 at its start.
pub struct Follow {
    file: File,
    going: Arc<AtomicBool>,
}

pub fn follow(path: &Path, from: Option<u64>, going: Arc<AtomicBool>) -> io::Result<Follow> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let start = match from {
        Some(n) => n,
        // An mp4 is no use without the boxes at its start; only a TS can be joined near its end.
        None if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4")) => 0,
        None => ((len.saturating_sub(4 << 20)) / 188) * 188,
    };
    file.seek(SeekFrom::Start(start))?;
    Ok(Follow { file, going })
}

impl Read for Follow {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let n = self.file.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            if !self.going.load(Ordering::Acquire) {
                // One last read after seeing false, in case the last write landed after the read above.
                let n = self.file.read(buf)?;
                if n > 0 {
                    return Ok(n);
                }
                return Ok(0);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::AtomicUsize;

    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jasktv-capture-{tag}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn until(what: &str, f: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !f() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Holds a fake server connection open until the test releases it, returning false if the test never did.
    type Gate = Arc<(Mutex<bool>, Condvar)>;
    fn gate() -> Gate { Arc::new((Mutex::new(false), Condvar::new())) }
    fn hold(gate: &Gate, d: Duration) -> bool {
        let (lock, cv) = &**gate;
        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
        let end = Instant::now() + d;
        while !*done {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            done = cv.wait_timeout(done, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        true
    }
    fn release(gate: &Gate) {
        let (lock, cv) = &**gate;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cv.notify_all();
    }

    fn server(handler: impl Fn(&str, usize, &mut TcpStream) + Send + Sync + 'static) -> String {
        server_head(move |_, path, n, stream| handler(path, n, stream))
    }

    /// Like `server`, and the handler also gets the request's head (its header lines).
    fn server_head(handler: impl Fn(&str, &str, usize, &mut TcpStream) + Send + Sync + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handler = Arc::new(handler);
        let next = Arc::new(AtomicUsize::new(0));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let id = next.fetch_add(1, Ordering::Relaxed);
                let handler = handler.clone();
                std::thread::spawn(move || {
                    let mut head = Vec::new();
                    let mut one = [0u8; 1];
                    loop {
                        match stream.read(&mut one) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                head.push(one[0]);
                                if head.ends_with(b"\r\n\r\n") {
                                    break;
                                }
                            }
                        }
                    }
                    let text = String::from_utf8_lossy(&head).into_owned();
                    let path = text.split_whitespace().nth(1).unwrap_or("/").to_string();
                    handler(&text, &path, id, &mut stream);
                });
            }
        });
        base
    }

    fn reply(stream: &mut TcpStream, code: u16, ctype: &str, body: &[u8]) {
        let head = format!("HTTP/1.1 {code} X\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body);
    }

    fn stream_head(stream: &mut TcpStream, ctype: &str) {
        let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nConnection: close\r\n\r\n");
        let _ = stream.write_all(head.as_bytes());
    }

    fn packet(tag: u8, idx: usize) -> Vec<u8> {
        let mut p = vec![0u8; 188];
        p[0] = 0x47;
        p[1] = tag;
        p[2] = (idx & 0xff) as u8;
        for (k, b) in p.iter_mut().enumerate().skip(3) {
            *b = ((idx * 37 + k * 11 + usize::from(tag)) & 0xff) as u8;
        }
        p
    }

    struct Limited {
        data: Arc<Mutex<Vec<u8>>>,
        cap: usize,
    }

    impl Write for Limited {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let mut data = self.data.lock().unwrap();
            if data.len() >= self.cap {
                return Err(io::Error::new(io::ErrorKind::StorageFull, "full"));
            }
            let room = (self.cap - data.len()).min(buf.len());
            data.extend_from_slice(&buf[..room]);
            Ok(room)
        }

        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }

    impl Store for Limited {
        fn sync(&mut self) -> io::Result<()> { Ok(()) }

        fn cut(&mut self, len: u64) -> io::Result<()> {
            self.data.lock().unwrap().truncate(len as usize);
            Ok(())
        }
    }

    struct Counting {
        data: Arc<Mutex<Vec<u8>>>,
        writes: Arc<AtomicUsize>,
    }

    impl Write for Counting {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            self.writes.fetch_add(1, Ordering::Relaxed);
            self.data.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }

    impl Store for Counting {
        fn sync(&mut self) -> io::Result<()> { Ok(()) }

        fn cut(&mut self, len: u64) -> io::Result<()> {
            self.data.lock().unwrap().truncate(len as usize);
            Ok(())
        }
    }

    #[test]
    fn an_endless_ts_cut_in_a_packet_goes_on_in_the_same_file_without_the_half_one() {
        let pkts: Vec<Vec<u8>> = (0..100).map(|i| packet(1, i)).collect();
        let first = [pkts[..50].concat(), pkts[50][..100].to_vec()].concat();
        let second = pkts[50..100].concat();
        let want = pkts.concat();
        let first = Arc::new(first);
        let second = Arc::new(second);
        let base = server(move |path, n, stream| {
            if path != "/live.ts" {
                reply(stream, 404, "text/plain", b"");
                return;
            }
            if n == 0 {
                stream_head(stream, "video/mp2t");
                let _ = stream.write_all(&first);
            } else if n == 1 {
                stream_head(stream, "video/mp2t");
                let _ = stream.write_all(&second);
            } else {
                reply(stream, 403, "text/plain", b"");
            }
        });
        let dir = temp("ts");
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let cap = start(&format!("{base}/live.ts"), &[], &dir, "chan", move || s.load(Ordering::Relaxed), |_| {});
        let file = dir.join("chan.ts");
        until("both connections were recorded", || std::fs::metadata(&file).map(|m| m.len() >= want.len() as u64).unwrap_or(false));
        cap.stop();
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Asked);
        assert_eq!(paths, vec![file]);
        assert_eq!(bytes, want.len() as u64);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), want);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hls_sliding_window_repeats_are_each_appended_once_in_order() {
        let segs: Vec<Vec<u8>> = (0..5).map(|i| [packet(2, i * 2), packet(2, i * 2 + 1)].concat()).collect();
        let want = segs.concat();
        let segs = Arc::new(segs);
        let lists = Arc::new(AtomicUsize::new(0));
        let base = server({
            let segs = segs.clone();
            let lists = lists.clone();
            move |path, _, stream| {
                if path == "/live.m3u8" {
                    let n = lists.fetch_add(1, Ordering::Relaxed);
                    let (seq, ids): (u64, &[u64]) = match n {
                        0 => (10, &[10, 11, 12]),
                        1 => (11, &[11, 12, 13]),
                        _ => (12, &[12, 13, 14]),
                    };
                    let mut text = format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{seq}\n");
                    for id in ids {
                        text.push_str(&format!("#EXTINF:1.0,\nseg{id}.ts\n"));
                    }
                    reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
                } else if let Some(id) = path.strip_prefix("/seg").and_then(|p| p.strip_suffix(".ts")).and_then(|p| p.parse::<usize>().ok()) {
                    if id >= 10 && id < 15 {
                        reply(stream, 200, "video/mp2t", &segs[id - 10]);
                    } else {
                        reply(stream, 404, "text/plain", b"");
                    }
                } else {
                    reply(stream, 404, "text/plain", b"");
                }
            }
        });
        let dir = temp("hls");
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let cap = start(&format!("{base}/live.m3u8"), &[], &dir, "show", move || s.load(Ordering::Relaxed), |_| {});
        let file = dir.join("show.ts");
        until("all five segments arrived", || std::fs::metadata(&file).map(|m| m.len() >= want.len() as u64).unwrap_or(false));
        cap.stop();
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Asked);
        assert_eq!(bytes, want.len() as u64);
        assert!(lists.load(Ordering::Relaxed) >= 3);
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].extension().and_then(|e| e.to_str()), Some("ts"));
        assert_eq!(std::fs::read(&paths[0]).unwrap(), want);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&((payload.len() + 8) as u32).to_be_bytes());
        b.extend_from_slice(kind);
        b.extend_from_slice(payload);
        b
    }

    fn init_box(tag: u8) -> Vec<u8> {
        [bx(b"ftyp", &[b'i', b's', b'o', b'm', tag]), bx(b"moov", &[tag; 9])].concat()
    }

    fn frag(id: u8) -> Vec<u8> {
        [bx(b"moof", &[id; 6]), bx(b"mdat", &[id; 22])].concat()
    }

    #[test]
    fn fmp4_writes_its_init_once_and_then_each_segment() {
        let init = init_box(0);
        let segs: Vec<Vec<u8>> = (0..3).map(frag).collect();
        let want = [init.clone(), segs.concat()].concat();
        let init = Arc::new(init);
        let segs = Arc::new(segs);
        let init_got = Arc::new(AtomicUsize::new(0));
        let lists = Arc::new(AtomicUsize::new(0));
        let base = server({
            let init = init.clone();
            let segs = segs.clone();
            let init_got = init_got.clone();
            let lists = lists.clone();
            move |path, _, stream| {
                if path == "/live.m3u8" {
                    let n = lists.fetch_add(1, Ordering::Relaxed);
                    let (seq, ids): (u64, &[u64]) = if n == 0 { (0, &[0, 1]) } else { (1, &[1, 2]) };
                    let mut text = format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{seq}\n#EXT-X-MAP:URI=\"init.mp4\"\n");
                    for id in ids {
                        text.push_str(&format!("#EXTINF:1.0,\ns{id}.m4s\n"));
                    }
                    reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
                } else if path == "/init.mp4" {
                    init_got.fetch_add(1, Ordering::Relaxed);
                    reply(stream, 200, "video/mp4", &init);
                } else if let Some(id) = path.strip_prefix("/s").and_then(|p| p.strip_suffix(".m4s")).and_then(|p| p.parse::<usize>().ok()) {
                    if let Some(seg) = segs.get(id) {
                        reply(stream, 200, "video/iso.segment", seg);
                    } else {
                        reply(stream, 404, "text/plain", b"");
                    }
                } else {
                    reply(stream, 404, "text/plain", b"");
                }
            }
        });
        let dir = temp("fmp4");
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let cap = start(&format!("{base}/live.m3u8"), &[], &dir, "film", move || s.load(Ordering::Relaxed), |_| {});
        let file = dir.join("film.mp4");
        until("init and all segments arrived", || std::fs::metadata(&file).map(|m| m.len() >= want.len() as u64).unwrap_or(false));
        cap.stop();
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Asked);
        assert_eq!(bytes, want.len() as u64);
        assert_eq!(paths, vec![file]);
        assert_eq!(init_got.load(Ordering::Relaxed), 1);
        assert!(lists.load(Ordering::Relaxed) >= 2);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), want);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_busy_provider_before_anything_is_recorded_refuses_at_once() {
        let asked = Arc::new(AtomicUsize::new(0));
        let base = server({
            let asked = asked.clone();
            move |_, _, stream| {
                asked.fetch_add(1, Ordering::Relaxed);
                reply(stream, 403, "text/plain", b"busy");
            }
        });
        let dir = temp("refused");
        let cap = start(&format!("{base}/live.m3u8"), &[], &dir, "none", || false, |_| {});
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Refused(403));
        assert_eq!(bytes, 0);
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        assert_eq!(paths, vec![dir.join("none.ts")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_busy_provider_after_some_was_recorded_is_tried_again_and_keeps_the_file() {
        let pkts: Vec<Vec<u8>> = (0..10).map(|i| packet(4, i)).collect();
        let body = Arc::new(pkts.concat());
        let want = body.as_ref().clone();
        let asked = Arc::new(AtomicUsize::new(0));
        let base = server({
            let body = body.clone();
            let asked = asked.clone();
            move |_, n, stream| {
                asked.fetch_add(1, Ordering::Relaxed);
                if n == 0 {
                    stream_head(stream, "video/mp2t");
                    let _ = stream.write_all(&body);
                } else {
                    reply(stream, 403, "text/plain", b"busy");
                }
            }
        });
        let dir = temp("busy-later");
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let cap = start(&format!("{base}/live.ts"), &[], &dir, "chan", move || s.load(Ordering::Relaxed), |_| {});
        until("the second try happened", || asked.load(Ordering::Relaxed) >= 2);
        cap.stop();
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Asked);
        assert_eq!(bytes, want.len() as u64);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), want);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_full_disk_ends_full_and_keeps_only_whole_packets() {
        let pkts: Vec<Vec<u8>> = (0..20).map(|i| packet(5, i)).collect();
        let body = Arc::new(pkts.concat());
        let want = pkts[..3].concat();
        let base = server(move |_, _, stream| {
            stream_head(stream, "video/mp2t");
            let _ = stream.write_all(&body);
        });
        let dir = temp("full");
        let data = Arc::new(Mutex::new(Vec::new()));
        let cap = start_with(
            &format!("{base}/live.ts"),
            &[],
            &dir,
            "small",
            || false,
            |_| {},
            {
                let data = data.clone();
                move |_| -> io::Result<Box<dyn Store>> { Ok(Box::new(Limited { data: data.clone(), cap: 3 * 188 })) }
            },
        );
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Full);
        assert_eq!(paths, vec![dir.join("small.ts")]);
        assert_eq!(bytes, 3 * 188);
        assert_eq!(data.lock().unwrap().as_slice(), want.as_slice());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mending_a_ts_cut_anywhere_in_its_last_two_packets_keeps_whole_packets_that_start_with_0x47() {
        let dir = temp("mend-ts");
        let mut orig = Vec::new();
        for i in 0..5u8 {
            let mut p = vec![0x11u8; 188];
            p[0] = 0x47;
            p[1] = i;
            orig.extend_from_slice(&p);
        }
        let path = dir.join("cut.ts");
        let base = orig.len() - 2 * 188;
        for cut in base..=orig.len() {
            std::fs::write(&path, &orig[..cut]).unwrap();
            let want = (cut / 188 * 188) as u64;
            assert_eq!(mend(&path).unwrap(), want, "cut at {cut}");
            assert_eq!(std::fs::metadata(&path).unwrap().len(), want);
            assert_eq!(&std::fs::read(&path).unwrap()[..], &orig[..want as usize]);
        }
        std::fs::write(&path, [orig.as_slice(), &[1, 2, 3]].concat()).unwrap();
        assert_eq!(mend(&path).unwrap(), orig.len() as u64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mending_an_mp4_keeps_boxes_only_through_the_last_whole_moof_mdat_pair() {
        let dir = temp("mend-mp4");
        let path = dir.join("cut.mp4");
        let bx = |kind: &[u8; 4], payload: &[u8]| {
            let mut b = Vec::new();
            b.extend_from_slice(&((payload.len() + 8) as u32).to_be_bytes());
            b.extend_from_slice(kind);
            b.extend_from_slice(payload);
            b
        };
        let init = [bx(b"ftyp", b"isom"), bx(b"moov", b"m")].concat();
        let pair = [bx(b"moof", b"mf"), bx(b"mdat", b"data")].concat();
        let good = [init.as_slice(), pair.as_slice()].concat();
        let trailing = [bx(b"moof", b"next"), bx(b"mdat", b"x")].concat();
        let data = [good.as_slice(), &trailing[..trailing.len() - 1]].concat();
        std::fs::write(&path, &data).unwrap();
        assert_eq!(mend(&path).unwrap(), good.len() as u64);
        assert_eq!(std::fs::read(&path).unwrap(), good);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_are_safe_on_every_platform_and_never_long_or_empty() {
        let bad = "<>:\"/\\|?*";
        let mut title = String::from("A");
        title.extend(bad.chars());
        title.push_str(&(0u8..32).map(char::from).collect::<String>());
        title.push_str("B");
        for name in [
            name(&title, Some("S01E02: x"), "BBC/One", "2026-12-31 20:00"),
            name("CON", None, "", ""),
            name("com1.x", Some("prn"), "AUX", "NUL"),
            name("🎬🔥", None, "Channel 📺", "now"),
            name(&"a".repeat(300), Some(&"b".repeat(300)), &"c".repeat(300), &"d".repeat(300)),
            name("", None, "", ""),
            name("...", None, "///", ":***"),
        ] {
            assert!(!name.is_empty());
            assert!(name.chars().count() <= 120, "{name:?}");
            assert!(name.len() <= 255);
            assert!(!name.chars().any(|c| bad.contains(c) || c.is_control()), "{name:?}");
            assert!(!name.ends_with('.') && !name.ends_with(' '), "{name:?}");
            assert!(!name.eq_ignore_ascii_case("CON"), "{name:?}");
        }
        assert!(name("CON", None, "", "").starts_with('_'));
        assert!(name("🎬🔥", None, "", "").contains("🎬"));
        assert!(name(&"a".repeat(300), None, "", "").chars().count() <= 120);
    }

    #[test]
    fn following_reads_on_while_another_thread_writes() {
        let dir = temp("follow");
        let path = dir.join("live.ts");
        let chunks: Vec<Vec<u8>> = (0..8).map(|i| [packet(6, i * 2), packet(6, i * 2 + 1)].concat()).collect();
        std::fs::write(&path, &chunks[0]).unwrap();
        let all = chunks.concat();
        let going = Arc::new(AtomicBool::new(true));
        let mut follow = follow(&path, Some(0), going.clone()).unwrap();
        let writer = {
            let path = path.clone();
            let going = going.clone();
            let chunks = chunks.clone();
            std::thread::spawn(move || {
                for chunk in &chunks[1..] {
                    std::thread::sleep(Duration::from_millis(15));
                    let mut file = OpenOptions::new().append(true).open(&path).unwrap();
                    file.write_all(chunk).unwrap();
                }
                going.store(false, Ordering::Release);
            })
        };
        let mut got = Vec::new();
        follow.read_to_end(&mut got).unwrap();
        writer.join().unwrap();
        assert_eq!(got, all);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn following_without_a_start_begins_about_four_megabytes_back_on_a_packet_edge() {
        let dir = temp("follow-tail");
        let path = dir.join("live.ts");
        let packets = 23000usize;
        let mut data = vec![0u8; packets * 188];
        for i in 0..packets {
            data[i * 188] = 0x47;
            data[i * 188 + 1] = i as u8;
        }
        std::fs::write(&path, &data).unwrap();
        let going = Arc::new(AtomicBool::new(false));
        let mut follow = follow(&path, None, going).unwrap();
        let mut got = Vec::new();
        follow.read_to_end(&mut got).unwrap();
        let start = (data.len() - (4 << 20)) / 188 * 188;
        assert_eq!(start % 188, 0);
        assert_eq!(got, data[start..].to_vec());
        assert!(got.len() <= (4 << 20) + 188 && got.len() >= 4 << 20);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_status_after_some_data_is_tried_again_and_never_ends_the_recording() {
        let body = Arc::new((0..6).flat_map(|i| packet(11, i)).collect::<Vec<u8>>());
        let want = body.as_ref().clone();
        let statuses = [404u16, 500, 410, 503, 502, 504];
        let asked = Arc::new(AtomicUsize::new(0));
        let base = server({
            let body = body.clone();
            let asked = asked.clone();
            move |_, n, stream| {
                asked.fetch_add(1, Ordering::Relaxed);
                if n == 0 {
                    stream_head(stream, "video/mp2t");
                    let _ = stream.write_all(&body);
                } else {
                    reply(stream, statuses[(n - 1) % statuses.len()], "text/plain", b"no");
                }
            }
        });
        let dir = temp("status-after");
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let cap = start(&format!("{base}/live.ts"), &[], &dir, "chan", move || s.load(Ordering::Relaxed), |_| {});
        until("two statuses after the data were tried", || asked.load(Ordering::Relaxed) >= 3);
        cap.stop();
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Asked);
        assert_eq!(bytes, want.len() as u64);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), want);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn server_errors_before_anything_is_recorded_are_tried_again() {
        let pkts: Vec<Vec<u8>> = (0..5).map(|i| packet(12, i)).collect();
        let body = Arc::new(pkts.concat());
        let want = body.as_ref().clone();
        let asked = Arc::new(AtomicUsize::new(0));
        let base = server({
            let body = body.clone();
            let asked = asked.clone();
            move |_, n, stream| {
                asked.fetch_add(1, Ordering::Relaxed);
                match n {
                    0 => reply(stream, 500, "text/plain", b"later"),
                    1 => reply(stream, 503, "text/plain", b"later"),
                    _ => {
                        stream_head(stream, "video/mp2t");
                        let _ = stream.write_all(&body);
                    }
                }
            }
        });
        let dir = temp("errors-before");
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let cap = start(&format!("{base}/live.ts"), &[], &dir, "chan", move || s.load(Ordering::Relaxed), |_| {});
        let file = dir.join("chan.ts");
        until("the third try recorded it", || std::fs::metadata(&file).map(|m| m.len() >= want.len() as u64).unwrap_or(false));
        cap.stop();
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Asked);
        assert_eq!(bytes, want.len() as u64);
        assert!(asked.load(Ordering::Relaxed) >= 3);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), want);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_source_is_tried_three_times_before_giving_up() {
        let asked = Arc::new(AtomicUsize::new(0));
        let base = server({
            let asked = asked.clone();
            move |_, _, stream| {
                asked.fetch_add(1, Ordering::Relaxed);
                reply(stream, 404, "text/plain", b"gone");
            }
        });
        let dir = temp("missing");
        let cap = start(&format!("{base}/live.m3u8"), &[], &dir, "gone", || false, |_| {});
        let (end, paths, bytes) = cap.wait();
        assert!(matches!(end, End::Lost(_)), "{end:?}");
        assert_eq!(asked.load(Ordering::Relaxed), 3);
        assert_eq!(bytes, 0);
        assert_eq!(paths, vec![dir.join("gone.ts")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The token address answers `expired` once two parts were taken; the first address hands out a new one.
    fn token_playlist_case(page: bool) {
        let tokens = Arc::new(AtomicUsize::new(0));
        let parts = Arc::new(AtomicUsize::new(0));
        let requested = Arc::new(Mutex::new(Vec::new()));
        let base = server({
            let tokens = tokens.clone();
            let parts = parts.clone();
            let requested = requested.clone();
            move |path, _, stream| {
                let (route, query) = path.split_once('?').unwrap_or((path, ""));
                if route == "/start.m3u8" {
                    let token = tokens.fetch_add(1, Ordering::Relaxed) + 1;
                    let text = format!("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\n/v.m3u8?t={token}\n");
                    reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
                } else if route == "/v.m3u8" {
                    let token: usize = query.strip_prefix("t=").and_then(|s| s.parse().ok()).unwrap_or(0);
                    if token == 1 && parts.load(Ordering::Relaxed) >= 2 {
                        if page {
                            reply(stream, 200, "text/html", b"<html>please sign in</html>");
                        } else {
                            reply(stream, 403, "text/plain", b"expired");
                        }
                    } else {
                        let (seq, ids): (u64, &[u8]) = if token == 1 { (10, &[10, 11]) } else { (11, &[11, 12, 13]) };
                        let mut text = format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{seq}\n");
                        for id in ids {
                            text.push_str(&format!("#EXTINF:1.0,\nseg{id}.ts\n"));
                        }
                        reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
                    }
                } else if let Some(id) = route.strip_prefix("/seg").and_then(|p| p.strip_suffix(".ts")).and_then(|p| p.parse::<u8>().ok()) {
                    parts.fetch_add(1, Ordering::Relaxed);
                    requested.lock().unwrap().push(id);
                    reply(stream, 200, "video/mp2t", &packet(13, id as usize));
                } else {
                    reply(stream, 404, "text/plain", b"");
                }
            }
        });
        let dir = temp("token-playlist");
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let cap = start(&format!("{base}/start.m3u8"), &[], &dir, "live", move || s.load(Ordering::Relaxed), |_| {});
        let want: Vec<u8> = [10u8, 11, 12, 13].into_iter().flat_map(|id| packet(13, id as usize)).collect();
        let file = dir.join("live.ts");
        until("the four parts were recorded", || std::fs::metadata(&file).map(|m| m.len() >= want.len() as u64).unwrap_or(false));
        cap.stop();
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Asked);
        assert_eq!(bytes, want.len() as u64);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), want);
        assert_eq!(*requested.lock().unwrap(), vec![10, 11, 12, 13]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_token_playlist_that_expires_after_two_parts_is_replaced_from_the_first_address() {
        token_playlist_case(false);
    }

    #[test]
    fn a_token_playlist_that_turns_into_a_200_page_is_replaced_from_the_first_address_too() {
        token_playlist_case(true);
    }

    #[test]
    fn three_part_failures_send_the_recorder_back_to_the_first_address() {
        let tokens = Arc::new(AtomicUsize::new(0));
        let made = Arc::new(Mutex::new(Vec::new()));
        let base = server({
            let tokens = tokens.clone();
            let made = made.clone();
            move |path, _, stream| {
                let (route, query) = path.split_once('?').unwrap_or((path, ""));
                if route == "/start.m3u8" {
                    let token = tokens.fetch_add(1, Ordering::Relaxed) + 1;
                    let text = format!("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\n/v.m3u8?t={token}\n");
                    reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
                } else if route == "/v.m3u8" {
                    let token: usize = query.strip_prefix("t=").and_then(|s| s.parse().ok()).unwrap_or(0);
                    let (seq, ids): (u64, &[u8]) = if token == 1 { (10, &[10, 11, 12]) } else { (12, &[12]) };
                    let mut text = format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{seq}\n");
                    for id in ids {
                        text.push_str(&format!("#EXTINF:1.0,\nseg{id}.ts?t={token}\n"));
                    }
                    reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
                } else if let Some(id) = route.strip_prefix("/seg").and_then(|p| p.strip_suffix(".ts")).and_then(|p| p.parse::<u8>().ok()) {
                    let token: usize = query.strip_prefix("t=").and_then(|s| s.parse().ok()).unwrap_or(0);
                    if token == 1 && id >= 12 {
                        reply(stream, 403, "text/plain", b"expired");
                    } else {
                        made.lock().unwrap().push(id);
                        reply(stream, 200, "video/mp2t", &packet(14, id as usize));
                    }
                } else {
                    reply(stream, 404, "text/plain", b"");
                }
            }
        });
        let dir = temp("token-parts");
        let cap = start(&format!("{base}/start.m3u8"), &[], &dir, "live", || false, |_| {});
        let file = dir.join("live.ts");
        let want: Vec<u8> = [10u8, 11, 12].into_iter().flat_map(|id| packet(14, id as usize)).collect();
        until("the third part arrived on a fresh token", || std::fs::metadata(&file).map(|m| m.len() >= want.len() as u64).unwrap_or(false));
        cap.stop();
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Asked);
        assert_eq!(bytes, want.len() as u64);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), want);
        assert_eq!(*made.lock().unwrap(), vec![10, 11, 12]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_part_that_left_the_window_is_retried_once_and_then_skipped() {
        let gone_asks = Arc::new(AtomicUsize::new(0));
        let base = server({
            let gone_asks = gone_asks.clone();
            move |path, _, stream| {
                if path == "/live.m3u8" {
                    let text = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:10\n#EXTINF:1.0,\nseg10.ts\n#EXTINF:1.0,\nseg11.ts\n#EXTINF:1.0,\nseg12.ts\n";
                    reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
                } else if path == "/seg10.ts" {
                    gone_asks.fetch_add(1, Ordering::Relaxed);
                    reply(stream, 404, "text/plain", b"gone");
                } else if let Some(id) = path.strip_prefix("/seg").and_then(|p| p.strip_suffix(".ts")).and_then(|p| p.parse::<usize>().ok()) {
                    reply(stream, 200, "video/mp2t", &packet(15, id));
                } else {
                    reply(stream, 404, "text/plain", b"");
                }
            }
        });
        let dir = temp("missing-part");
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let cap = start(&format!("{base}/live.m3u8"), &[], &dir, "live", move || s.load(Ordering::Relaxed), |_| {});
        let want = [packet(15, 11), packet(15, 12)].concat();
        let file = dir.join("live.ts");
        until("the next two parts were taken", || std::fs::metadata(&file).map(|m| m.len() >= want.len() as u64).unwrap_or(false));
        cap.stop();
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Asked);
        assert_eq!(bytes, want.len() as u64);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), want);
        assert_eq!(gone_asks.load(Ordering::Relaxed), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_media_sequence_that_starts_over_is_noticed_but_a_small_stale_gap_is_not() {
        let polls = Arc::new(AtomicUsize::new(0));
        let made = Arc::new(Mutex::new(Vec::new()));
        let base = server({
            let polls = polls.clone();
            let made = made.clone();
            move |path, _, stream| {
                if path == "/live.m3u8" {
                    let n = polls.fetch_add(1, Ordering::Relaxed);
                    let (seq, ids): (u64, &[u8]) = match n {
                        0 => (10, &[10, 11]),
                        1 => (11, &[11, 12]),
                        2 => (9, &[9, 10]),
                        3 => (11, &[11, 12]),
                        _ => (0, &[0, 1]),
                    };
                    let mut text = format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{seq}\n");
                    for id in ids {
                        text.push_str(&format!("#EXTINF:1.0,\nseg{id}.ts\n"));
                    }
                    reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
                } else if let Some(id) = path.strip_prefix("/seg").and_then(|p| p.strip_suffix(".ts")).and_then(|p| p.parse::<u8>().ok()) {
                    made.lock().unwrap().push(id);
                    reply(stream, 200, "video/mp2t", &packet(16, id as usize));
                } else {
                    reply(stream, 404, "text/plain", b"");
                }
            }
        });
        let dir = temp("seq-restart");
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let cap = start(&format!("{base}/live.m3u8"), &[], &dir, "live", move || s.load(Ordering::Relaxed), |_| {});
        let want: Vec<u8> = [10u8, 11, 12, 0, 1].into_iter().flat_map(|id| packet(16, id as usize)).collect();
        let file = dir.join("live.ts");
        until("the restarted sequence was recorded too", || std::fs::metadata(&file).map(|m| m.len() >= want.len() as u64).unwrap_or(false));
        cap.stop();
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Asked);
        assert_eq!(bytes, want.len() as u64);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), want);
        assert_eq!(*made.lock().unwrap(), vec![10, 11, 12, 0, 1]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_silent_line_keeps_its_connection_and_stop_returns_without_waiting_for_the_read() {
        let first: Vec<u8> = (0..10).flat_map(|i| packet(17, i)).collect();
        let later: Vec<u8> = (10..15).flat_map(|i| packet(17, i)).collect();
        let all = [first.clone(), later.clone()].concat();
        let first = Arc::new(first);
        let later = Arc::new(later);
        let conns = Arc::new(AtomicUsize::new(0));
        let held = gate();
        let gave_up = Arc::new(AtomicBool::new(false));
        let base = server({
            let conns = conns.clone();
            let first = first.clone();
            let later = later.clone();
            let held = held.clone();
            let gave_up = gave_up.clone();
            move |_, n, stream| {
                conns.fetch_add(1, Ordering::Relaxed);
                if n == 0 {
                    stream_head(stream, "video/mp2t");
                    let _ = stream.write_all(&first);
                    std::thread::sleep(Duration::from_millis(2500));
                    let _ = stream.write_all(&later);
                    if !hold(&held, Duration::from_secs(10)) {
                        gave_up.store(true, Ordering::SeqCst);
                    }
                } else {
                    reply(stream, 403, "text/plain", b"no");
                }
            }
        });
        let dir = temp("silent");
        let cap = start(&format!("{base}/live.ts"), &[], &dir, "gap", || false, |_| {});
        let file = dir.join("gap.ts");
        until("the first ten packets", || std::fs::metadata(&file).map(|m| m.len() >= first.len() as u64).unwrap_or(false));
        until("the later packets on the same connection", || std::fs::metadata(&file).map(|m| m.len() >= all.len() as u64).unwrap_or(false));
        assert_eq!(conns.load(Ordering::Relaxed), 1, "the 2.5 s pause must not open another stream");
        let started = Instant::now();
        cap.stop();
        let (end, paths, bytes) = cap.wait();
        let took = started.elapsed();
        let waited_for_the_read = gave_up.load(Ordering::SeqCst);
        release(&held);
        assert!(!waited_for_the_read, "wait returned only after the server stopped holding the read");
        assert!(took < Duration::from_secs(5), "wait took {took:?}");
        assert_eq!(end, End::Asked);
        assert_eq!(bytes, all.len() as u64);
        assert_eq!(paths, vec![file.clone()]);
        assert_eq!(std::fs::read(&file).unwrap(), all);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(std::fs::metadata(&file).unwrap().len(), all.len() as u64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_megabyte_ts_feed_is_written_in_runs_of_packets() {
        let count = (1 << 20) / 188;
        let mut body = vec![0u8; count * 188];
        for i in 0..count {
            body[i * 188] = 0x47;
            body[i * 188 + 1] = i as u8;
        }
        let total = body.len();
        let body = Arc::new(body);
        let base = server(move |_, _, stream| {
            stream_head(stream, "video/mp2t");
            let _ = stream.write_all(&body);
        });
        let dir = temp("writes");
        let data = Arc::new(Mutex::new(Vec::new()));
        let writes = Arc::new(AtomicUsize::new(0));
        let cap = start_with(
            &format!("{base}/live.ts"),
            &[],
            &dir,
            "big",
            || false,
            |_| {},
            {
                let data = data.clone();
                let writes = writes.clone();
                move |_| -> io::Result<Box<dyn Store>> { Ok(Box::new(Counting { data: data.clone(), writes: writes.clone() })) }
            },
        );
        until("a megabyte arrived", || data.lock().unwrap().len() >= total);
        cap.stop();
        let (end, _paths, bytes) = cap.wait();
        assert_eq!(end, End::Asked);
        assert_eq!(bytes, total as u64);
        assert!(writes.load(Ordering::Relaxed) < 1000, "wrote in {} calls for {} packets", writes.load(Ordering::Relaxed), count);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_playlist_that_ends_is_a_finished_programme() {
        let base = server(|path, _, stream| {
            if path == "/clip.m3u8" {
                let text = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\nseg0.ts\n#EXTINF:1.0,\nseg1.ts\n#EXT-X-ENDLIST\n";
                reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
            } else if let Some(id) = path.strip_prefix("/seg").and_then(|p| p.strip_suffix(".ts")).and_then(|p| p.parse::<usize>().ok()) {
                reply(stream, 200, "video/mp2t", &packet(18, id));
            } else {
                reply(stream, 404, "text/plain", b"");
            }
        });
        let dir = temp("done");
        let cap = start(&format!("{base}/clip.m3u8"), &[], &dir, "clip", || false, |_| {});
        let want = [packet(18, 0), packet(18, 1)].concat();
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Done);
        assert_eq!(bytes, want.len() as u64);
        assert_eq!(paths, vec![dir.join("clip.ts")]);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), want);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_protected_channel_ends_without_writing_anything() {
        let segs = Arc::new(AtomicUsize::new(0));
        let base = server({
            let segs = segs.clone();
            move |path, _, stream| {
                if path == "/protected.m3u8" {
                    let text = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n#EXTINF:1.0,\nseg0.ts\n#EXT-X-ENDLIST\n";
                    reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
                } else if path == "/seg0.ts" {
                    segs.fetch_add(1, Ordering::Relaxed);
                    reply(stream, 200, "video/mp2t", &packet(19, 0));
                } else {
                    reply(stream, 404, "text/plain", b"");
                }
            }
        });
        let dir = temp("protected");
        let cap = start(&format!("{base}/protected.m3u8"), &[], &dir, "locked", || false, |_| {});
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Lost("This channel is protected and can't be recorded.".into()));
        assert_eq!(bytes, 0);
        assert_eq!(segs.load(Ordering::Relaxed), 0);
        assert_eq!(paths, vec![dir.join("locked.ts")]);
        assert!(!paths[0].exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_mp4_that_breaks_or_changes_its_init_starts_a_second_and_third_file() {
        let polls = Arc::new(AtomicUsize::new(0));
        let base = server({
            let polls = polls.clone();
            move |path, _, stream| {
                if path == "/film.m3u8" {
                    let n = polls.fetch_add(1, Ordering::Relaxed);
                    let text = match n {
                        0 => "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-MAP:URI=\"initA.mp4\"\n#EXTINF:1.0,\ns0.m4s\n",
                        1 => "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:1\n#EXT-X-MAP:URI=\"initA.mp4\"\n#EXTINF:1.0,\n#EXT-X-DISCONTINUITY\ns1.m4s\n",
                        _ => "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:2\n#EXT-X-MAP:URI=\"initB.mp4\"\n#EXTINF:1.0,\ns2.m4s\n",
                    };
                    reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
                } else if path == "/initA.mp4" {
                    reply(stream, 200, "video/mp4", &init_box(b'A'));
                } else if path == "/initB.mp4" {
                    reply(stream, 200, "video/mp4", &init_box(b'B'));
                } else if let Some(id) = path.strip_prefix("/s").and_then(|p| p.strip_suffix(".m4s")).and_then(|p| p.parse::<u8>().ok()) {
                    reply(stream, 200, "video/iso.segment", &frag(id));
                } else {
                    reply(stream, 404, "text/plain", b"");
                }
            }
        });
        let dir = temp("rotate");
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let cap = start(&format!("{base}/film.m3u8"), &[], &dir, "film", move || s.load(Ordering::Relaxed), |_| {});
        let third = dir.join("film.3.mp4");
        let want_c = [init_box(b'B'), frag(2)].concat();
        until("the third file was written", || std::fs::metadata(&third).map(|m| m.len() >= want_c.len() as u64).unwrap_or(false));
        cap.stop();
        let (end, paths, bytes) = cap.wait();
        let (want_a, want_b) = ([init_box(b'A'), frag(0)].concat(), [init_box(b'A'), frag(1)].concat());
        assert_eq!(end, End::Asked);
        assert_eq!(paths, vec![dir.join("film.mp4"), dir.join("film.2.mp4"), dir.join("film.3.mp4")]);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), want_a);
        assert_eq!(std::fs::read(&paths[1]).unwrap(), want_b);
        assert_eq!(std::fs::read(&paths[2]).unwrap(), want_c);
        assert_eq!(bytes, (want_a.len() + want_b.len() + want_c.len()) as u64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct Probe {
        data: Arc<Mutex<Vec<u8>>>,
        syncs: Arc<Mutex<Vec<Instant>>>,
        sync_err: Option<io::ErrorKind>,
    }

    impl Write for Probe {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.data.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }

    impl Store for Probe {
        fn sync(&mut self) -> io::Result<()> {
            self.syncs.lock().unwrap().push(Instant::now());
            match self.sync_err {
                Some(kind) => Err(io::Error::new(kind, "no")),
                None => Ok(()),
            }
        }

        fn cut(&mut self, len: u64) -> io::Result<()> {
            self.data.lock().unwrap().truncate(len as usize);
            Ok(())
        }
    }

    fn probe_make(data: &Arc<Mutex<Vec<u8>>>, syncs: &Arc<Mutex<Vec<Instant>>>, sync_err: Option<io::ErrorKind>) -> impl FnMut(&Path) -> io::Result<Box<dyn Store>> + Send + 'static {
        let (data, syncs) = (data.clone(), syncs.clone());
        move |_: &Path| -> io::Result<Box<dyn Store>> { Ok(Box::new(Probe { data: data.clone(), syncs: syncs.clone(), sync_err })) }
    }

    fn list_text(seq: Option<u64>, map: Option<&str>, parts: &[&str], ended: bool) -> String {
        let mut text = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:1\n");
        if let Some(seq) = seq {
            text.push_str(&format!("#EXT-X-MEDIA-SEQUENCE:{seq}\n"));
        }
        if let Some(map) = map {
            text.push_str(&format!("#EXT-X-MAP:URI=\"{map}\"\n"));
        }
        for part in parts {
            text.push_str(&format!("#EXTINF:1.0,\n{part}\n"));
        }
        if ended {
            text.push_str("#EXT-X-ENDLIST\n");
        }
        text
    }

    #[test]
    fn the_callers_headers_go_only_to_the_first_host_even_through_a_redirect() {
        let seen_b = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_a = Arc::new(Mutex::new(Vec::<String>::new()));
        let b = server_head({
            let seen = seen_b.clone();
            move |head, path, _, stream| {
                seen.lock().unwrap().push(head.to_ascii_lowercase());
                match path {
                    "/seg0.ts" => reply(stream, 200, "video/mp2t", &packet(20, 0)),
                    "/seg1.ts" => reply(stream, 200, "video/mp2t", &packet(20, 1)),
                    _ => reply(stream, 404, "text/plain", b""),
                }
            }
        });
        let a = server_head({
            let seen = seen_a.clone();
            let b = b.clone();
            move |head, path, _, stream| {
                seen.lock().unwrap().push(head.to_ascii_lowercase());
                if path == "/live.m3u8" {
                    let far = format!("{b}/seg0.ts");
                    let text = list_text(Some(0), None, &[far.as_str(), "/jump"], true);
                    reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
                } else if path == "/jump" {
                    let _ = stream.write_all(format!("HTTP/1.1 302 Found\r\nLocation: {b}/seg1.ts\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
                } else {
                    reply(stream, 404, "text/plain", b"");
                }
            }
        });
        let dir = temp("hosts");
        let headers = vec![
            ("Authorization".to_string(), "Bearer topsecret".to_string()),
            ("Cookie".to_string(), "sid=1".to_string()),
            ("Referer".to_string(), "http://ref.example/".to_string()),
        ];
        let cap = start(&format!("{a}/live.m3u8"), &headers, &dir, "live", || false, |_| {});
        let (end, paths, _) = cap.wait();
        assert_eq!(end, End::Done);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), [packet(20, 0), packet(20, 1)].concat());
        let (a_saw, b_saw) = (seen_a.lock().unwrap().join("\n"), seen_b.lock().unwrap().clone());
        assert!(a_saw.contains("authorization: bearer topsecret") && a_saw.contains("cookie: sid=1"), "the first host gets the login");
        assert_eq!(b_saw.len(), 2);
        for head in &b_saw {
            assert!(!head.contains("authorization") && !head.contains("cookie") && !head.contains("topsecret"), "another host got the login");
            assert!(head.contains("referer: http://ref.example/") && head.contains("user-agent: jasktv"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_part_after_a_break_that_never_comes_is_skipped_and_the_new_file_is_begun_once() {
        let polls = Arc::new(AtomicUsize::new(0));
        let base = server({
            let polls = polls.clone();
            move |path, _, stream| {
                if path == "/film.m3u8" {
                    let text = if polls.fetch_add(1, Ordering::Relaxed) == 0 {
                        list_text(Some(0), Some("init.mp4"), &["s0.m4s"], false)
                    } else {
                        "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:1\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:1.0,\n#EXT-X-DISCONTINUITY\ns1.m4s\n#EXTINF:1.0,\ns2.m4s\n".to_string()
                    };
                    reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
                } else if path == "/init.mp4" {
                    reply(stream, 200, "video/mp4", &init_box(b'A'));
                } else if path == "/s0.m4s" {
                    reply(stream, 200, "video/iso.segment", &frag(0));
                } else if path == "/s2.m4s" {
                    reply(stream, 200, "video/iso.segment", &frag(2));
                } else {
                    reply(stream, 404, "text/plain", b"");
                }
            }
        });
        let dir = temp("break-gone");
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let cap = start(&format!("{base}/film.m3u8"), &[], &dir, "film", move || s.load(Ordering::Relaxed), |_| {});
        let want_b = [init_box(b'A'), frag(2)].concat();
        let second = dir.join("film.2.mp4");
        until("the part after the break was recorded", || std::fs::metadata(&second).map(|m| m.len() >= want_b.len() as u64).unwrap_or(false));
        std::thread::sleep(Duration::from_millis(500));
        cap.stop();
        let (end, paths, _) = cap.wait();
        assert_eq!(end, End::Asked);
        assert_eq!(paths, vec![dir.join("film.mp4"), second.clone()]);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), [init_box(b'A'), frag(0)].concat());
        assert_eq!(std::fs::read(&second).unwrap(), want_b);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "a retry opened another file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refresh_after_three_part_failures_does_not_start_the_backoff_over() {
        let base = server(|path, _, stream| {
            if path == "/live.m3u8" {
                reply(stream, 200, "application/vnd.apple.mpegurl", list_text(Some(0), None, &["seg0.ts", "seg1.ts"], false).as_bytes());
            } else if path == "/seg0.ts" {
                reply(stream, 200, "video/mp2t", &packet(25, 0));
            } else {
                reply(stream, 503, "text/plain", b"later");
            }
        });
        let dir = temp("backoff");
        let events = Arc::new(Mutex::new(Vec::<u32>::new()));
        let cap = start(&format!("{base}/live.m3u8"), &[], &dir, "live", || false, {
            let events = events.clone();
            move |p| {
                if let State::Again(n) = p.state {
                    events.lock().unwrap().push(n);
                }
            }
        });
        until("three retries", || events.lock().unwrap().len() >= 3);
        cap.stop();
        let _ = cap.wait();
        assert_eq!(events.lock().unwrap()[..3], [1, 2, 3]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_skipped_part_in_a_window_with_no_sequence_is_not_recorded_again() {
        let lists = Arc::new(AtomicUsize::new(0));
        let base = server({
            let lists = lists.clone();
            move |path, _, stream| match path {
                "/live.m3u8" => {
                    lists.fetch_add(1, Ordering::Relaxed);
                    reply(stream, 200, "application/vnd.apple.mpegurl", list_text(None, None, &["A.ts", "B.ts", "C.ts"], false).as_bytes());
                }
                "/A.ts" => reply(stream, 200, "video/mp2t", &packet(26, 0)),
                "/C.ts" => reply(stream, 200, "video/mp2t", &packet(26, 2)),
                _ => reply(stream, 404, "text/plain", b""),
            }
        });
        let dir = temp("no-seq-skip");
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let cap = start(&format!("{base}/live.m3u8"), &[], &dir, "live", move || s.load(Ordering::Relaxed), |_| {});
        until("many polls after the skip", || lists.load(Ordering::Relaxed) >= 7);
        cap.stop();
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Asked);
        assert_eq!(bytes, 2 * 188);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), [packet(26, 0), packet(26, 2)].concat());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A playlist of `n` parts that ends, with the parts in `gone` answering 410.
    fn clip_case(n: usize, gone: &'static [usize]) -> (End, u64, Vec<u8>) {
        let base = server(move |path, _, stream| {
            if path == "/clip.m3u8" {
                let names: Vec<String> = (0..n).map(|i| format!("seg{i}.ts")).collect();
                let refs: Vec<&str> = names.iter().map(String::as_str).collect();
                reply(stream, 200, "application/vnd.apple.mpegurl", list_text(Some(0), None, &refs, true).as_bytes());
            } else if let Some(id) = path.strip_prefix("/seg").and_then(|p| p.strip_suffix(".ts")).and_then(|p| p.parse::<usize>().ok()) {
                if gone.contains(&id) { reply(stream, 410, "text/plain", b"") } else { reply(stream, 200, "video/mp2t", &packet(27, id)) }
            } else {
                reply(stream, 404, "text/plain", b"");
            }
        });
        let dir = temp("clip");
        let cap = start(&format!("{base}/clip.m3u8"), &[], &dir, "clip", || false, |_| {});
        let (end, paths, bytes) = cap.wait();
        let content = std::fs::read(&paths[0]).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        (end, bytes, content)
    }

    #[test]
    fn a_finished_playlist_with_parts_missing_is_incomplete_and_one_with_nothing_written_is_not_done() {
        assert_eq!(clip_case(1, &[0]), (End::Incomplete(1), 0, Vec::new()));
        assert_eq!(clip_case(3, &[1]), (End::Incomplete(1), 2 * 188, [packet(27, 0), packet(27, 2)].concat()));
        assert_eq!(clip_case(2, &[]), (End::Done, 2 * 188, [packet(27, 0), packet(27, 1)].concat()));
    }

    /// One TS resource of two packets and one fMP4 resource, each used by two entries that differ only in their byte
    /// range; the server honours Range with a 206 or ignores it and sends the whole.
    fn ranged_case(honour: bool) {
        let res = [packet(28, 0), packet(28, 1)].concat();
        let init = init_box(b'R');
        let all = [init.clone(), frag(7)].concat();
        let (il, fl) = (init.len(), frag(7).len());
        let base = server_head({
            let (res, all) = (res.clone(), all.clone());
            move |head, path, _, stream| {
                let lower = head.to_ascii_lowercase();
                let range = lower.lines().find_map(|l| l.strip_prefix("range: bytes=")).and_then(|r| {
                    let (a, b) = r.split_once('-')?;
                    Some((a.trim().parse::<usize>().ok()?, b.trim().parse::<usize>().ok()?))
                });
                let body = match path {
                    "/big.ts" => &res,
                    "/all.mp4" => &all,
                    "/ts.m3u8" => {
                        let text = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\n#EXT-X-BYTERANGE:188@0\nbig.ts\n#EXTINF:1.0,\n#EXT-X-BYTERANGE:188\nbig.ts\n#EXT-X-ENDLIST\n";
                        return reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
                    }
                    "/mp4.m3u8" => {
                        let text = format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-MAP:URI=\"all.mp4\",BYTERANGE=\"{il}@0\"\n#EXTINF:1.0,\n#EXT-X-BYTERANGE:{fl}@{il}\nall.mp4\n#EXT-X-ENDLIST\n");
                        return reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
                    }
                    _ => return reply(stream, 404, "text/plain", b""),
                };
                match range {
                    Some((a, b)) if honour => reply(stream, 206, "application/octet-stream", &body[a..=b]),
                    _ => reply(stream, 200, "application/octet-stream", body),
                }
            }
        });
        for (list, name, want) in [("ts.m3u8", "ranged-ts", res.clone()), ("mp4.m3u8", "ranged-mp4", all.clone())] {
            let dir = temp(name);
            let cap = start(&format!("{base}/{list}"), &[], &dir, name, || false, |_| {});
            let (end, paths, bytes) = cap.wait();
            assert_eq!(end, End::Done, "{list} honour={honour}");
            assert_eq!(bytes, want.len() as u64, "{list} honour={honour}");
            assert_eq!(std::fs::read(&paths[0]).unwrap(), want, "{list} honour={honour}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn byte_ranges_are_asked_for_and_a_whole_answer_is_cut_to_them() {
        ranged_case(true);
        ranged_case(false);
    }

    #[test]
    fn a_part_that_is_cut_or_a_page_is_never_kept_and_the_packet_grid_holds() {
        let page_sent = Arc::new(AtomicUsize::new(0));
        let base = server({
            let page_sent = page_sent.clone();
            move |path, _, stream| match path {
                "/c.m3u8" => reply(stream, 200, "application/vnd.apple.mpegurl", list_text(Some(0), None, &["s0.ts", "s1.ts", "s2.ts"], true).as_bytes()),
                "/s0.ts" => {
                    // No length, closed after a packet and a piece of the next.
                    stream_head(stream, "video/mp2t");
                    let _ = stream.write_all(&[packet(29, 0), packet(29, 9)[..50].to_vec()].concat());
                }
                "/s1.ts" => {
                    if page_sent.fetch_add(1, Ordering::Relaxed) == 0 {
                        reply(stream, 200, "text/html", b"<html>busy</html>");
                    } else {
                        reply(stream, 200, "video/mp2t", &packet(29, 1));
                    }
                }
                "/s2.ts" => reply(stream, 200, "video/mp2t", &packet(29, 2)),
                _ => reply(stream, 404, "text/plain", b""),
            }
        });
        let dir = temp("grid");
        let cap = start(&format!("{base}/c.m3u8"), &[], &dir, "live", || false, |_| {});
        let (end, paths, bytes) = cap.wait();
        let want: Vec<u8> = (0..3).flat_map(|i| packet(29, i)).collect();
        assert_eq!(end, End::Done);
        assert_eq!(bytes, want.len() as u64);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), want);
        assert_eq!(page_sent.load(Ordering::Relaxed), 2);
        assert_eq!(mend(&paths[0]).unwrap(), want.len() as u64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_mp4_part_that_is_a_page_is_never_written() {
        let sent = Arc::new(AtomicUsize::new(0));
        let base = server({
            let sent = sent.clone();
            move |path, _, stream| match path {
                "/m.m3u8" => reply(stream, 200, "application/vnd.apple.mpegurl", list_text(Some(0), Some("init.mp4"), &["s0.m4s"], true).as_bytes()),
                "/init.mp4" => reply(stream, 200, "video/mp4", &init_box(b'P')),
                "/s0.m4s" => {
                    if sent.fetch_add(1, Ordering::Relaxed) == 0 {
                        reply(stream, 200, "text/html", b"<html>sign in again, please</html>");
                    } else {
                        reply(stream, 200, "video/iso.segment", &frag(0));
                    }
                }
                _ => reply(stream, 404, "text/plain", b""),
            }
        });
        let dir = temp("mp4-page");
        let cap = start(&format!("{base}/m.m3u8"), &[], &dir, "film", || false, |_| {});
        let (end, paths, _) = cap.wait();
        assert_eq!(end, End::Done);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), [init_box(b'P'), frag(0)].concat());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_taken_name_gets_a_number_and_the_old_file_is_left_alone() {
        let body = Arc::new((0..5).flat_map(|i| packet(30, i)).collect::<Vec<u8>>());
        let want = body.as_ref().clone();
        let base = server(move |_, n, stream| {
            if n == 0 {
                stream_head(stream, "video/mp2t");
                let _ = stream.write_all(&body);
            } else {
                reply(stream, 403, "text/plain", b"");
            }
        });
        let dir = temp("taken");
        std::fs::write(dir.join("chan.ts"), b"keep").unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let cap = start(&format!("{base}/live.ts"), &[], &dir, "chan", move || s.load(Ordering::Relaxed), |_| {});
        let file = dir.join("chan (2).ts");
        until("the new file was written", || std::fs::metadata(&file).map(|m| m.len() >= want.len() as u64).unwrap_or(false));
        cap.stop();
        let (_, paths, _) = cap.wait();
        assert_eq!(paths, vec![file.clone()]);
        assert_eq!(std::fs::read(&file).unwrap(), want);
        assert_eq!(std::fs::read(dir.join("chan.ts")).unwrap(), b"keep");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rotated_file_whose_name_is_taken_gets_a_number_too() {
        let dir = temp("taken-rotate");
        for f in ["film.mp4", "film (2).2.mp4"] {
            std::fs::write(dir.join(f), b"keep").unwrap();
        }
        let shared = Shared::new(dir.join("film.mp4"));
        let make: Make = Box::new(|p: &Path| open_file(p));
        let mut out = Out::new(&dir, "film", make, Box::new(|_: &Path| {}), shared.clone());
        assert!(out.open("mp4").is_ok());
        assert!(out.write_units(b"abc", 3, true).is_ok());
        assert!(out.rotate("mp4").is_ok());
        assert_eq!(lock(&shared.state).paths, vec![dir.join("film (2).mp4"), dir.join("film (3).2.mp4")]);
        for f in ["film.mp4", "film (2).2.mp4"] {
            assert_eq!(std::fs::read(dir.join(f)).unwrap(), b"keep");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_disk_is_synced_every_five_seconds_although_nothing_arrives() {
        let held = gate();
        let sent = Arc::new(Mutex::new(None::<Instant>));
        let gave_up = Arc::new(AtomicBool::new(false));
        let base = server({
            let held = held.clone();
            let sent = sent.clone();
            let gave_up = gave_up.clone();
            move |_, _, stream| {
                stream_head(stream, "video/mp2t");
                let _ = stream.write_all(&packet(31, 0));
                *sent.lock().unwrap() = Some(Instant::now());
                if !hold(&held, Duration::from_secs(20)) {
                    gave_up.store(true, Ordering::SeqCst);
                }
            }
        });
        let dir = temp("clock");
        let (data, syncs) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let cap = start_with(&format!("{base}/live.ts"), &[], &dir, "quiet", || false, |_| {}, probe_make(&data, &syncs, None));
        until("the packet", || data.lock().unwrap().len() >= 188 && sent.lock().unwrap().is_some());
        let from = sent.lock().unwrap().unwrap();
        until("a sync during the silence", || !syncs.lock().unwrap().is_empty());
        let first = syncs.lock().unwrap()[0].saturating_duration_since(from);
        let stop_happened = gave_up.load(Ordering::SeqCst);
        cap.stop();
        let _ = cap.wait();
        release(&held);
        assert!(!stop_happened, "the packet only synced when the server stopped holding the line");
        assert!(first >= Duration::from_secs(3) && first <= Duration::from_secs(8), "first sync after {first:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn waiting_for_a_recording_rests_until_it_ends_instead_of_waking_every_fifty_milliseconds() {
        let held = gate();
        let base = server({
            let held = held.clone();
            move |_, _, stream| {
                stream_head(stream, "video/mp2t");
                let _ = stream.write_all(&packet(36, 0));
                let _ = hold(&held, Duration::from_secs(20));
            }
        });
        let dir = temp("wait-wakes");
        let (data, syncs) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let cap = start_with(&format!("{base}/live.ts"), &[], &dir, "quiet", || false, |_| {}, probe_make(&data, &syncs, None));
        let shared = cap.shared.clone();
        let waiter = std::thread::spawn(move || cap.wait());
        until("the packet", || data.lock().unwrap().len() >= 188);
        let before = shared.wait_wakes.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(500));
        let after = shared.wait_wakes.load(Ordering::Relaxed);
        let woke = after - before;
        assert!(woke <= 1, "wait woke {woke} times in 500 ms of quiet");
        shared.stop.store(true, Ordering::SeqCst);
        shared.wake.notify_all();
        shared.done_cv.notify_all();
        let (end, _paths, _bytes) = waiter.join().unwrap();
        release(&held);
        assert_eq!(end, End::Asked);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_sync_thread_rests_between_syncs_instead_of_waking_every_two_hundred_milliseconds() {
        let held = gate();
        let base = server({
            let held = held.clone();
            move |_, _, stream| {
                stream_head(stream, "video/mp2t");
                let _ = stream.write_all(&packet(35, 0));
                let _ = hold(&held, Duration::from_secs(20));
            }
        });
        let dir = temp("sync-wakes");
        let (data, syncs) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let cap = start_with(&format!("{base}/live.ts"), &[], &dir, "quiet", || false, |_| {}, probe_make(&data, &syncs, None));
        until("the packet", || data.lock().unwrap().len() >= 188);
        let before = cap.shared.sync_wakes.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(700));
        let after = cap.shared.sync_wakes.load(Ordering::Relaxed);
        let woke = after - before;
        assert!(woke <= 1, "the sync thread woke {woke} times in 700 ms of quiet");
        cap.stop();
        let _ = cap.wait();
        release(&held);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stopping_syncs_once_more_even_while_the_line_is_silent() {
        let base = server(|_, _, stream| {
            stream_head(stream, "video/mp2t");
            let _ = stream.write_all(&packet(32, 0));
            std::thread::sleep(Duration::from_secs(3));
        });
        let dir = temp("last-sync");
        let (data, syncs) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let cap = start_with(&format!("{base}/live.ts"), &[], &dir, "quiet", || false, |_| {}, probe_make(&data, &syncs, None));
        until("the packet", || data.lock().unwrap().len() >= 188);
        cap.stop();
        let (end, _, bytes) = cap.wait();
        assert_eq!(end, End::Asked);
        assert_eq!(bytes, 188);
        assert!(!syncs.lock().unwrap().is_empty(), "no sync on the way out");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failing_sync_on_the_way_out_or_at_a_rotation_is_a_full_disk_not_a_success() {
        let base = server(|path, _, stream| {
            if path == "/clip.m3u8" {
                reply(stream, 200, "application/vnd.apple.mpegurl", list_text(Some(0), None, &["seg0.ts"], true).as_bytes());
            } else {
                reply(stream, 200, "video/mp2t", &packet(33, 0));
            }
        });
        let dir = temp("sync-fails");
        let (data, syncs) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let cap = start_with(&format!("{base}/clip.m3u8"), &[], &dir, "clip", || false, |_| {}, probe_make(&data, &syncs, Some(io::ErrorKind::StorageFull)));
        let (end, _, _) = cap.wait();
        assert_eq!(end, End::Full);
        let shared = Shared::new(dir.join("x.mp4"));
        let make: Make = Box::new(probe_make(&data, &syncs, Some(io::ErrorKind::StorageFull)));
        let mut out = Out::new(&dir, "x", make, Box::new(|_: &Path| {}), shared);
        assert!(out.open("mp4").is_ok());
        assert!(matches!(out.rotate("mp4"), Err(WriteFail::Full)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_disk_that_fills_in_the_middle_of_a_packet_keeps_only_the_whole_ones() {
        let body = Arc::new((0..20).flat_map(|i| packet(34, i)).collect::<Vec<u8>>());
        let base = server(move |_, _, stream| {
            stream_head(stream, "video/mp2t");
            let _ = stream.write_all(&body);
        });
        let dir = temp("full-mid");
        let data = Arc::new(Mutex::new(Vec::new()));
        let cap = start_with(&format!("{base}/live.ts"), &[], &dir, "small", || false, |_| {}, {
            let data = data.clone();
            move |_| -> io::Result<Box<dyn Store>> { Ok(Box::new(Limited { data: data.clone(), cap: 3 * 188 + 50 })) }
        });
        let (end, _, bytes) = cap.wait();
        assert_eq!(end, End::Full);
        assert_eq!(bytes, 3 * 188);
        assert_eq!(data.lock().unwrap().len(), 3 * 188);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_busy_first_part_after_an_init_is_refused_and_leaves_no_file() {
        let base = server(|path, _, stream| match path {
            "/live.m3u8" => reply(stream, 200, "application/vnd.apple.mpegurl", list_text(Some(0), Some("init.mp4"), &["s0.m4s"], false).as_bytes()),
            "/init.mp4" => reply(stream, 200, "video/mp4", &init_box(b'A')),
            _ => reply(stream, 403, "text/plain", b"busy"),
        });
        let dir = temp("init-busy");
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            s.store(true, Ordering::Relaxed);
        });
        let s = stop.clone();
        let cap = start(&format!("{base}/live.m3u8"), &[], &dir, "film", move || s.load(Ordering::Relaxed), |_| {});
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Refused(403));
        assert_eq!(bytes, 0);
        assert!(!paths[0].exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_keep_windows_device_names_out_and_the_end_of_a_long_title_distinct() {
        for device in ["COM\u{b9}", "LPT\u{b2}", "lpt\u{b3}.x", "com1", "LPT9"] {
            assert!(name(device, None, "", "").starts_with('_'), "{device}");
        }
        let long = "a".repeat(200);
        let one = name(&long, None, "BBC One", "2026-12-31 20:00");
        let two = name(&long, None, "BBC One", "2026-12-31 21:00");
        assert!(one.chars().count() <= 120 && one.ends_with("BBC One - 2026-12-31 2000"), "{one}");
        assert_ne!(one, two);
    }

    #[test]
    fn following_an_mp4_without_a_start_begins_at_its_first_box() {
        let dir = temp("follow-mp4");
        let path = dir.join("live.mp4");
        let mut data = vec![7u8; 5 << 20];
        data[..8].copy_from_slice(&[0, 0, 0, 20, b'f', b't', b'y', b'p']);
        std::fs::write(&path, &data).unwrap();
        let mut f = follow(&path, None, Arc::new(AtomicBool::new(false))).unwrap();
        let mut head = [0u8; 8];
        f.read_exact(&mut head).unwrap();
        assert_eq!(&head[4..], b"ftyp");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_waiting_recorder_rests_until_its_deadline_and_wakes_for_a_stop() {
        let dir = temp("rest");
        let shared = Shared::new(dir.join("unused.ts"));
        let make: Make = Box::new(|path| open_file(path));
        let mut rec = Recorder {
            url: "http://unused".into(),
            home: "unused".into(),
            headers: Vec::new(),
            agent: ureq::AgentBuilder::new().build(),
            shared: shared.clone(),
            until: Box::new(|| false),
            on: Box::new(|_| {}),
            out: Out::new(&dir, "unused", make, Box::new(|_: &Path| {}), shared.clone()),
            kind: Kind::Auto,
            pl: Playlist::default(),
            shown: None,
            tries: 0,
            missing: 0,
            bad: 0,
        };
        let started = Instant::now();
        assert!(!rec.rest(Duration::from_millis(800)), "a wait without a stop ended early");
        assert!(started.elapsed() >= Duration::from_millis(500), "the recorder did not rest for its deadline");
        let checks = shared.rest_checks.load(Ordering::Relaxed);
        let most = (800 / REST_STEP.as_millis()) as usize + 4;
        assert!(checks >= 1 && checks <= most, "the recorder checked {checks} times in 800 ms instead of resting between checks");

        let waker = shared.clone();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            stop_wait(&waker);
        });
        let started = Instant::now();
        assert!(rec.rest(Duration::from_secs(5)), "stop did not reach the wait");
        assert!(started.elapsed() < Duration::from_secs(4), "a stop took too long to wake the wait");
        stopper.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_recorders_rest_notices_when_its_own_until_becomes_true() {
        let dir = temp("rest-until");
        let shared = Shared::new(dir.join("unused.ts"));
        let make: Make = Box::new(|path| open_file(path));
        let until = Arc::new(AtomicBool::new(false));
        let seen = until.clone();
        let mut rec = Recorder {
            url: "http://unused".into(),
            home: "unused".into(),
            headers: Vec::new(),
            agent: ureq::AgentBuilder::new().build(),
            shared: shared.clone(),
            until: Box::new(move || seen.load(Ordering::SeqCst)),
            on: Box::new(|_| {}),
            out: Out::new(&dir, "unused", make, Box::new(|_: &Path| {}), shared.clone()),
            kind: Kind::Auto,
            pl: Playlist::default(),
            shown: None,
            tries: 0,
            missing: 0,
            bad: 0,
        };
        let flag = until.clone();
        let setter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            flag.store(true, Ordering::SeqCst);
        });
        let started = Instant::now();
        let ended = rec.rest(Duration::from_secs(5));
        let took = started.elapsed();
        setter.join().unwrap();
        assert!(ended, "until became true but the rest ended without waking");
        assert!(took < Duration::from_secs(1), "a 5 s rest took {took:?} to notice until");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_whole_new_playlist_parts_add_their_duration_to_the_recording() {
        let base = server(|path, n, stream| {
            if path.ends_with(".m3u8") {
                let end = if n == 0 { "" } else { "#EXT-X-ENDLIST\n" };
                let text = format!("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:1\n#EXTINF:1.25,\na.ts\n#EXTINF:2.5,\nb.ts\n{end}");
                reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
            } else if path.ends_with("b.ts") && n == 2 {
                // One valid packet followed by a bad one makes the recorder roll the part back.
                reply(stream, 200, "video/mp2t", &[packet(1, 0), vec![0; 188]].concat());
            } else {
                reply(stream, 200, "video/mp2t", &packet(1, n));
            }
        });
        let dir = temp("duration");
        let limit = Instant::now() + Duration::from_secs(15);
        let cap = start(&format!("{base}/clip.m3u8"), &[], &dir, "clip", move || Instant::now() >= limit, |_| {});
        let (end, _, bytes) = cap.clone().wait();
        assert_eq!(end, End::Done);
        assert_eq!(bytes, 376);
        assert_eq!(cap.duration_ms(), Some(3750));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
