//! Persistent compressed byte ranges for a finite remote video. The demuxer owns the callbacks,
//! so fetching into the cache and reading from it use the same provider connection.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

pub const BLOCK: usize = 512 * 1024;
/// Per-file and whole-cache caps, on the data file's physical length (slots stride BLOCK apart,
/// holes included): a 10 GiB episode shouldn't quietly keep 10 GiB. At the entry cap, storage
/// rolls: new blocks evict the oldest fetched blocks outside the protected head (the file's first
/// eighth by block number — 512 MiB at the 4 GiB cap, still covering the intro, but small enough
/// that a paused precache can evict behind-playback blocks and reach the end of the file instead
/// of stalling at the cap), keeping the head and the most recently fetched tail. An existing
/// entry over a shrunk cap is compacted in place down to it (see `compact`), never wiped, and
/// other entries prune LRU down to the total at each open.
const ENTRY_LIMIT: u64 = 4 << 30;
const TOTAL_LIMIT: u64 = 8 << 30;
const FREE_RESERVE: u64 = 4 << 30;
const EMPTY: u64 = u64::MAX;

/// Where the time in a `persist_index` goes, so a slow barrier can be attributed
/// (data flush vs index write/flush vs rename) instead of guessed at.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct PersistTimings {
    sync_data: Duration,
    index: Duration,
    rename: Duration,
}

impl PersistTimings {
    fn total(self) -> Duration {
        self.sync_data + self.index + self.rename
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct BarrierStat {
    calls: u64,
    total_us: u64,
    max_us: u64,
}

impl BarrierStat {
    fn record(&mut self, elapsed: Duration) {
        let us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
        self.calls = self.calls.saturating_add(1);
        self.total_us = self.total_us.saturating_add(us);
        self.max_us = self.max_us.max(us);
    }
}

/// The synchronous durability barriers (`commit`), plus the background routine
/// commits joined through them. Labels are for the timing stats/log lines.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Barrier {
    Configure,
    Compact,
    Lookup,
    Evict,
    Routine,
    Close,
}

const BARRIERS: [Barrier; 6] = [Barrier::Configure, Barrier::Compact, Barrier::Lookup, Barrier::Evict, Barrier::Routine, Barrier::Close];

impl Barrier {
    fn index(self) -> usize {
        match self {
            Barrier::Configure => 0,
            Barrier::Compact => 1,
            Barrier::Lookup => 2,
            Barrier::Evict => 3,
            Barrier::Routine => 4,
            Barrier::Close => 5,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Barrier::Configure => "configure",
            Barrier::Compact => "compact",
            Barrier::Lookup => "lookup-invalidate",
            Barrier::Evict => "store-evict",
            Barrier::Routine => "routine-async",
            Barrier::Close => "close",
        }
    }
}

/// Individual barriers under this are only counted, not printed (per-open/per-close
/// totals still print at drop); at or over it, the phase breakdown prints live.
const BARRIER_LOG_MIN: Duration = Duration::from_millis(4);

fn barrier_is_slow(elapsed: Duration) -> bool {
    elapsed >= BARRIER_LOG_MIN
}

fn cache_log_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("JASKTV_PLAYLOG").is_some())
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Index {
    size: u64,
    fingerprint: String,
    // Each position is a fixed-size disk slot. The value names the source block in that slot.
    // Slots are in fetch order; EMPTY marks a hole left by retention eviction.
    slots: Vec<u64>,
    /// Source blocks in fetch order, including after a slot has been reused.
    #[serde(default)]
    recent: Vec<u64>,
}

pub struct DiskCache {
    root: PathBuf,
    dir: PathBuf,
    _lock: File,
    file: File,
    index: Index,
    lookup: HashMap<u64, usize>,
    free_slots: BTreeSet<usize>,
    /// Byte cap for this entry this session (see ENTRY_LIMIT/TOTAL_LIMIT in configure).
    limit_bytes: u64,
    cached_bytes: u64,
    dirty: usize,
    saved: Instant,
    pending_commit: Option<JoinHandle<std::io::Result<PersistTimings>>>,
    /// Barrier timings (see `Barrier`); updated only on the demux/opening thread
    /// (background commits hand their timings back through the join handle).
    barriers: [BarrierStat; BARRIERS.len()],
    /// Stores dropped without a barrier: no evictable block, cap reached with no
    /// fitting slot, or low disk. Counted for the drop summary, never printed per store.
    skipped_stores: u64,
    /// The low-disk subset of `skipped_stores` (free space under the reserve).
    low_disk_skips: u64,
    enabled: bool,
    /// The film's connection, let go of with the cache.
    remote: Option<crate::remote::Remote>,
}

#[repr(C)]
pub struct CacheHooks {
    pub context: *mut c_void,
    pub configure: extern "C" fn(*mut c_void, i64, *const u8, i32) -> i32,
    pub lookup: extern "C" fn(*mut c_void, i64, *mut u8, i32) -> i32,
    pub store: extern "C" fn(*mut c_void, i64, *const u8, i32, i64, i64),
    pub has: extern "C" fn(*mut c_void, i64) -> i32,
    pub can_prefetch: extern "C" fn(*mut c_void, i64, i64, i64) -> i32,
    pub bytes: extern "C" fn(*mut c_void) -> i64,
    /// The file itself, over one connection (remote.rs). `remote_open` 1 when it can be read that way; `remote_head`
    /// its size, 0 while that isn't known, below 0 if it can't be; `remote_read` bytes read, 0 for none yet, -1 at the
    /// end, -2 on failure. None of them waits long.
    pub remote_open: extern "C" fn(*mut c_void, *const std::ffi::c_char) -> i32,
    pub remote_head: extern "C" fn(*mut c_void) -> i64,
    pub remote_read: extern "C" fn(*mut c_void, i64, *mut u8, i32) -> i32,
}

impl DiskCache {
    pub fn open(root: PathBuf, resource: &str) -> Option<Box<Self>> {
        // The resolved URL is part of the identity, but credentials never reach the cache directory name.
        let dir = root.join(format!("{:x}", Sha256::digest(resource.as_bytes())));
        fs::create_dir_all(&dir).ok()?;
        let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join("lock")).ok()?;
        lock.try_lock().ok()?;
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join("data")).ok()?;
        Some(Box::new(Self {
            root, dir, _lock: lock, file, index: Index::default(), lookup: HashMap::new(), free_slots: BTreeSet::new(),
            limit_bytes: 0, cached_bytes: 0, dirty: 0, saved: Instant::now(), pending_commit: None,
            barriers: Default::default(), skipped_stores: 0, low_disk_skips: 0, enabled: false, remote: None,
        }))
    }

    pub fn hooks(&mut self) -> CacheHooks {
        CacheHooks { context: (self as *mut Self).cast(), configure, lookup, store, has, can_prefetch, bytes, remote_open, remote_head, remote_read }
    }

    fn configure(&mut self, size: u64, first: &[u8]) -> bool {
        if size == 0 || first.len() != BLOCK.min(size as usize) {
            return false;
        }
        let fingerprint = format!("{:x}", Sha256::digest(first));
        let mut existing: Index = fs::read(self.dir.join("index.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let blocks = size.div_ceil(BLOCK as u64);
        let file_len = self.file.metadata().map(|m| m.len()).unwrap_or(0);
        // A different size or fingerprint is a different file: its bytes are worthless, so wipe.
        // Within the same file, drop only the slots that are invalid or duplicated (a torn write,
        // a truncated tail) and keep everything else.
        let same = existing.size == size && existing.fingerprint == fingerprint;
        let original = same.then(|| existing.clone());
        if same {
            let mut seen: HashSet<u64> = HashSet::new();
            for (i, slot) in existing.slots.iter_mut().enumerate() {
                let b = *slot;
                if b == EMPTY {
                    continue;
                }
                let ok =
                    b < blocks && i as u64 * BLOCK as u64 + block_len(size, b) as u64 <= file_len;
                if !ok || !seen.insert(b) {
                    *slot = EMPTY;
                }
            }
            let mut ordered = HashSet::new();
            existing.recent.retain(|b| seen.contains(b) && ordered.insert(*b));
            for &b in &existing.slots {
                if b != EMPTY && ordered.insert(b) { existing.recent.push(b); }
            }
        } else {
            if self.file.set_len(0).is_err() {
                return false;
            }
            existing = Index {
                size,
                fingerprint,
                ..Default::default()
            };
        }
        let want = size.min(ENTRY_LIMIT);
        let other = prune(&self.root, &self.dir, TOTAL_LIMIT.saturating_sub(want));
        let current = self.file.metadata().map(|m| m.len()).unwrap_or(0);
        let free_budget = free_bytes(&self.root)
            .saturating_sub(FREE_RESERVE)
            .saturating_add(current);
        let limit = want.min(TOTAL_LIMIT.saturating_sub(other)).min(free_budget);
        if limit == 0 {
            return false;
        }
        self.limit_bytes = limit;
        let mut needs_commit = original.as_ref() != Some(&existing);
        self.index = existing;
        // Oversized entry (cached whole under a larger cap, or holes from dropped slots pushing
        // the physical file past the cap): keep the head (lowest blocks: instant open and intros)
        // and the most recently fetched tail (where playback stopped, so resume is instant), and
        // compact the survivors down in the same file. Never wipe the entry wholesale.
        let held: u64 = self
            .index
            .slots
            .iter()
            .filter(|&&b| b != EMPTY)
            .map(|&b| block_len(size, b) as u64)
            .sum();
        if same && (held > limit || current > limit) {
            let keep = retention_keep(&self.index.slots, &self.index.recent, limit);
            if !self.compact(&keep) {
                self.enabled = false;
                return false;
            }
            needs_commit = true;
        }
        self.lookup = self
            .index
            .slots
            .iter()
            .enumerate()
            .filter(|(_, b)| **b != EMPTY)
            .map(|(i, &b)| (b, i))
            .collect();
        self.free_slots = self.index.slots.iter().enumerate()
            .filter_map(|(slot, &block)| (block == EMPTY).then_some(slot)).collect();
        self.cached_bytes = self
            .lookup
            .keys()
            .map(|&block| block_len(size, block) as u64)
            .sum();
        self.enabled = true;
        self.dirty = needs_commit as usize;
        // An unchanged, validated warm entry is already durable. Avoid re-syncing
        // a potentially multi-gigabyte file just to open the same media.
        if self.commit(Barrier::Configure, self.index.slots.len() as u64).is_err() {
            self.enabled = false;
            return false;
        }
        self.store(0, first, None);
        // Persist identity before any remaining data can be used by another session.
        // (Not mergeable with the commit above: until the repaired/empty index above is
        // durable, a crash after `store(0)` writes into a hole could let that hole's old
        // mapping validate again against the new file length, serving block 0 as another block.)
        if self.commit(Barrier::Configure, self.index.slots.len() as u64).is_err() {
            self.enabled = false;
        }
        if self.enabled {
            self.pin();
        }
        self.enabled
    }

    /// Marks this entry as the most recently played one: prune() never evicts it (see prune), so
    /// closing an episode keeps its cache for an instant resume next session, within the caps.
    fn pin(&self) {
        if let Some(name) = self.dir.file_name() {
            let _ = fs::write(self.root.join("pinned"), name.to_string_lossy().as_bytes());
        }
    }

    /// Rewrite the kept blocks to the front of the same data file, in slot order, then truncate
    /// away the dropped tail and holes. Copying forward is safe in place: a kept block's target
    /// slot is never ahead of its source slot, and each block is buffered before its target is
    /// written. The on-disk index is only replaced once the file matches it and has been synced:
    /// the partial index persisted below empties every destination slot, and configure's following
    /// `commit` syncs the copies and truncation before writing the final index; mappings past a
    /// truncated end are dropped by the length check on the next open. The entry lock means no
    /// other session can read the file meanwhile.
    fn compact(&mut self, keep: &[bool]) -> bool {
        let size = self.index.size;
        let original = self.index.slots.clone();
        let mut buf = vec![0u8; BLOCK];
        let mut slots: Vec<u64> = Vec::with_capacity(keep.iter().filter(|&&k| k).count());
        // Persist an index that does not point at any destination slot about to be overwritten.
        // If power is lost before the final index commit, the remaining old mappings are safe.
        let mut target = 0;
        for (slot, &b) in original.iter().enumerate() {
            if b == EMPTY || !keep[slot] { continue; }
            if target != slot { self.index.slots[target] = EMPTY; }
            target += 1;
        }
        self.dirty = 1;
        if self.commit(Barrier::Compact, self.index.slots.len() as u64).is_err() { return false; }
        for (slot, &b) in original.iter().enumerate() {
            if b == EMPTY || !keep[slot] {
                continue;
            }
            let target = slots.len();
            if target != slot {
                let len = block_len(size, b);
                if self
                    .file
                    .seek(SeekFrom::Start(slot as u64 * BLOCK as u64))
                    .and_then(|_| self.file.read_exact(&mut buf[..len]))
                    .is_err()
                {
                    return false;
                }
                if self
                    .file
                    .seek(SeekFrom::Start(target as u64 * BLOCK as u64))
                    .and_then(|_| self.file.write_all(&buf[..len]))
                    .is_err()
                {
                    return false;
                }
            }
            slots.push(b);
        }
        let end = slots.last().map_or(0, |&b| {
            (slots.len() as u64 - 1) * BLOCK as u64 + block_len(size, b) as u64
        });
        // That final commit's persist_index syncs these copies/truncation before replacing
        // index.json; syncing here too would flush the same file twice back to back.
        if self.file.set_len(end).is_err() {
            return false;
        }
        self.index.slots = slots;
        let retained: HashSet<_> = self.index.slots.iter().copied().collect();
        self.index.recent.retain(|b| retained.contains(b));
        true
    }

    fn lookup(&mut self, block: u64, buf: &mut [u8]) -> usize {
        if !self.enabled { return 0; }
        let Some(&slot) = self.lookup.get(&block) else { return 0 };
        let len = block_len(self.index.size, block);
        if len == 0 || buf.len() < len { return 0; }
        if self.file.seek(SeekFrom::Start(slot as u64 * BLOCK as u64)).and_then(|_| self.file.read_exact(&mut buf[..len])).is_err() {
            // Make the invalid slot unavailable before it can be reused.
            self.lookup.remove(&block);
            self.index.recent.retain(|&b| b != block);
            self.cached_bytes = self.cached_bytes.saturating_sub(len as u64);
            self.index.slots[slot] = EMPTY;
            self.free_slots.insert(slot);
            self.dirty += 1;
            if self.commit(Barrier::Lookup, block).is_err() { self.enabled = false; }
            return 0;
        }
        len
    }

    fn evictable(&self, block: u64, runway: Option<(u64, u64)>) -> bool {
        let head_bytes = (self.limit_bytes / 8).max(BLOCK as u64);
        // Keep the compressed RAM queue and the immediate rewind region on disk too.
        const BEHIND: u64 = (192 << 20) / BLOCK as u64;
        block.saturating_mul(BLOCK as u64) >= head_bytes
            && self.lookup.contains_key(&block)
            && runway.is_none_or(|(position, limit)| block < position.saturating_sub(BEHIND) || block >= limit)
    }

    fn can_prefetch(&self, block: u64, position: u64, end: u64) -> bool {
        if !self.enabled { return false; }
        let len = block_len(self.index.size, block) as u64;
        if len == 0 { return false; }
        let slot_fits = |i: usize| i as u64 * BLOCK as u64 + len <= self.limit_bytes;
        self.free_slots.first().is_some_and(|&i| slot_fits(i))
            || (slot_fits(self.index.slots.len()) && free_bytes(&self.root) >= FREE_RESERVE + BLOCK as u64)
            || self.index.recent.iter().any(|&b| self.evictable(b, Some((position, end))))
    }

    fn store(&mut self, block: u64, buf: &[u8], runway: Option<(u64, u64)>) {
        if !self.enabled
            || buf.is_empty()
            || buf.len() != block_len(self.index.size, block)
            || self.lookup.contains_key(&block)
        {
            return;
        }
        // Byte cap reached: roll the window instead of stopping. Evict the oldest fetched blocks
        // outside the protected head (blocks starting within the first eighth of the cap, by
        // block number) to make room, so the head stays for instant opens and intros while the
        // most recently fetched tail follows playback. A far rewind into an evicted block simply
        // redownloads it (and evicts in turn); reads always still come from the provider as usual.
        let limit = self.limit_bytes;
        let slot_fits = |i: usize| i as u64 * BLOCK as u64 + buf.len() as u64 <= limit;
        let has_slot = self.free_slots.first().is_some_and(|&i| slot_fits(i));
        let can_append = self.index.slots.len() as u64 * BLOCK as u64 + buf.len() as u64 <= self.limit_bytes;
        if self.cached_bytes + buf.len() as u64 > self.limit_bytes || (!has_slot && (!can_append || free_bytes(&self.root) < FREE_RESERVE + BLOCK as u64)) {
            // Invalidate a small batch durably before reusing their physical slots. A crash
            // after writing new data cannot expose an old block index pointing at those bytes.
            let evictions: Vec<u64> = self.index.recent.iter().copied()
                .filter(|&b| self.evictable(b, runway))
                .take(32).collect();
            if evictions.is_empty() { self.skipped_stores = self.skipped_stores.saturating_add(1); return; }
            for b in &evictions {
                if let Some(slot) = self.lookup.remove(b) {
                    self.index.slots[slot] = EMPTY;
                    self.free_slots.insert(slot);
                    self.cached_bytes = self.cached_bytes.saturating_sub(block_len(self.index.size, *b) as u64);
                }
            }
            self.index.recent.retain(|b| !evictions.contains(b));
            self.dirty += 1;
            if self.commit(Barrier::Evict, evictions.len() as u64).is_err() { self.enabled = false; return; }
        }
        let slot = if let Some(i) = self.free_slots.first().copied().filter(|&i| slot_fits(i)) {
            self.free_slots.remove(&i);
            i
        } else {
            // Appending extends the physical file; keep that end within the cap too.
            if self.index.slots.len() as u64 * BLOCK as u64 + buf.len() as u64 > self.limit_bytes {
                self.skipped_stores = self.skipped_stores.saturating_add(1);
                return;
            }
            if free_bytes(&self.root) < FREE_RESERVE + BLOCK as u64 {
                self.skipped_stores = self.skipped_stores.saturating_add(1);
                self.low_disk_skips = self.low_disk_skips.saturating_add(1);
                return;
            }
            self.index.slots.push(EMPTY);
            self.index.slots.len() - 1
        };
        if self
            .file
            .seek(SeekFrom::Start(slot as u64 * BLOCK as u64))
            .and_then(|_| self.file.write_all(buf))
            .is_err()
        {
            self.enabled = false;
            return;
        }
        self.index.slots[slot] = block;
        self.index.recent.push(block);
        self.lookup.insert(block, slot);
        self.cached_bytes += buf.len() as u64;
        self.dirty += 1;
        if (self.dirty >= 64 || self.saved.elapsed() >= Duration::from_secs(15))
            && self.commit_later().is_err()
        {
            self.enabled = false;
        }
    }

    /// Wait for (or check) the one outstanding snapshot. A slot cannot be reused
    /// until that snapshot has finished and its invalidation is durable.
    fn finish_commit(&mut self, wait: bool) -> std::io::Result<bool> {
        if !wait && self.pending_commit.as_ref().is_some_and(|job| !job.is_finished()) {
            return Ok(false);
        }
        if let Some(job) = self.pending_commit.take() {
            let started = Instant::now();
            let joined = job.join().map_err(|_| std::io::Error::other("video cache commit worker panicked"));
            let waited = started.elapsed();
            let timings = joined??;
            // Attribute the background commit its own persist time (which can be much
            // larger than the join wait when it already finished); a slow background
            // fsync must not be hidden by a fast join. The join wait is logged separately.
            let elapsed = timings.total().max(waited);
            self.record_barrier(Barrier::Routine, elapsed, 0, Some(waited), Some(timings));
        }
        Ok(true)
    }

    fn record_barrier(&mut self, kind: Barrier, elapsed: Duration, context: u64, wait: Option<Duration>,
                      timings: Option<PersistTimings>) {
        let stat = &mut self.barriers[kind.index()];
        stat.record(elapsed);
        if barrier_is_slow(elapsed) && cache_log_enabled() {
            let phases = barrier_phases(wait, timings);
            eprintln!("jasktv cache barrier {} {:.1} ms ctx={} calls={} avg={:.1} ms max={:.1} ms{}",
                kind.label(), elapsed.as_secs_f64() * 1000.0, context, stat.calls,
                stat.total_us as f64 / stat.calls.max(1) as f64 / 1000.0, stat.max_us as f64 / 1000.0, phases);
        }
    }

    /// Routine durability runs off the demux thread. More stores can append or fill
    /// already invalidated slots while this snapshot is being persisted.
    fn commit_later(&mut self) -> std::io::Result<()> {
        if !self.finish_commit(false)? || self.dirty == 0 { return Ok(()); }
        let data = self.file.try_clone()?;
        let dir = self.dir.clone();
        let index = self.index.clone();
        self.pending_commit = Some(std::thread::Builder::new().name("video-cache-commit".into())
            .spawn(move || persist_index(&data, &dir, &index))?);
        self.saved = Instant::now();
        self.dirty = 0;
        Ok(())
    }

    /// Synchronous barrier for identity changes, invalidation before reuse, and close.
    /// `context` is per-kind detail for the timing log (slots, evictions, block).
    fn commit(&mut self, kind: Barrier, context: u64) -> std::io::Result<()> {
        let started = Instant::now();
        self.finish_commit(true)?;
        let waited = started.elapsed();
        if self.dirty == 0 {
            if cache_log_enabled() {
                eprintln!("jasktv cache barrier {} clean ctx={} wait={:.1} ms", kind.label(), context, waited.as_secs_f64() * 1000.0);
            }
            return Ok(());
        }
        let result = persist_index(&self.file, &self.dir, &self.index);
        let elapsed = started.elapsed();
        match result {
            Ok(timings) => self.record_barrier(kind, elapsed, context, Some(waited), Some(timings)),
            Err(e) => { self.record_barrier(kind, elapsed, context, Some(waited), None); return Err(e); }
        }
        self.saved = Instant::now();
        self.dirty = 0;
        Ok(())
    }
}

/// Phase breakdown for a slow barrier's log line: the persist phases and the time
/// spent waiting for a previous background commit to be joined.
fn barrier_phases(wait: Option<Duration>, timings: Option<PersistTimings>) -> String {
    let mut out = String::new();
    if let Some(t) = timings {
        out.push_str(&format!(" sync_data={:.1}ms index={:.1}ms rename={:.1}ms",
            t.sync_data.as_secs_f64() * 1000.0, t.index.as_secs_f64() * 1000.0, t.rename.as_secs_f64() * 1000.0));
    }
    if let Some(w) = wait {
        out.push_str(&format!(" wait={:.1}ms", w.as_secs_f64() * 1000.0));
    }
    out
}

fn persist_index(data: &File, dir: &Path, index: &Index) -> std::io::Result<PersistTimings> {
    let started = Instant::now();
    data.sync_data()?;
    let sync_data = started.elapsed();
    let started = Instant::now();
    let tmp = dir.join("index.tmp");
    let mut file = File::create(&tmp)?;
    // Serialize in memory first: serde_json::to_writer directly to a File issues
    // thousands of tiny writes, which measured ~110 ms on Windows (Defender/filter
    // path) for a full-size index vs ~2 ms for one write_all of the same bytes.
    // Same bytes, same order (sync_all before rename): durability is unchanged.
    let bytes = serde_json::to_vec(index)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    let index_phase = started.elapsed();
    let started = Instant::now();
    fs::rename(tmp, dir.join("index.json"))?;
    Ok(PersistTimings { sync_data, index: index_phase, rename: started.elapsed() })
}

impl Drop for DiskCache {
    fn drop(&mut self) {
        if self.enabled { self.pin(); let _ = self.commit(Barrier::Close, self.index.slots.len() as u64); }
        // Even after a cache error, finish the worker before releasing the entry lock.
        let _ = self.finish_commit(true);
        if cache_log_enabled() {
            for kind in BARRIERS {
                let s = self.barriers[kind.index()];
                if s.calls > 0 {
                    eprintln!("jasktv cache barriers {} calls={} avg={:.1} ms max={:.1} ms skipped_stores={} low_disk_skips={}",
                        kind.label(), s.calls, s.total_us as f64 / s.calls as f64 / 1000.0,
                        s.max_us as f64 / 1000.0, self.skipped_stores, self.low_disk_skips);
                }
            }
        }
    }
}

/// Which occupied slots survive a shrink to `limit`: the head first (lowest block numbers, up to
/// a quarter of the cap — instant open and intros), then the most recently fetched (highest slot
/// indices — where playback stopped). Costed by the BLOCK stride a kept slot occupies in the
/// compacted file, so the result's physical length fits `limit`, not just its logical bytes.
/// When everything held already fits, both passes together keep all of it.
fn retention_keep(slots: &[u64], recent: &[u64], limit: u64) -> Vec<bool> {
    let mut keep = vec![false; slots.len()];
    let stride = BLOCK as u64;
    let mut head_budget = limit / 8;
    let mut by_block: Vec<usize> = (0..slots.len()).filter(|&i| slots[i] != EMPTY).collect();
    by_block.sort_by_key(|&i| slots[i]);
    for i in by_block {
        if stride <= head_budget {
            keep[i] = true;
            head_budget -= stride;
        }
    }
    let mut tail_budget = limit - limit / 8;
    let by_block: HashMap<_, _> = slots.iter().enumerate().map(|(i, &b)| (b, i)).collect();
    for &b in recent.iter().rev() {
        let Some(&i) = by_block.get(&b) else { continue };
        if slots[i] == EMPTY || keep[i] {
            continue;
        }
        if stride <= tail_budget {
            keep[i] = true;
            tail_budget -= stride;
        }
    }
    keep
}

fn block_len(size: u64, block: u64) -> usize {
    size.saturating_sub(block.saturating_mul(BLOCK as u64)).min(BLOCK as u64) as usize
}

#[cfg(windows)]
fn free_bytes(path: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    use windows::{core::PCWSTR, Win32::Storage::FileSystem::GetDiskFreeSpaceExW};
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut available = 0;
    unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut available), None, None) }
        .map(|_| available).unwrap_or(0)
}

#[cfg(not(windows))]
fn free_bytes(_: &Path) -> u64 { u64::MAX }

/// Evict only inactive entries in this dedicated cache, least recently used first. The pinned
/// (most recently played) entry is exempt from deletion: closing an episode keeps its cache so
/// resuming it next session is instant, within the entry/total caps. The active entry is exempt
/// too (its lock is held here), and it is also excluded from the returned total: the caller's
/// budget already reserved the active entry's own allowance, so counting its existing bytes
/// here would double-count them and shrink its limit (or evict neighbours needlessly).
fn prune(root: &Path, active: &Path, budget: u64) -> u64 {
    let pinned = fs::read_to_string(root.join("pinned")).unwrap_or_default();
    let pinned = pinned.trim();
    let pinned = (pinned.len() == 64 && pinned.bytes().all(|b| b.is_ascii_hexdigit())
        && fs::metadata(root.join(pinned).join("data")).is_ok_and(|m| m.len() <= ENTRY_LIMIT))
        .then_some(pinned)
        .unwrap_or("");
    let active_name = active
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut entries: Vec<_> = fs::read_dir(root)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let name = e.file_name();
            let name = name.to_str()?;
            if path == active
                || name == pinned
                || name.len() != 64
                || !name.bytes().all(|b| b.is_ascii_hexdigit())
                || !e.file_type().ok()?.is_dir()
            {
                return None;
            }
            let data = fs::metadata(path.join("data")).ok()?;
            let used = fs::metadata(path.join("index.json"))
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            Some((used, data.len(), path))
        })
        .collect();
    entries.sort_by_key(|(used, _, _)| *used);
    // The pinned entry counts against the budget only when it is some other entry: when the
    // pinned entry is the active one, its bytes are already covered by the caller's own
    // allowance (see above), and counting them here double-counts them.
    let pinned_bytes = if pinned.is_empty() || pinned == active_name {
        0
    } else {
        fs::metadata(root.join(pinned).join("data"))
            .map(|m| m.len())
            .unwrap_or(0)
    };
    let mut total = entries.iter().map(|(_, bytes, _)| *bytes).sum::<u64>() + pinned_bytes;
    for (_, bytes, path) in entries {
        if total <= budget {
            break;
        }
        let Ok(lock) = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path.join("lock"))
        else {
            continue;
        };
        if lock.try_lock().is_err() {
            continue;
        }
        if fs::remove_file(path.join("data")).is_ok() {
            let _ = fs::remove_file(path.join("index.json"));
            total = total.saturating_sub(bytes);
        }
    }
    total
}

// SAFETY: FFmpeg calls these only from its demux thread (or the opening thread before it starts).
// The owning Box stays alive until jp_close joins that thread.
extern "C" fn configure(ctx: *mut c_void, size: i64, data: *const u8, len: i32) -> i32 {
    if size <= 0 || len <= 0 { return 0; }
    let cache = unsafe { &mut *ctx.cast::<DiskCache>() };
    let bytes = unsafe { std::slice::from_raw_parts(data, len as usize) };
    cache.configure(size as u64, bytes) as i32
}

extern "C" fn lookup(ctx: *mut c_void, block: i64, data: *mut u8, len: i32) -> i32 {
    if block < 0 || len <= 0 { return 0; }
    let cache = unsafe { &mut *ctx.cast::<DiskCache>() };
    let buf = unsafe { std::slice::from_raw_parts_mut(data, len as usize) };
    cache.lookup(block as u64, buf) as i32
}

extern "C" fn store(ctx: *mut c_void, block: i64, data: *const u8, len: i32, position: i64, end: i64) {
    if block < 0 || len <= 0 { return; }
    let cache = unsafe { &mut *ctx.cast::<DiskCache>() };
    let buf = unsafe { std::slice::from_raw_parts(data, len as usize) };
    let runway = (position >= 0 && end >= position).then_some((position as u64, end as u64));
    cache.store(block as u64, buf, runway);
}

extern "C" fn has(ctx: *mut c_void, block: i64) -> i32 {
    let cache = unsafe { &*ctx.cast::<DiskCache>() };
    (cache.enabled && block >= 0 && cache.lookup.contains_key(&(block as u64))) as i32
}

extern "C" fn can_prefetch(ctx: *mut c_void, block: i64, position: i64, end: i64) -> i32 {
    let cache = unsafe { &*ctx.cast::<DiskCache>() };
    (block >= 0 && position >= 0 && end >= position && cache.can_prefetch(block as u64, position as u64, end as u64)) as i32
}

extern "C" fn bytes(ctx: *mut c_void) -> i64 {
    let cache = unsafe { &*ctx.cast::<DiskCache>() };
    if !cache.enabled { return 0; }
    cache.cached_bytes as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn barrier_stat_accumulates() {
        let mut stat = BarrierStat::default();
        stat.record(Duration::from_millis(2));
        stat.record(Duration::from_millis(5));
        assert_eq!(stat.calls, 2);
        assert_eq!(stat.total_us, 7_000);
        assert_eq!(stat.max_us, 5_000);
        stat.record(Duration::from_millis(1));
        assert_eq!(stat.max_us, 5_000);
    }

    #[test]
    fn barrier_labels_cover_every_kind() {
        for (i, kind) in BARRIERS.iter().enumerate() {
            assert_eq!(kind.index(), i);
            assert!(!kind.label().is_empty());
        }
    }

    #[test]
    fn slow_barrier_threshold_boundary() {
        assert!(!barrier_is_slow(Duration::ZERO));
        assert!(!barrier_is_slow(Duration::from_millis(3)));
        assert!(barrier_is_slow(Duration::from_millis(4)));
        assert!(barrier_is_slow(Duration::from_secs(1)));
    }

    #[test]
    fn persist_timings_total_is_phase_sum() {
        let t = PersistTimings {
            sync_data: Duration::from_millis(1),
            index: Duration::from_millis(2),
            rename: Duration::from_millis(3),
        };
        assert_eq!(t.total(), Duration::from_millis(6));
    }

    #[test]
    fn barrier_phases_report_persist_and_wait() {
        let t = PersistTimings {
            sync_data: Duration::from_millis(1),
            index: Duration::from_millis(2),
            rename: Duration::from_millis(3),
        };
        let phases = barrier_phases(Some(Duration::from_millis(4)), Some(t));
        assert!(phases.contains("sync_data=1.0ms"), "{phases}");
        assert!(phases.contains("index=2.0ms"), "{phases}");
        assert!(phases.contains("rename=3.0ms"), "{phases}");
        assert!(phases.contains("wait=4.0ms"), "{phases}");
        assert_eq!(barrier_phases(None, None), "");
    }

    #[test]
    fn persist_index_writes_index_atomically() {
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("jasktv-cache-test-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let data = File::create(dir.join("data")).unwrap();
        let index = Index { size: 42, fingerprint: "abc".into(), slots: vec![0], recent: vec![0] };
        let timings = persist_index(&data, &dir, &index).unwrap();
        assert!(dir.join("index.json").is_file());
        assert!(!dir.join("index.tmp").exists());
        let _ = timings.total();
        let _ = fs::remove_dir_all(&dir);
    }
}

extern "C" fn remote_open(context: *mut c_void, url: *const std::ffi::c_char) -> i32 {
    // SAFETY: jp.c passes back the DiskCache of `hooks`, on the one thread that uses it, and a C string.
    let (cache, url) = unsafe { (&mut *context.cast::<DiskCache>(), std::ffi::CStr::from_ptr(url)) };
    cache.remote = url.to_str().ok().and_then(|url| crate::remote::Remote::new(url, crate::remote::USER_AGENT));
    i32::from(cache.remote.is_some())
}

extern "C" fn remote_head(context: *mut c_void) -> i64 {
    // SAFETY: as in `remote_open`.
    let cache = unsafe { &mut *context.cast::<DiskCache>() };
    let Some(remote) = &mut cache.remote else { return -1 };
    match remote.head(0) {
        Ok(_) => remote.size().map_or(0, |size| size as i64),
        // Let go of the connection too: the other way of playing needs it.
        Err(_) => { cache.remote = None; -1 }
    }
}

extern "C" fn remote_read(context: *mut c_void, at: i64, buf: *mut u8, len: i32) -> i32 {
    // SAFETY: as in `remote_open`; `buf` has room for `len` bytes.
    let (cache, buf) = unsafe { (&mut *context.cast::<DiskCache>(), std::slice::from_raw_parts_mut(buf, len.max(0) as usize)) };
    match cache.remote.as_mut().map(|r| r.read(at.max(0) as u64, buf)) {
        Some(Ok(crate::remote::Got::Bytes(n))) => n as i32,
        Some(Ok(crate::remote::Got::Waiting)) => 0,
        Some(Ok(crate::remote::Got::End)) => -1,
        _ => -2,
    }
}
