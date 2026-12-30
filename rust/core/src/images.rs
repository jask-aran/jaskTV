//! A poster and backdrop cache for the home network: devices ask core for TMDB images ("/img/t/p/w500/abc.jpg") and
//! core fetches each from image.tmdb.org once, then serves it from disk. Kept under a size cap; pruning drops unseen
//! files first and recently visible artwork last (see `prune`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

/// Team and league logos, from ESPN's image host.
fn is_logo(path: &str) -> bool {
    path.starts_with("i/teamlogos/") || path.starts_with("i/leaguelogos/") || path.starts_with("i/espn/teamlogos/")
}

/// Other sites' pictures core has given out ("web/<hash>.jpg"), by that path: only these are fetched, never an address a
/// client makes up.
static WEB: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

/// The address a client asks core for `url` at.
pub fn web(url: &str) -> String {
    use sha2::{Digest, Sha256};
    let hash: String = Sha256::digest(url.as_bytes()).iter().take(12).map(|b| format!("{b:02x}")).collect();
    let path = format!("web/{hash}.{}", if url.contains(".png") { "png" } else { "jpg" });
    WEB.get_or_init(Default::default).lock().unwrap().entry(path.clone()).or_insert_with(|| url.to_string());
    format!("/img/{path}")
}

/// How stale a cached file's mtime must be before a hit touches it again (see `load`).
const TOUCH_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// Bound on the in-memory access map: at most this many artwork paths are remembered, so the map stays
/// a few hundred KiB however large the cache on disk grows. Files pushed out of the map fall back to
/// the cold/unseen tier (mtime order), which is the pre-existing behaviour.
const MAX_ACCESSES: usize = 4096;

/// A `.part`/`.tmp` file younger than this is assumed to still be a fetch in progress and is never
/// evicted; an older one (e.g. left behind by a crash) is ordinary cold data. Fetches time out after
/// 30 s (see `fetch`), so this is a generous margin, and a writer that is still writing keeps
/// refreshing its temp file's mtime and so stays protected however long it runs for.
const TEMP_PROTECT_AGE: Duration = Duration::from_secs(10 * 60);

/// Eviction tiers, lowest evicted first. Cold = never recorded since this process started.
const TIER_COLD: u8 = 0;
const TIER_WARM: u8 = 1;
const TIER_SPECULATIVE: u8 = 2;
const TIER_VISIBLE: u8 = 3;

/// New image writes between background prunes. The counter is reset by the maintenance
/// thread when it prunes, so the first write of a process (count 1) is never due.
const PRUNE_EVERY_WRITES: usize = 500;

/// How long the maintenance thread waits after the write threshold is crossed before
/// pruning, so a burst of new images settles into one prune instead of stalling the
/// requests that wrote them.
const PRUNE_SETTLE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
struct Access {
    tier: u8,
    /// Sequence number of the last access (see `ACCESS_SEQ`): a monotonic recency order that needs
    /// no clock and no file I/O to maintain.
    tick: u64,
}

/// Last access per cached file, keyed by the full path `load` built and `prune` scans out of the
/// same directory, so a lookup there hits exactly when the directory is this cache. Other
/// directories passed to the free `prune` (the torrent cache in `services.rs`) have no entries and
/// fall back to mtime order. Process-wide because `prune` is a free function with no `Images`.
static ACCESSES: OnceLock<Mutex<HashMap<PathBuf, Access>>> = OnceLock::new();
static ACCESS_SEQ: AtomicU64 = AtomicU64::new(0);

fn accesses() -> &'static Mutex<HashMap<PathBuf, Access>> {
    ACCESSES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// How strongly an access counts when pruning makes room: a card on screen outranks a
/// client's ahead-of-scroll lookahead, which outranks core's own warm prefetch.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Priority {
    Foreground,
    Speculative,
    Warm,
}

impl Priority {
    fn tier(self) -> u8 {
        match self {
            Priority::Foreground => TIER_VISIBLE,
            Priority::Speculative => TIER_SPECULATIVE,
            Priority::Warm => TIER_WARM,
        }
    }
}

pub struct Images {
    flights: crate::flight::Flights<()>,
    dir: PathBuf,
    cap_bytes: u64,
    writes: Arc<AtomicUsize>,
    prune_scheduled: Arc<AtomicBool>,
    http: ureq::Agent,
    /// Asks the home server for a picture: it has most of those its answers name, and only it knows where the rest are.
    server: OnceLock<Ask>,
}

type Ask = Box<dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync>;

/// The path rules and content type shared by `load`, `warm` and the cached-only path.
fn image_kind(path: &str) -> Option<&'static str> {
    let ok = (path.starts_with("t/p/") || path.starts_with("web/") || is_logo(path))
        && path.len() < 200
        && !path.contains("..")
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'.'));
    if !ok {
        return None;
    }
    Some(if path.ends_with(".png") {
        "image/png"
    } else if path.ends_with(".svg") {
        "image/svg+xml"
    } else {
        "image/jpeg"
    })
}

impl Images {
    pub fn new(dir: PathBuf, cap_bytes: u64) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        Images {
            flights: crate::flight::Flights::new(),
            dir,
            cap_bytes,
            writes: Arc::new(AtomicUsize::new(0)),
            prune_scheduled: Arc::new(AtomicBool::new(false)),
            http: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(10))
                .timeout(Duration::from_secs(30))
                .build(),
            server: OnceLock::new(),
        }
    }

    /// The image at a TMDB path ("t/p/<size>/<file>") or a team logo's ("i/teamlogos/…"): from disk, else fetched and
    /// kept. None: neither of those, or the host doesn't have it. A plain `get` is a foreground (visible) access for pruning purposes — the default
    /// for clients that do not mark lookahead. Clients sending speculative/ahead-of-scroll `/img` requests should
    /// use `get_with_priority` with `Priority::Speculative` so lookahead never displaces on-screen artwork.
    pub fn get(&self, path: &str) -> Option<(PathBuf, &'static str)> {
        self.load(path, Priority::Foreground)
    }

    pub fn ask_first(&self, server: Ask) {
        let _ = self.server.set(server);
    }

    /// Like `get`, but the caller states how strongly this access should be retained when
    /// pruning makes room (see `Priority`).
    pub fn get_with_priority(
        &self,
        path: &str,
        priority: Priority,
    ) -> Option<(PathBuf, &'static str)> {
        self.load(path, priority)
    }

    /// Prefetch a TMDB path into the cache without serving it. Core's own warm passes use this, so a
    /// `warm` access ranks below a visible one when pruning makes room.
    pub fn warm(&self, path: &str) {
        self.load(path, Priority::Warm);
    }

    /// A cached-only lookup: the same path checks and on-hit bookkeeping as `load` (the access
    /// record with `priority`, and an old file's mtime touched for foreground hits), but a miss
    /// returns None instead of downloading.
    pub fn cached(&self, path: &str, priority: Priority) -> Option<(PathBuf, &'static str)> {
        let kind = image_kind(path)?;
        let file = self.dir.join(path.replace('/', "_"));
        self.hit(&file, kind, priority)
    }

    fn hit(&self, file: &Path, kind: &'static str, priority: Priority) -> Option<(PathBuf, &'static str)> {
        // One stat serves as the hit check (as `is_file` did) and as the touch throttle:
        let m = std::fs::metadata(file).ok()?;
        if !m.is_file() {
            return None;
        }
        // Touched on use, so pruning drops what nobody looks at — but at most once
        // a day per file. Touching on every hit wrote flash metadata on every
        // request during a scroll; most hits now cost only this stat. The mtime
        // keeps day granularity (and still orders unseen files), while the
        // in-memory access record below carries the fine-grained recency.
        let stale = m.modified().map_or(true, |t| {
            t.elapsed().map_or(false, |age| age >= TOUCH_INTERVAL)
        });
        if priority == Priority::Foreground && stale {
            let _ = std::fs::File::options()
                .append(true)
                .open(file)
                .and_then(|f| f.set_modified(std::time::SystemTime::now()));
        }
        record_access(file, priority);
        Some((file.to_path_buf(), kind))
    }

    fn load(&self, path: &str, priority: Priority) -> Option<(PathBuf, &'static str)> {
        let kind = image_kind(path)?;
        let file = self.dir.join(path.replace('/', "_"));
        if let Some(hit) = self.hit(&file, kind, priority) {
            return Some(hit);
        }
        let mut wrote = false;
        self.flights.get(file.clone(), || {
            if file.is_file() {
                return Some(());
            }
            self.fetch(path, &file)?;
            wrote = true;
            Some(())
        })?;
        // Record before any prune this write makes due, so a just-fetched visible file is
        // already protected when the cap is enforced. Promotion is monotonic: a `warm`
        // racing a `get` for the same new file never demotes it. Pruning itself never runs
        // here (see `note_write`): the serving thread only hands the count to maintenance.
        record_access(&file, priority);
        if wrote {
            self.note_write();
        }
        Some((file, kind))
    }

    /// Counts one newly written file towards the next prune and, at the threshold, schedules
    /// the maintenance thread. Never prunes on the caller's (serving) thread: the first write
    /// of a process is count 1, far from due, and a due write only arms the worker.
    fn note_write(&self) {
        if prune_due(self.writes.fetch_add(1, Ordering::Relaxed) + 1) {
            self.schedule_prune();
        }
    }

    /// Arms the single maintenance thread (a second arm while one is pending is a no-op).
    /// It waits for the burst to settle, prunes back under the cap, and repeats only if
    /// another threshold's worth of writes landed while it was pruning.
    fn schedule_prune(&self) {
        if self.prune_scheduled.swap(true, Ordering::SeqCst) {
            return;
        }
        let (dir, cap, writes, scheduled) = (
            self.dir.clone(),
            self.cap_bytes,
            self.writes.clone(),
            self.prune_scheduled.clone(),
        );
        std::thread::spawn(move || {
            std::thread::sleep(PRUNE_SETTLE);
            loop {
                let _ = writes.swap(0, Ordering::SeqCst);
                prune(&dir, cap);
                if prune_due(writes.load(Ordering::SeqCst)) {
                    continue;
                }
                scheduled.store(false, Ordering::SeqCst);
                // A write may have crossed the threshold between the check above and
                // clearing the flag; re-arm instead of losing that prune.
                if prune_due(writes.load(Ordering::SeqCst))
                    && !scheduled.swap(true, Ordering::SeqCst)
                {
                    continue;
                }
                break;
            }
        });
    }

    fn fetch(&self, path: &str, file: &std::path::Path) -> Option<()> {
        if path.starts_with("web/") {
            if let Some(bytes) = self.server.get().and_then(|ask| ask(path)) {
                return self.keep(path, file, &bytes[..]);
            }
            let url = WEB.get()?.lock().unwrap().get(path)?.clone();
            return self.keep(path, file, self.http.get(&url).set("User-Agent", "jasktv-core").call().ok()?.into_reader());
        }
        let host = if is_logo(path) { "a.espncdn.com" } else { "image.tmdb.org" };
        let get = |path: &str| self.http.get(&format!("https://{host}/{path}")).call().ok();
        // Not every logo has a version for dark pages.
        let plain = || get(&path.replace("/500-dark/", "/500/")).filter(|_| path.contains("/500-dark/"));
        self.keep(path, file, get(path).or_else(plain)?.into_reader())
    }

    fn keep(&self, path: &str, file: &std::path::Path, body: impl std::io::Read) -> Option<()> {
        let tmp = self.dir.join(format!("{}.part", path.replace('/', "_")));
        let mut out = std::fs::File::create(&tmp).ok()?;
        std::io::copy(
            &mut std::io::Read::take(body, 20 << 20),
            &mut out,
        )
        .ok()?;
        drop(out);
        std::fs::rename(&tmp, file).ok()?;
        Some(())
    }
}

/// Records one access to [file]: foreground (`get`) outranks speculative lookahead, which
/// outranks prefetched (`warm`), and the tick orders accesses within a tier. Memory only —
/// one mutex lock and one map entry, no file I/O per hit. A poisoned lock (a thread panicked
/// while recording) silently drops the record; pruning then just falls back to mtime.
fn record_access(file: &Path, priority: Priority) {
    let tick = ACCESS_SEQ.fetch_add(1, Ordering::Relaxed);
    let tier = priority.tier();
    if let Ok(mut map) = accesses().lock() {
        if let Some(entry) = map.get_mut(file) {
            entry.tick = tick;
            if tier > entry.tier {
                entry.tier = tier;
            }
        } else {
            map.insert(file.to_path_buf(), Access { tier, tick });
            trim_accesses(&mut map);
        }
    }
}

/// Bounds [map] to `MAX_ACCESSES`: once exceeded, drop the coldest quarter in one pass (lowest
/// tier, then oldest tick), so trimming is amortised over the next thousand new files instead of
/// running on every insert past the cap.
fn trim_accesses(map: &mut HashMap<PathBuf, Access>) {
    if map.len() <= MAX_ACCESSES {
        return;
    }
    let target = MAX_ACCESSES * 3 / 4;
    let mut coldest: Vec<(u8, u64, PathBuf)> = map
        .iter()
        .map(|(p, a)| (a.tier, a.tick, p.clone()))
        .collect();
    coldest.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    for (_, _, path) in coldest.into_iter().take(map.len() - target) {
        map.remove(&path);
    }
}

fn is_temp_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".part") || lower.ends_with(".tmp") || lower.ends_with(".temp")
}

/// True for a temp file that may still be being written (see `TEMP_PROTECT_AGE`).
fn protected_temp(path: &Path, mtime: SystemTime) -> bool {
    is_temp_name(path) && mtime.elapsed().map_or(true, |age| age < TEMP_PROTECT_AGE)
}

struct Candidate {
    tier: u8,
    tick: u64,
    mtime: SystemTime,
    len: u64,
    path: PathBuf,
}

/// Whether [writes_since_prune] (the count after incrementing, reset to 0 by each prune)
/// has reached the threshold at which a background prune is due. Due only at or past
/// `PRUNE_EVERY_WRITES` writes, so the first write of a process never triggers one.
fn prune_due(writes_since_prune: usize) -> bool {
    writes_since_prune >= PRUNE_EVERY_WRITES
}

/// Deletes files in [dir] (recursively) until it's under [cap] bytes. Eviction order, coldest first:
///
/// 1. unseen files (no recorded access this run — including every file in a foreign directory such
///    as the torrent cache, which also calls this), oldest mtime first, as before;
/// 2. prefetched-only (`warm`) files, least recently accessed first;
/// 3. speculative lookahead files (`Priority::Speculative`), least recently accessed first;
/// 4. visible (`get`) files, least recently accessed first — an on-screen card is therefore not
///    dropped by a burst of new fetches, and is only evicted when nothing colder remains, so the
///    cap is still always enforced.
///
/// Recorded recency (the access tick) is primary within tiers 2–4 rather than the day-granularity
/// mtime. A temp file still being written is never evicted (but counts toward the total, so the
/// cap can be temporarily exceeded by in-flight writes alone; the next prune enforces it).
pub fn prune(dir: &std::path::Path, cap: u64) {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                stack.push(e.path());
            } else {
                files.push((
                    m.modified().unwrap_or(std::time::UNIX_EPOCH),
                    m.len(),
                    e.path(),
                ));
            }
        }
    }
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= cap {
        return;
    }
    // One lock hold to snapshot each file's tier/tick; no file I/O happens while it is held, and
    // the lock is released before any deletion so recording hits are not blocked behind the scan.
    let mut candidates: Vec<Candidate> = Vec::with_capacity(files.len());
    {
        let recorded = accesses().lock();
        for (mtime, len, path) in files {
            if protected_temp(&path, mtime) {
                continue;
            }
            let (tier, tick) = recorded
                .as_ref()
                .ok()
                .and_then(|map| map.get(&path))
                .map_or((TIER_COLD, 0), |a| (a.tier, a.tick));
            candidates.push(Candidate {
                tier,
                tick,
                mtime,
                len,
                path,
            });
        }
    }
    candidates.sort_by(|a, b| {
        a.tier
            .cmp(&b.tier)
            .then_with(|| {
                if a.tier == TIER_COLD {
                    a.mtime.cmp(&b.mtime)
                } else {
                    a.tick.cmp(&b.tick).then_with(|| a.mtime.cmp(&b.mtime))
                }
            })
            .then_with(|| a.path.cmp(&b.path))
    });
    let mut deleted: Vec<PathBuf> = Vec::new();
    for c in candidates {
        if total <= cap {
            break;
        }
        if std::fs::remove_file(&c.path).is_ok() {
            total -= c.len;
            deleted.push(c.path);
        }
    }
    if !deleted.is_empty() {
        if let Ok(mut map) = accesses().lock() {
            for path in &deleted {
                map.remove(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    static TEST_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "jasktv-images-{tag}-{}-{nanos}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn at(secs: u64) -> SystemTime {
        std::time::UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn set_mtime(path: &Path, time: SystemTime) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    fn write_sized(dir: &Path, name: &str, size: usize, mtime: SystemTime) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, vec![7u8; size]).unwrap();
        set_mtime(&path, mtime);
        path
    }

    fn cleanup(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn visible_survives_until_last_resort_and_cap_is_enforced() {
        let dir = temp_dir("visible");
        let images = Images::new(dir.clone(), 1_000_000);
        // Names as `load` builds them ("/" -> "_"). The visible file has the oldest mtime, so
        // mtime-only pruning would take it first; the unseen file has the newest.
        let cold = write_sized(&dir, "t_p_w500_cold.jpg", 100, at(9_000));
        let warm = write_sized(&dir, "t_p_w500_warm.jpg", 100, at(2_000));
        let visible = write_sized(&dir, "t_p_w500_visible.jpg", 100, at(1_000));
        assert!(images.get("t/p/w500/visible.jpg").is_some());
        images.warm("t/p/w500/visible.jpg"); // a later warm must not demote a visible file
        images.warm("t/p/w500/warm.jpg");

        prune(&dir, 200);
        assert!(
            !cold.exists(),
            "unseen file evicted first despite newest mtime"
        );
        assert!(warm.exists() && visible.exists());

        prune(&dir, 100);
        assert!(
            !warm.exists(),
            "prefetched-only file evicted before visible"
        );
        assert!(visible.exists());

        prune(&dir, 0);
        assert!(
            !visible.exists(),
            "visible evicted only as a last resort, so the cap is enforced"
        );
        cleanup(&dir);
    }

    #[test]
    fn cached_hit_is_recorded_and_outlives_unread_file_at_prune() {
        let dir = temp_dir("cached-read");
        let images = Images::new(dir.clone(), 1_000_000);
        let read = write_sized(&dir, "t_p_w500_seen.jpg", 100, at(1_000));
        let cold = write_sized(&dir, "t_p_w500_cold.jpg", 100, at(9_000));
        let before = std::fs::metadata(&read).unwrap().modified().unwrap();
        let hit = images.cached("t/p/w500/seen.jpg", Priority::Foreground);
        assert_eq!(hit.map(|(p, _)| p), Some(read.clone()));
        let after = std::fs::metadata(&read).unwrap().modified().unwrap();
        assert!(after > before, "an old cached hit touches its mtime");

        prune(&dir, 100);
        assert!(
            !cold.exists(),
            "stock pictures with nothing recorded go first despite newer mtime"
        );
        assert!(read.exists(), "the file read through cached survives");
        cleanup(&dir);
    }

    #[test]
    fn cached_refuses_odd_paths_and_misses_without_downloading() {
        let dir = temp_dir("cached-odd");
        let images = Images::new(dir.clone(), 1_000_000);
        // Even a file left under a filename matching an invalid path is not reachable.
        let _ = write_sized(&dir, "t_p_w500_a b.jpg", 10, at(1_000));
        let long = format!("t/p/w500/{}.jpg", "a".repeat(200));
        for path in [
            "",
            "../secret.jpg",
            "t/p/w500/../secret.jpg",
            "t/p/w500/a b.jpg",
            "t/p/w500/a?b.jpg",
            "other/x.jpg",
            "webx/x.jpg",
            long.as_str(),
        ] {
            assert!(images.cached(path, Priority::Foreground).is_none(), "{path}");
        }
        assert!(
            images.cached("t/p/w500/missing.jpg", Priority::Foreground).is_none(),
            "a valid missing path is a miss"
        );
        cleanup(&dir);
    }

    #[test]
    fn recorded_recency_beats_mtime_within_visible_tier() {
        let dir = temp_dir("recent");
        let images = Images::new(dir.clone(), 1_000_000);
        let older_seen = write_sized(&dir, "t_p_w500_oldseen.jpg", 100, at(9_000));
        let newer_seen = write_sized(&dir, "t_p_w500_newseen.jpg", 100, at(1_000));
        assert!(images.get("t/p/w500/oldseen.jpg").is_some());
        assert!(images.get("t/p/w500/newseen.jpg").is_some());
        // `get` touches stale mtimes to now; restore controlled mtimes where mtime-only order
        // would evict `newer_seen` first.
        set_mtime(&older_seen, at(9_000));
        set_mtime(&newer_seen, at(1_000));

        prune(&dir, 100);
        assert!(
            !older_seen.exists(),
            "least recently seen visible file evicted first despite newest mtime"
        );
        assert!(newer_seen.exists());
        cleanup(&dir);
    }

    #[test]
    fn foreign_dir_falls_back_to_oldest_mtime_and_recent_part_is_kept() {
        // No `Images` owns this directory, so nothing is recorded: pure mtime order, as before —
        // except that a temp file still being written is kept and a stale one is cold data.
        let dir = temp_dir("foreign");
        let oldest = write_sized(&dir, "a.dat", 100, at(1_000));
        let middle = write_sized(&dir, "b.dat", 100, at(2_000));
        let stale_part = write_sized(&dir, "c.dat.part", 100, at(500));
        let recent_part = write_sized(&dir, "d.dat.part", 100, SystemTime::now());

        prune(&dir, 300);
        assert!(
            !stale_part.exists(),
            "stale temp is oldest overall and goes first"
        );
        assert!(oldest.exists() && middle.exists() && recent_part.exists());

        prune(&dir, 200);
        assert!(!oldest.exists(), "foreign dir prunes oldest mtime first");
        assert!(middle.exists() && recent_part.exists());

        prune(&dir, 0);
        assert!(!middle.exists());
        assert!(
            recent_part.exists(),
            "a temp still being written is never evicted"
        );
        cleanup(&dir);
    }

    #[test]
    fn access_map_trim_drops_cold_oldest_first_and_keeps_visible() {
        let mut map: HashMap<PathBuf, Access> = HashMap::new();
        for i in 0..(MAX_ACCESSES + 100) as u64 {
            map.insert(
                PathBuf::from(format!("warm{i}.jpg")),
                Access {
                    tier: TIER_WARM,
                    tick: i,
                },
            );
        }
        for i in 0..10u64 {
            map.insert(
                PathBuf::from(format!("visible{i}.jpg")),
                Access {
                    tier: TIER_VISIBLE,
                    tick: i,
                },
            );
        }
        trim_accesses(&mut map);
        assert_eq!(map.len(), MAX_ACCESSES * 3 / 4);
        assert!(
            map.contains_key(Path::new("visible0.jpg")),
            "visible kept despite oldest ticks"
        );
        assert!(
            !map.contains_key(Path::new("warm0.jpg")),
            "oldest warm dropped first"
        );
        assert!(map.contains_key(&PathBuf::from(format!("warm{}.jpg", MAX_ACCESSES + 99))));
    }

    #[test]
    fn prune_is_due_only_after_threshold_writes() {
        assert!(!prune_due(0));
        assert!(
            !prune_due(1),
            "the first write of a process must not trigger a prune"
        );
        assert!(!prune_due(PRUNE_EVERY_WRITES - 1));
        assert!(prune_due(PRUNE_EVERY_WRITES));
        assert!(prune_due(PRUNE_EVERY_WRITES + 1));
    }

    #[test]
    fn writes_never_prune_synchronously_first_or_at_threshold() {
        let dir = temp_dir("firstwrite");
        let images = Images::new(dir.clone(), 100);
        let cold = write_sized(&dir, "t_p_w500_cold.jpg", 1_000, at(1_000));
        images.note_write(); // the first write of this Images
        assert!(
            cold.exists(),
            "first write must not prune on the serving path"
        );
        assert!(
            !images.prune_scheduled.load(Ordering::SeqCst),
            "nothing is due after one write"
        );
        // Crossing the threshold only arms the background maintenance thread.
        images
            .writes
            .store(PRUNE_EVERY_WRITES - 1, Ordering::SeqCst);
        images.note_write();
        assert!(
            images.prune_scheduled.load(Ordering::SeqCst),
            "threshold crossing schedules maintenance"
        );
        assert!(
            cold.exists(),
            "a due write schedules the prune off the serving path, never inline"
        );
        cleanup(&dir);
    }

    #[test]
    fn speculative_access_ranks_below_visible_but_above_warm() {
        let dir = temp_dir("speculative");
        let images = Images::new(dir.clone(), 1_000_000);
        let warm = write_sized(&dir, "t_p_w500_warm.jpg", 100, at(3_000));
        let spec = write_sized(&dir, "t_p_w500_spec.jpg", 100, at(2_000));
        let visible = write_sized(&dir, "t_p_w500_visible.jpg", 100, at(1_000));
        assert!(images
            .get_with_priority("t/p/w500/spec.jpg", Priority::Speculative)
            .is_some());
        assert!(images.get("t/p/w500/visible.jpg").is_some());
        images.warm("t/p/w500/warm.jpg");

        prune(&dir, 200);
        assert!(
            !warm.exists(),
            "prefetched-only file evicted before speculative lookahead"
        );
        assert!(spec.exists() && visible.exists());

        prune(&dir, 100);
        assert!(
            !spec.exists(),
            "speculative lookahead evicted before visible artwork"
        );
        assert!(visible.exists());
        cleanup(&dir);
    }
}
