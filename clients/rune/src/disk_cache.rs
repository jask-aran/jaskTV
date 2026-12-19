//! Persistent compressed byte ranges for a finite remote video. The demuxer owns the callbacks,
//! so fetching into the cache and reading from it use the same provider connection.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

pub const BLOCK: usize = 512 * 1024;
/// Per-file and whole-cache caps: a 10 GiB episode shouldn't quietly keep 10 GiB. Beyond the entry
/// cap, blocks simply aren't stored (playback reads from the provider as usual, rewinds within the
/// stored prefix still hit disk); other entries prune LRU down to the total at each open.
const ENTRY_LIMIT: u64 = 4 << 30;
const TOTAL_LIMIT: u64 = 8 << 30;
const FREE_RESERVE: u64 = 4 << 30;
const EMPTY: u64 = u64::MAX;

#[derive(Default, Serialize, Deserialize)]
struct Index {
    size: u64,
    fingerprint: String,
    // Each position is a fixed-size disk slot. The value names the source block in that slot.
    slots: Vec<u64>,
    next_slot: usize,
}

pub struct DiskCache {
    root: PathBuf,
    dir: PathBuf,
    _lock: File,
    file: File,
    index: Index,
    lookup: HashMap<u64, usize>,
    capacity: usize,
    cached_bytes: u64,
    dirty: usize,
    saved: Instant,
    enabled: bool,
}

#[repr(C)]
pub struct CacheHooks {
    pub context: *mut c_void,
    pub configure: extern "C" fn(*mut c_void, i64, *const u8, i32) -> i32,
    pub lookup: extern "C" fn(*mut c_void, i64, *mut u8, i32) -> i32,
    pub store: extern "C" fn(*mut c_void, i64, *const u8, i32),
    pub has: extern "C" fn(*mut c_void, i64) -> i32,
    pub can_prefetch: extern "C" fn(*mut c_void) -> i32,
    pub bytes: extern "C" fn(*mut c_void) -> i64,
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
            root, dir, _lock: lock, file, index: Index::default(), lookup: HashMap::new(),
            capacity: 0, cached_bytes: 0, dirty: 0, saved: Instant::now(), enabled: false,
        }))
    }

    pub fn hooks(&mut self) -> CacheHooks {
        CacheHooks { context: (self as *mut Self).cast(), configure, lookup, store, has, can_prefetch, bytes }
    }

    fn configure(&mut self, size: u64, first: &[u8]) -> bool {
        if size == 0 || first.len() != BLOCK.min(size as usize) { return false; }
        let fingerprint = format!("{:x}", Sha256::digest(first));
        let mut existing: Index = fs::read(self.dir.join("index.json")).ok()
            .and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let blocks = size.div_ceil(BLOCK as u64);
        let file_len = self.file.metadata().map(|m| m.len()).unwrap_or(0);
        let valid = existing.size == size && existing.fingerprint == fingerprint
            && existing.slots.len() as u64 <= ENTRY_LIMIT / BLOCK as u64
            && existing.slots.iter().enumerate().all(|(slot, &block)| {
                block == EMPTY || (block < blocks && slot as u64 * BLOCK as u64 + block_len(size, block) as u64 <= file_len)
            });
        if !valid {
            if self.file.set_len(0).is_err() { return false; }
            existing = Index { size, fingerprint, ..Default::default() };
        }
        let want = size.min(ENTRY_LIMIT);
        let other = prune(&self.root, &self.dir, TOTAL_LIMIT.saturating_sub(want));
        let current = self.file.metadata().map(|m| m.len()).unwrap_or(0);
        let free_budget = free_bytes(&self.root).saturating_sub(FREE_RESERVE).saturating_add(current);
        let limit = want.min(TOTAL_LIMIT.saturating_sub(other)).min(free_budget);
        self.capacity = (limit / BLOCK as u64).max(u64::from(limit >= size && size > 0)).min(blocks) as usize;
        // Allow a final partial block when the source itself fits in the quota.
        if limit >= size { self.capacity = blocks as usize; }
        if self.capacity == 0 { return false; }
        if existing.slots.len() > self.capacity {
            existing.slots.truncate(self.capacity);
            if self.file.set_len(self.capacity as u64 * BLOCK as u64).is_err() { return false; }
        }
        self.lookup = existing.slots.iter().enumerate().filter(|(_, b)| **b != EMPTY)
            .map(|(i, &b)| (b, i)).collect();
        existing.next_slot %= self.capacity;
        self.index = existing;
        self.cached_bytes = self.lookup.keys().map(|&block| block_len(size, block) as u64).sum();
        self.enabled = true;
        self.dirty = 1;
        if self.commit().is_err() { self.enabled = false; return false; }
        self.store(0, first);
        // Persist identity before any remaining data can be used by another session.
        if self.commit().is_err() { self.enabled = false; }
        self.enabled
    }

    fn lookup(&mut self, block: u64, buf: &mut [u8]) -> usize {
        if !self.enabled { return 0; }
        let Some(&slot) = self.lookup.get(&block) else { return 0 };
        let len = block_len(self.index.size, block);
        if len == 0 || buf.len() < len { return 0; }
        if self.file.seek(SeekFrom::Start(slot as u64 * BLOCK as u64)).and_then(|_| self.file.read_exact(&mut buf[..len])).is_err() {
            // Make the invalid slot unavailable before it can be reused.
            self.lookup.remove(&block);
            self.cached_bytes = self.cached_bytes.saturating_sub(len as u64);
            self.index.slots[slot] = EMPTY;
            self.dirty += 1;
            if self.commit().is_err() { self.enabled = false; }
            return 0;
        }
        len
    }

    fn store(&mut self, block: u64, buf: &[u8]) {
        if !self.enabled || buf.is_empty() || buf.len() != block_len(self.index.size, block) || self.lookup.contains_key(&block) { return; }
        let slot = if self.index.slots.len() < self.capacity {
            if free_bytes(&self.root) < FREE_RESERVE + BLOCK as u64 { return; }
            self.index.slots.push(EMPTY);
            self.index.slots.len() - 1
        } else {
            // Slots full: keep everything already loaded for this file. Evicting its earliest blocks
            // (round-robin from slot 0) is exactly what makes a far rewind redownload; instead new
            // blocks simply aren't cached this play (reads still come from the provider as usual).
            // Other entries still prune LRU in configure/prune, above this entry's budget.
            return;
        };
        if self.file.seek(SeekFrom::Start(slot as u64 * BLOCK as u64)).and_then(|_| self.file.write_all(buf)).is_err() {
            self.enabled = false;
            return;
        }
        self.index.slots[slot] = block;
        self.lookup.insert(block, slot);
        self.cached_bytes += buf.len() as u64;
        self.dirty += 1;
        if (self.dirty >= 64 || self.saved.elapsed() >= Duration::from_secs(15)) && self.commit().is_err() {
            self.enabled = false;
        }
    }

    fn commit(&mut self) -> std::io::Result<()> {
        if self.dirty == 0 { return Ok(()); }
        self.file.sync_data()?;
        let tmp = self.dir.join("index.tmp");
        let mut file = File::create(&tmp)?;
        serde_json::to_writer(&mut file, &self.index)?;
        file.sync_all()?;
        drop(file);
        fs::rename(tmp, self.dir.join("index.json"))?;
        self.saved = Instant::now();
        self.dirty = 0;
        Ok(())
    }
}

impl Drop for DiskCache {
    fn drop(&mut self) {
        if self.enabled { let _ = self.commit(); }
    }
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

/// Evict only inactive entries in this dedicated cache, least recently used first.
fn prune(root: &Path, active: &Path, budget: u64) -> u64 {
    let mut entries: Vec<_> = fs::read_dir(root).ok().into_iter().flatten().flatten().filter_map(|e| {
        let path = e.path();
        let name = e.file_name();
        let name = name.to_str()?;
        if path == active || name.len() != 64 || !name.bytes().all(|b| b.is_ascii_hexdigit()) || !e.file_type().ok()?.is_dir() { return None; }
        let data = fs::metadata(path.join("data")).ok()?;
        let used = fs::metadata(path.join("index.json")).ok().and_then(|m| m.modified().ok()).unwrap_or(SystemTime::UNIX_EPOCH);
        Some((used, data.len(), path))
    }).collect();
    entries.sort_by_key(|(used, _, _)| *used);
    let mut total = entries.iter().map(|(_, bytes, _)| *bytes).sum::<u64>();
    for (_, bytes, path) in entries {
        if total <= budget { break; }
        let Ok(lock) = OpenOptions::new().read(true).write(true).open(path.join("lock")) else { continue };
        if lock.try_lock().is_err() { continue; }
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

extern "C" fn store(ctx: *mut c_void, block: i64, data: *const u8, len: i32) {
    if block < 0 || len <= 0 { return; }
    let cache = unsafe { &mut *ctx.cast::<DiskCache>() };
    let buf = unsafe { std::slice::from_raw_parts(data, len as usize) };
    cache.store(block as u64, buf);
}

extern "C" fn has(ctx: *mut c_void, block: i64) -> i32 {
    let cache = unsafe { &*ctx.cast::<DiskCache>() };
    (cache.enabled && block >= 0 && cache.lookup.contains_key(&(block as u64))) as i32
}

extern "C" fn can_prefetch(ctx: *mut c_void) -> i32 {
    let cache = unsafe { &*ctx.cast::<DiskCache>() };
    // A background operation never evicts already-downloaded media.
    (cache.enabled && cache.index.slots.len() < cache.capacity && free_bytes(&cache.root) >= FREE_RESERVE + BLOCK as u64) as i32
}

extern "C" fn bytes(ctx: *mut c_void) -> i64 {
    let cache = unsafe { &*ctx.cast::<DiskCache>() };
    if !cache.enabled { return 0; }
    cache.cached_bytes as i64
}
