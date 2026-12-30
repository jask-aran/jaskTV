//! Recording a live channel to the disk: a raw MPEG-TS response, or an HLS playlist of TS or fMP4 parts. One thread
//! records; a lost connection is tried again with the same file and only whole packets or parts are ever kept. Nothing
//! here logs an address, a header or a login: messages name only what happened.

use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// How often what was written is flushed to the disk.
const SYNC_EVERY: Duration = Duration::from_secs(5);
/// Longest playlist taken as a playlist.
const PLAYLIST_MOST: usize = 4 << 20;

/// How a recording ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// Someone asked it to stop.
    Asked,
    /// The playlist ended and every part was written.
    Done,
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

struct View {
    paths: Vec<PathBuf>,
    bytes: u64,
}

struct Shared {
    stop: AtomicBool,
    wait: Mutex<()>,
    wake: Condvar,
    state: Mutex<View>,
    done: Mutex<Option<(End, Vec<PathBuf>, u64)>>,
    done_cv: Condvar,
    detached: AtomicBool,
}

impl Shared {
    fn new(path: PathBuf) -> Arc<Self> {
        Arc::new(Shared {
            stop: AtomicBool::new(false),
            wait: Mutex::new(()),
            wake: Condvar::new(),
            state: Mutex::new(View { paths: vec![path], bytes: 0 }),
            done: Mutex::new(None),
            done_cv: Condvar::new(),
            detached: AtomicBool::new(false),
        })
    }
}

/// A recording in progress.
pub struct Capture {
    shared: Arc<Shared>,
}

impl Capture {
    /// Ask the recording to stop, and wake it if it is between tries.
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.wake.notify_all();
        self.shared.done_cv.notify_all();
    }

    /// Wait for the recording: how it ended, every file it made and how many whole bytes they hold. After stop() it
    /// gives up waiting on a thread that is only sitting in a read: stopped writing is blocked under the same lock as
    /// the snapshot, and the detached thread drops anything it reads afterwards.
    pub fn wait(self) -> (End, Vec<PathBuf>, u64) {
        let shared = self.shared;
        let mut done = shared.done.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(result) = done.take() {
                return result;
            }
            if shared.stop.load(Ordering::Acquire) {
                let deadline = Instant::now() + Duration::from_millis(250);
                loop {
                    if let Some(result) = done.take() {
                        return result;
                    }
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    let (guard, _) = shared.done_cv.wait_timeout(done, left).unwrap_or_else(|e| e.into_inner());
                    done = guard;
                }
                let view = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                let paths = view.paths.clone();
                let bytes = view.bytes;
                shared.detached.store(true, Ordering::SeqCst);
                return (End::Asked, paths, bytes);
            }
            let (guard, _) = shared.done_cv.wait_timeout(done, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner());
            done = guard;
        }
    }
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

type Make = Box<dyn FnMut(&Path) -> io::Result<Box<dyn Store>> + Send>;

enum WriteFail {
    Full,
    Lost,
    Asked,
}

struct Out {
    make: Make,
    store: Option<Box<dyn Store>>,
    shared: Arc<Shared>,
    dir: PathBuf,
    name: String,
    path: PathBuf,
    ext: Option<String>,
    index: u32,
    paths: Vec<PathBuf>,
    file_bytes: u64,
    bytes: u64,
    synced: Instant,
}

impl Out {
    fn new(dir: &Path, name: &str, make: Make, shared: Arc<Shared>) -> Out {
        let path = dir.join(format!("{name}.ts"));
        Out {
            make,
            store: None,
            shared,
            dir: dir.to_path_buf(),
            name: name.to_string(),
            path: path.clone(),
            ext: None,
            index: 0,
            paths: vec![path],
            file_bytes: 0,
            bytes: 0,
            synced: Instant::now(),
        }
    }

    fn open(&mut self, ext: &str) -> Result<(), WriteFail> {
        if self.store.is_some() {
            return Ok(());
        }
        let shared = self.shared.clone();
        let mut view = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if shared.stop.load(Ordering::Acquire) {
            return Err(WriteFail::Asked);
        }
        let path = self.dir.join(format!("{}.{ext}", self.name));
        self.path = path.clone();
        self.paths = vec![path.clone()];
        self.index = 1;
        view.paths = self.paths.clone();
        match (self.make)(&path) {
            Ok(store) => {
                self.store = Some(store);
                self.ext = Some(ext.to_string());
                self.file_bytes = 0;
                self.bytes = 0;
                view.bytes = 0;
                self.synced = Instant::now();
                Ok(())
            }
            Err(e) => Err(if e.kind() == io::ErrorKind::StorageFull { WriteFail::Full } else { WriteFail::Lost }),
        }
    }

    fn rotate(&mut self, ext: &str) -> Result<(), WriteFail> {
        let shared = self.shared.clone();
        let mut view = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if shared.stop.load(Ordering::Acquire) {
            return Err(WriteFail::Asked);
        }
        if let Some(store) = self.store.as_mut() {
            let _ = store.sync();
        }
        self.store = None;
        let index = self.index.max(1) + 1;
        let path = self.dir.join(format!("{}.{}.{}", self.name, index, ext));
        match (self.make)(&path) {
            Ok(store) => {
                self.index = index;
                self.path = path.clone();
                self.paths.push(path);
                view.paths = self.paths.clone();
                self.store = Some(store);
                self.ext = Some(ext.to_string());
                self.file_bytes = 0;
                self.synced = Instant::now();
                Ok(())
            }
            Err(e) => Err(if e.kind() == io::ErrorKind::StorageFull { WriteFail::Full } else { WriteFail::Lost }),
        }
    }

    fn write_units(&mut self, data: &[u8], unit: usize) -> Result<(), WriteFail> {
        let shared = self.shared.clone();
        let mut view = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if shared.stop.load(Ordering::Acquire) {
            return Err(WriteFail::Asked);
        }
        let mark_file = self.file_bytes;
        let mark_total = self.bytes;
        let Some(store) = self.store.as_mut() else {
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
                    failed = Some(if e.kind() == io::ErrorKind::StorageFull { WriteFail::Full } else { WriteFail::Lost });
                    break;
                }
            }
        }
        if let Some(fail) = failed {
            let keep = if unit > 0 { (done / unit) * unit } else { 0 };
            let keep_len = mark_file + keep as u64;
            let _ = store.cut(keep_len);
            self.file_bytes = keep_len;
            self.bytes = mark_total + keep as u64;
            view.bytes = self.bytes;
            Err(fail)
        } else {
            self.file_bytes = mark_file + data.len() as u64;
            self.bytes = mark_total + data.len() as u64;
            view.bytes = self.bytes;
            Ok(())
        }
    }

    fn sync(&mut self) -> Result<(), WriteFail> {
        let shared = self.shared.clone();
        let _view = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if shared.stop.load(Ordering::Acquire) {
            return Err(WriteFail::Asked);
        }
        if let Some(store) = self.store.as_mut() {
            store.sync().map_err(|e| if e.kind() == io::ErrorKind::StorageFull { WriteFail::Full } else { WriteFail::Lost })?;
        }
        self.synced = Instant::now();
        Ok(())
    }

    fn sync_now(&mut self) {
        let shared = self.shared.clone();
        let _view = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if shared.detached.load(Ordering::Acquire) {
            return;
        }
        if let Some(store) = self.store.as_mut() {
            let _ = store.sync();
        }
        self.synced = Instant::now();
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

#[derive(Default)]
struct Hls {
    /// The playlist URL, after any master list was followed and redirects taken into account.
    url: String,
    next_seq: Option<u64>,
    /// Segments already written for a playlist that has no media sequence: the tail of what was done, to find how far
    /// a sliding window has moved.
    prev: Vec<String>,
    /// The last EXT-X-MAP written, and the last one seen, for the segments that follow it.
    init: Option<String>,
    map: Option<String>,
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
    headers: Vec<(String, String)>,
    agent: ureq::Agent,
    shared: Arc<Shared>,
    until: Box<dyn Fn() -> bool + Send>,
    on: Box<dyn Fn(Progress) + Send>,
    out: Out,
    kind: Kind,
    hls: Hls,
    shown: Option<State>,
    missing: u32,
    part_fails: u32,
    missing_part: Option<String>,
}

fn open_file(path: &Path) -> io::Result<Box<dyn Store>> {
    let file = OpenOptions::new().create(true).write(true).truncate(true).open(path)?;
    Ok(Box::new(file))
}

/// Start recording `url` into `to/name.ts` or `to/name.mp4`, depending on what comes. `until` is asked between reads
/// and tries; true stops it. `on` is called on the recording thread.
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
    let initial = to.join(format!("{name}.ts"));
    let shared = Shared::new(initial.clone());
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
        let agent = ureq::AgentBuilder::new().redirects(5).timeout_connect(Duration::from_secs(5)).timeout_read(Duration::from_secs(15)).build();
        let make: Make = Box::new(make);
        let mut rec = Recorder {
            url: url.clone(),
            headers,
            agent,
            shared: thread_shared,
            until: Box::new(until),
            on: Box::new(on),
            out: Out::new(&dir, &name, make, out_shared),
            kind,
            hls: Hls { url, ..Default::default() },
            shown: None,
            missing: 0,
            part_fails: 0,
            missing_part: None,
        };
        let end = rec.run();
        if !rec.shared.detached.load(Ordering::Acquire) {
            rec.out.sync_now();
        }
        let result = (end, rec.out.paths.clone(), rec.out.bytes);
        if let Ok(mut done) = rec.shared.done.lock() {
            *done = Some(result);
        }
        rec.shared.done_cv.notify_all();
    });
    if spawned.is_err() {
        if let Ok(mut done) = shared.done.lock() {
            *done = Some((End::Lost("The recorder couldn't start.".into()), vec![initial], 0));
        }
    }
    Capture { shared }
}

impl Recorder {
    fn asked(&self) -> bool {
        self.shared.stop.load(Ordering::Acquire) || (self.until)()
    }

    /// Wait, waking early for stop and looking at `until` often enough.
    fn rest(&mut self, d: Duration) -> bool {
        let end = Instant::now() + d;
        loop {
            if self.asked() {
                return true;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let guard = self.shared.wait.lock().unwrap_or_else(|e| e.into_inner());
            let _ = self.shared.wake.wait_timeout(guard, left.min(Duration::from_millis(50)));
        }
    }

    fn tell(&mut self, state: State) {
        self.shown = Some(state);
        let p = Progress { bytes: self.out.bytes, at: Instant::now(), state };
        (self.on)(p);
    }

    fn write_end(&self, fail: WriteFail) -> End {
        match fail {
            WriteFail::Full => End::Full,
            WriteFail::Lost => End::Lost("The recording couldn't be written.".into()),
            WriteFail::Asked => End::Asked,
        }
    }

    fn fail(&mut self, fail: Fail) -> Step {
        match fail {
            Fail::Status(code) if busy(code) => {
                if self.out.bytes == 0 {
                    Step::Stop(End::Refused(code))
                } else {
                    Step::Again
                }
            }
            Fail::Status(_) if self.out.bytes > 0 => Step::Again,
            Fail::Status(code) if (500..=599).contains(&code) => Step::Again,
            Fail::Status(code) if code == 404 || code == 410 => {
                self.missing = self.missing.saturating_add(1);
                if self.missing >= 3 {
                    Step::Stop(End::Lost(format!("The source answered with HTTP {code}.")))
                } else {
                    Step::Again
                }
            }
            Fail::Status(code) => Step::Stop(End::Lost(format!("The source answered with HTTP {code}."))),
            Fail::Transport => Step::Again,
        }
    }

    fn sync_due(&mut self) -> Option<End> {
        if self.out.synced.elapsed() < SYNC_EVERY {
            return None;
        }
        match self.out.sync() {
            Ok(()) => None,
            Err(fail) => Some(self.write_end(fail)),
        }
    }

    fn get(&self, url: &str) -> Result<ureq::Response, Fail> {
        let mut req = self.agent.get(url);
        if !self.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("user-agent")) {
            req = req.set("User-Agent", "jasktv");
        }
        for (k, v) in &self.headers {
            req = req.set(k.as_str(), v.as_str());
        }
        match req.call() {
            Ok(r) if (200..300).contains(&r.status()) => Ok(r),
            Ok(r) => Err(Fail::Status(r.status())),
            Err(ureq::Error::Status(code, _)) => Err(Fail::Status(code)),
            Err(ureq::Error::Transport(_)) => Err(Fail::Transport),
        }
    }

    fn run(&mut self) -> End {
        let mut tries = 0u32;
        loop {
            if self.asked() {
                return End::Asked;
            }
            match self.attempt(&mut tries) {
                Step::Stop(end) => return end,
                Step::Wait(d) => {
                    if let Some(end) = self.sync_due() {
                        return end;
                    }
                    if self.rest(d) {
                        return End::Asked;
                    }
                }
                Step::Again => {
                    if self.asked() {
                        return End::Asked;
                    }
                    if let Some(end) = self.sync_due() {
                        return end;
                    }
                    tries = tries.saturating_add(1);
                    self.tell(State::Again(tries));
                    if self.rest(Duration::from_secs(retry_secs(tries))) {
                        return End::Asked;
                    }
                }
            }
        }
    }

    fn attempt(&mut self, tries: &mut u32) -> Step {
        match self.kind {
            Kind::Hls => self.hls_step(tries),
            Kind::Ts => {
                let url = self.url.clone();
                let resp = match self.get(&url) {
                    Ok(r) => r,
                    Err(f) => return self.fail(f),
                };
                self.raw_stream(resp.into_reader(), Vec::new(), tries)
            }
            Kind::Auto => {
                let url = self.url.clone();
                let resp = match self.get(&url) {
                    Ok(r) => r,
                    Err(f) => return self.fail(f),
                };
                let at = resp.get_url().to_string();
                self.sniff(resp.into_reader(), at, tries)
            }
        }
    }

    fn sniff<R: Read>(&mut self, mut reader: R, at: String, tries: &mut u32) -> Step {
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
                            self.hls.url = at.clone();
                            return self.accept_playlist(text, at, tries);
                        }
                        3 => {
                            if looks_like_words(&head) {
                                return Step::Stop(End::Lost("The source didn't send a stream.".into()));
                            }
                            self.kind = Kind::Ts;
                            return self.raw_stream(reader, head, tries);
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
        let resp = match self.get(url) {
            Ok(r) => r,
            Err(f) => return Err(self.fail(f)),
        };
        let at = resp.get_url().to_string();
        match gather(resp.into_reader(), Vec::new()) {
            Ok(text) => Ok((at, text)),
            Err(Gather::Lost) => Err(Step::Again),
            Err(Gather::Big) => Err(Step::Stop(End::Lost("The playlist is too large.".into()))),
        }
    }

    fn hls_step(&mut self, tries: &mut u32) -> Step {
        let url = self.hls.url.clone();
        match self.fetch_text(&url) {
            Ok((at, text)) => self.accept_playlist(text, at, tries),
            Err(step) => {
                self.hls.url = self.url.clone();
                step
            }
        }
    }

    fn accept_playlist(&mut self, mut text: String, mut at: String, tries: &mut u32) -> Step {
        for _ in 0..4 {
            if !is_playlist(&text) {
                return Step::Stop(End::Lost("The source didn't send a playlist.".into()));
            }
            if let Some(next) = best_variant(&text, &at) {
                match self.fetch_text(&next) {
                    Ok((next_at, next_text)) => {
                        at = next_at;
                        text = next_text;
                        continue;
                    }
                    Err(step) => {
                        self.hls.url = self.url.clone();
                        return step;
                    }
                }
            }
            self.hls.url = at.clone();
            return self.media_step(&text, &at, tries);
        }
        Step::Stop(End::Lost("The playlist has too many levels.".into()))
    }

    fn media_step(&mut self, text: &str, at: &str, tries: &mut u32) -> Step {
        if self.asked() {
            return Step::Stop(End::Asked);
        }
        let media = parse_media(text, at);
        if media.protected {
            return Step::Stop(End::Lost("This channel is protected and can't be recorded.".into()));
        }
        let fallback_map = self.hls.map.clone();
        if let Some(map) = media.last_map.clone() {
            self.hls.map = Some(map);
        }
        let mut any = false;
        if let Some(ms) = media.seq {
            if let Some(next) = self.hls.next_seq {
                let last = ms.saturating_add(media.segments.len().saturating_sub(1) as u64);
                if last.saturating_add(2) < next {
                    self.hls.next_seq = Some(ms);
                    self.missing_part = None;
                    self.part_fails = 0;
                }
            }
            if self.hls.next_seq.is_none_or(|next| ms > next) {
                self.hls.next_seq = Some(ms);
            }
            for (i, seg) in media.segments.iter().enumerate() {
                let seq = ms.saturating_add(i as u64);
                let next = self.hls.next_seq.unwrap();
                if seq < next {
                    continue;
                }
                if seq > next {
                    self.hls.next_seq = Some(seq);
                }
                let map = seg.map.clone().or_else(|| fallback_map.clone());
                match self.write_one(seg, map.as_deref(), tries) {
                    Ok(()) => {
                        self.hls.next_seq = Some(seq + 1);
                        any = true;
                    }
                    Err(step) => return step,
                }
            }
        } else {
            let uris: Vec<String> = media.segments.iter().map(|p| p.uri.clone()).collect();
            let k = overlap(&self.hls.prev, &uris);
            for seg in &media.segments[k..] {
                let map = seg.map.clone().or_else(|| fallback_map.clone());
                match self.write_one(seg, map.as_deref(), tries) {
                    Ok(()) => {
                        self.hls.prev.push(seg.uri.clone());
                        if self.hls.prev.len() > 1024 {
                            self.hls.prev.remove(0);
                        }
                        any = true;
                    }
                    Err(step) => return step,
                }
            }
        }
        if media.ended {
            return Step::Stop(End::Done);
        }
        *tries = 0;
        if !any && self.shown != Some(State::Going) {
            self.tell(State::Going);
        }
        Step::Wait(poll_delay(media.target))
    }

    fn part_failed(&mut self) -> bool {
        self.part_fails = self.part_fails.saturating_add(1);
        if self.part_fails >= 3 {
            self.part_fails = 0;
            self.hls.url = self.url.clone();
            self.missing_part = None;
            true
        } else {
            false
        }
    }

    fn part_ok(&mut self) {
        self.part_fails = 0;
    }

    fn write_one(&mut self, seg: &Part, map: Option<&str>, tries: &mut u32) -> Result<(), Step> {
        let ext = if map.is_some() { "mp4" } else { "ts" };
        if ext == "mp4" {
            let changed = map != self.hls.init.as_deref();
            if self.out.file_bytes > 0 && (seg.cut || changed) {
                if let Err(fail) = self.out.rotate(ext) {
                    return Err(Step::Stop(self.write_end(fail)));
                }
                self.hls.init = None;
                self.missing_part = None;
            }
            if let Some(map) = map {
                if self.hls.init.as_deref() != Some(map) {
                    match self.append_url(map, "mp4", tries) {
                        Ok(()) => {
                            self.hls.init = Some(map.to_string());
                            self.missing_part = None;
                            self.part_ok();
                        }
                        Err(PartErr::Missing(code)) => {
                            if self.out.bytes == 0 {
                                return Err(match self.fail(Fail::Status(code)) {
                                    Step::Stop(end) => Step::Stop(end),
                                    _ => Step::Again,
                                });
                            }
                            if self.part_failed() {
                                *tries = 0;
                            }
                            return Err(Step::Again);
                        }
                        Err(PartErr::Again) => {
                            if self.part_failed() {
                                *tries = 0;
                            }
                            return Err(Step::Again);
                        }
                        Err(PartErr::Stop(end)) => return Err(Step::Stop(end)),
                    }
                }
            }
        }
        match self.append_url(&seg.uri, ext, tries) {
            Ok(()) => {
                self.missing_part = None;
                self.part_ok();
                Ok(())
            }
            Err(PartErr::Missing(_)) => {
                if self.missing_part.as_deref() == Some(seg.uri.as_str()) {
                    self.missing_part = None;
                    self.part_ok();
                    Ok(())
                } else {
                    self.missing_part = Some(seg.uri.clone());
                    Err(Step::Again)
                }
            }
            Err(PartErr::Again) => {
                if self.part_failed() {
                    *tries = 0;
                }
                Err(Step::Again)
            }
            Err(PartErr::Stop(end)) => Err(Step::Stop(end)),
        }
    }

    fn append_url(&mut self, url: &str, ext: &str, tries: &mut u32) -> Result<(), PartErr> {
        if self.asked() {
            return Err(PartErr::Stop(End::Asked));
        }
        let resp = match self.get(url) {
            Ok(r) => r,
            Err(Fail::Status(code)) if code == 404 || code == 410 => return Err(PartErr::Missing(code)),
            Err(f) => {
                return Err(match self.fail(f) {
                    Step::Stop(end) => PartErr::Stop(end),
                    _ => PartErr::Again,
                });
            }
        };
        let mut reader = resp.into_reader();
        let mut buf = [0u8; 64 * 1024];
        let mut body = Vec::new();
        loop {
            if self.asked() {
                return Err(PartErr::Stop(End::Asked));
            }
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    body.extend_from_slice(&buf[..n]);
                    if body.len() > 64 << 20 {
                        return Err(PartErr::Stop(End::Lost("The part is too large.".into())));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(PartErr::Again),
            }
        }
        if self.asked() {
            return Err(PartErr::Stop(End::Asked));
        }
        if body.is_empty() {
            return Err(PartErr::Again);
        }
        if let Err(fail) = self.out.open(ext) {
            return Err(PartErr::Stop(self.write_end(fail)));
        }
        if let Err(fail) = self.out.write_units(&body, body.len()) {
            return Err(PartErr::Stop(self.write_end(fail)));
        }
        *tries = 0;
        self.tell(State::Going);
        if let Some(end) = self.sync_due() {
            return Err(PartErr::Stop(end));
        }
        Ok(())
    }

    fn raw_stream<R: Read>(&mut self, mut reader: R, first: Vec<u8>, tries: &mut u32) -> Step {
        let mut carry = Vec::new();
        let mut aligned = true;
        if !first.is_empty() {
            match self.feed_ts(&mut carry, &first, &mut aligned) {
                Ok(wrote) => {
                    if wrote > 0 {
                        *tries = 0;
                        self.tell(State::Going);
                        if let Some(end) = self.sync_due() {
                            return Step::Stop(end);
                        }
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
                                *tries = 0;
                                self.tell(State::Going);
                                if let Some(end) = self.sync_due() {
                                    return Step::Stop(end);
                                }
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
                    if let Err(fail) = self.out.write_units(&carry[at..end], 188) {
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
    uri: String,
    map: Option<String>,
    cut: bool,
}

struct Media {
    seq: Option<u64>,
    target: Option<f64>,
    segments: Vec<Part>,
    last_map: Option<String>,
    ended: bool,
    protected: bool,
}

fn parse_media(text: &str, at: &str) -> Media {
    let mut media = Media { seq: None, target: None, segments: Vec::new(), last_map: None, ended: false, protected: false };
    let mut map: Option<String> = None;
    let mut cut = false;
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
        } else if line.starts_with("#EXT-X-MAP:") {
            if let Some(uri) = attr(line, "URI") {
                let abs = beside(at, uri);
                map = Some(abs.clone());
                media.last_map = Some(abs);
            }
        } else if line == "#EXT-X-ENDLIST" {
            media.ended = true;
        } else if line == "#EXT-X-DISCONTINUITY" {
            cut = true;
        } else if !line.starts_with('#') {
            media.segments.push(Part { uri: beside(at, line), map: map.clone(), cut });
            cut = false;
        }
    }
    media
}

fn overlap(prev: &[String], now: &[String]) -> usize {
    let most = prev.len().min(now.len());
    for k in (1..=most).rev() {
        if prev[prev.len() - k..] == now[..k] {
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
        Some("ts") => mend_ts(path),
        Some("mp4") => mend_mp4(path),
        _ => Ok(std::fs::metadata(path)?.len()),
    }
}

fn mend_ts(path: &Path) -> io::Result<u64> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let len = file.metadata()?.len();
    let mut valid = 0u64;
    let mut buf = vec![0u8; 188 * 256];
    let mut filled = 0usize;
    {
        let mut reader = BufReader::with_capacity(188 * 256, &mut file);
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

fn mend_mp4(path: &Path) -> io::Result<u64> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let len = file.metadata()?.len();
    let mut pos = 0u64;
    let mut moof = false;
    let mut last_pair: Option<u64> = None;
    let mut init_end: Option<u64> = None;
    let mut seen_pair = false;
    while let Some((end, kind)) = box_header(&mut file, pos, len)? {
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
    let b = up.as_bytes();
    (up.starts_with("COM") || up.starts_with("LPT")) && b.len() == 4 && b[3].is_ascii_digit()
}

/// Reads a recording while it is still growing, waiting for more until `going` is false and everything written has
/// been read. With `from` None it starts about 4 MB before the end, on a TS packet edge.
pub struct Follow {
    file: File,
    going: Arc<AtomicBool>,
}

pub fn follow(path: &Path, from: Option<u64>, going: Arc<AtomicBool>) -> io::Result<Follow> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let start = match from {
        Some(n) => n,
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

    fn server(handler: impl Fn(&str, usize, &mut TcpStream) + Send + Sync + 'static) -> String {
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
                    let text = String::from_utf8_lossy(&head);
                    let path = text.split_whitespace().nth(1).unwrap_or("/").to_string();
                    handler(&path, id, &mut stream);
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

    #[test]
    fn fm4p_writes_its_init_once_and_then_each_segment() {
        let init = b"INIT-BOX-DATA".to_vec();
        let segs: Vec<Vec<u8>> = (0..3).map(|i| {
            let mut seg = b"MOOF".to_vec();
            seg.extend_from_slice(&[i as u8; 6]);
            seg.extend_from_slice(b"MDAT");
            seg.extend_from_slice(&[i as u8; 22]);
            seg
        }).collect();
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

    #[test]
    fn a_token_playlist_that_expires_after_two_parts_is_replaced_from_the_first_address() {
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
                        reply(stream, 403, "text/plain", b"expired");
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
                        2 => (10, &[10, 11]),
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
        let base = server({
            let conns = conns.clone();
            let first = first.clone();
            let later = later.clone();
            move |_, n, stream| {
                conns.fetch_add(1, Ordering::Relaxed);
                if n == 0 {
                    stream_head(stream, "video/mp2t");
                    let _ = stream.write_all(&first);
                    std::thread::sleep(Duration::from_millis(2500));
                    let _ = stream.write_all(&later);
                    std::thread::sleep(Duration::from_secs(3));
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
        assert!(started.elapsed() < Duration::from_millis(900), "wait took {:?}", started.elapsed());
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
                        2 => "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:2\n#EXT-X-MAP:URI=\"initB.mp4\"\n#EXTINF:1.0,\ns2.m4s\n",
                        _ => "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:2\n#EXT-X-MAP:URI=\"initB.mp4\"\n#EXTINF:1.0,\ns2.m4s\n",
                    };
                    reply(stream, 200, "application/vnd.apple.mpegurl", text.as_bytes());
                } else if path == "/initA.mp4" {
                    reply(stream, 200, "video/mp4", b"INIT-A");
                } else if path == "/initB.mp4" {
                    reply(stream, 200, "video/mp4", b"INIT-B");
                } else if let Some(id) = path.strip_prefix("/s").and_then(|p| p.strip_suffix(".m4s")).and_then(|p| p.parse::<usize>().ok()) {
                    reply(stream, 200, "video/iso.segment", format!("SEG-{id}").as_bytes());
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
        until("the third file was written", || std::fs::metadata(&third).map(|m| m.len() >= b"INIT-BSEG-2".len() as u64).unwrap_or(false));
        cap.stop();
        let (end, paths, bytes) = cap.wait();
        assert_eq!(end, End::Asked);
        assert_eq!(paths, vec![dir.join("film.mp4"), dir.join("film.2.mp4"), dir.join("film.3.mp4")]);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), b"INIT-ASEG-0");
        assert_eq!(std::fs::read(&paths[1]).unwrap(), b"INIT-ASEG-1");
        assert_eq!(std::fs::read(&paths[2]).unwrap(), b"INIT-BSEG-2");
        assert_eq!(bytes, (b"INIT-ASEG-0".len() + b"INIT-ASEG-1".len() + b"INIT-BSEG-2".len()) as u64);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
