//! A torrent's files on disk, and which pieces of them are here. They're written where they belong at once, in files that
//! take only the room of what's in them.
use crate::meta::{sha1, Meta};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub struct Store { pub meta: Arc<Meta>, dir: PathBuf, open: Mutex<Vec<Option<Arc<File>>>> }

impl Store {
    /// `dir`: the torrent's own folder.
    pub fn new(dir: &Path, meta: Arc<Meta>) -> Store { Store { open: Mutex::new(vec![None; meta.files.len()]), dir: dir.to_path_buf(), meta } }

    fn file(&self, i: usize, write: bool) -> std::io::Result<Arc<File>> {
        let mut open = self.open.lock().unwrap();
        if let Some(f) = &open[i] { return Ok(f.clone()); }
        let at = self.dir.join("data").join(&self.meta.files[i].path);
        let there = at.is_file();
        if !there && !write { return Err(std::io::ErrorKind::NotFound.into()); }
        if let Some(p) = at.parent() { std::fs::create_dir_all(p)?; }
        let f = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&at)?;
        if !there { sparse(&f); }
        if open.iter().flatten().count() > 64 { open.fill(None); }
        let f = Arc::new(f);
        open[i] = Some(f.clone());
        Ok(f)
    }

    pub fn read(&self, at: u64, mut to: &mut [u8]) -> std::io::Result<()> {
        for (i, from, len) in self.meta.parts(at, to.len()) {
            let (part, rest) = to.split_at_mut(len);
            if self.meta.files[i].filler { part.fill(0); } else { read_at(&*self.file(i, false)?, part, from)?; }
            to = rest;
        }
        Ok(())
    }

    fn write(&self, at: u64, mut data: &[u8]) -> std::io::Result<()> {
        for (i, from, len) in self.meta.parts(at, data.len()) {
            let (part, rest) = data.split_at(len);
            if !self.meta.files[i].filler { write_at(&*self.file(i, true)?, part, from)?; }
            data = rest;
        }
        Ok(())
    }

    /// Checks a piece and keeps it if it's right.
    pub fn keep(&self, piece: u32, data: &[u8]) -> std::io::Result<bool> {
        if sha1(data) != self.meta.hashes[piece as usize] { return Ok(false); }
        self.write(u64::from(piece) * u64::from(self.meta.piece_len), data).map(|()| true)
    }

    /// Whether a piece on disk is what it should be.
    pub fn right(&self, piece: u32) -> bool {
        let mut b = vec![0; self.meta.size(piece) as usize];
        self.read(u64::from(piece) * u64::from(self.meta.piece_len), &mut b).is_ok() && sha1(&b) == self.meta.hashes[piece as usize]
    }

    /// Lets go of its files: they can be deleted then.
    pub fn close(&self) { self.open.lock().unwrap().fill(None); }
}

#[cfg(unix)]
fn read_at(f: &File, b: &mut [u8], at: u64) -> std::io::Result<()> { std::os::unix::fs::FileExt::read_exact_at(f, b, at) }
#[cfg(unix)]
fn write_at(f: &File, b: &[u8], at: u64) -> std::io::Result<()> { std::os::unix::fs::FileExt::write_all_at(f, b, at) }
#[cfg(unix)]
fn sparse(_: &File) {}

#[cfg(windows)]
fn read_at(f: &File, mut b: &mut [u8], mut at: u64) -> std::io::Result<()> {
    while !b.is_empty() {
        let n = std::os::windows::fs::FileExt::seek_read(f, b, at)?;
        if n == 0 { return Err(std::io::ErrorKind::UnexpectedEof.into()); }
        b = &mut b[n..];
        at += n as u64;
    }
    Ok(())
}
#[cfg(windows)]
fn write_at(f: &File, mut b: &[u8], mut at: u64) -> std::io::Result<()> {
    while !b.is_empty() { let n = std::os::windows::fs::FileExt::seek_write(f, b, at)?; b = &b[n..]; at += n as u64; }
    Ok(())
}
/// Without this, Windows writes everything before a far part first: a jump to the end of a film would write the whole film.
#[cfg(windows)]
fn sparse(f: &File) {
    #[link(name = "kernel32")]
    extern "system" { fn DeviceIoControl(h: *mut core::ffi::c_void, code: u32, i: *const core::ffi::c_void, il: u32, o: *mut core::ffi::c_void, ol: u32, n: *mut u32, w: *mut core::ffi::c_void) -> i32; }
    let mut n = 0;
    // SAFETY: the handle is open, FSCTL_SET_SPARSE takes and gives nothing, and `n` outlives the call.
    unsafe { DeviceIoControl(std::os::windows::io::AsRawHandle::as_raw_handle(f).cast(), 0x900C4, core::ptr::null(), 0, core::ptr::null_mut(), 0, &mut n, core::ptr::null_mut()); }
}

/// What's kept beside the data, to go on with another time: what the torrent holds, who tracks it, and the pieces that are
/// here. When that was last written is when it was last watched.
pub struct Saved { pub info: Vec<u8>, pub trackers: Vec<String>, pub have: Vec<bool> }

pub fn load(dir: &Path) -> Option<Saved> {
    let info = std::fs::read(dir.join("info")).ok()?;
    let trackers = std::fs::read_to_string(dir.join("trackers")).unwrap_or_default().lines().map(String::from).collect();
    let have = std::fs::read(dir.join("have")).unwrap_or_default().iter().flat_map(|b| (0..8).map(move |i| b & (0x80 >> i) != 0)).collect();
    Some(Saved { info, trackers, have })
}

pub fn save_info(dir: &Path, info: &[u8], trackers: &[String]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join("trackers"), trackers.join("\n"))?;
    std::fs::write(dir.join("info.new"), info)?;
    std::fs::rename(dir.join("info.new"), dir.join("info"))
}

pub fn bits(have: impl Iterator<Item = bool>, count: usize) -> Vec<u8> {
    let mut b = vec![0u8; count.div_ceil(8)];
    for (i, h) in have.enumerate().take(count) { if h { b[i / 8] |= 0x80 >> (i % 8); } }
    b
}

pub fn save_have(dir: &Path, bits: &[u8]) -> std::io::Result<()> {
    std::fs::write(dir.join("have.new"), bits)?;
    std::fs::rename(dir.join("have.new"), dir.join("have"))
}

/// Every torrent kept in `dir`: its folder, how much it has, and when it was last watched.
pub fn kept(dir: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|f| f.file_name().to_str().is_some_and(|n| n.len() == 40 && n.bytes().all(|b| b.is_ascii_hexdigit()))).map(|f| {
        let at = f.path();
        let when = std::fs::metadata(at.join("have")).or_else(|_| f.metadata()).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        let size = load(&at).and_then(|s| Meta::from_info(&s.info).ok().map(|m| s.have.iter().take(m.hashes.len()).filter(|h| **h).count() as u64 * u64::from(m.piece_len))).unwrap_or(0);
        (at, size, when)
    }).collect()
}
