//! The API's persisted read models. First-view snapshots (small JSON files per page query)
//! are loaded only when that page is requested; the catalogue index is a larger derived
//! artifact validated against its inputs in the background. Both share one version and one
//! atomic-write path.

use serde::{Deserialize, Serialize};
use serde_json::{value::RawValue, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

pub const VERSION: u32 = 1;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn key_hash(key: &str) -> String {
    let digest = Sha256::digest(key.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Canonical endpoint+query key, shared by the server and an embedded client reading views directly.
pub fn key(parts: &[&str], query: &[(&str, &str)]) -> String {
    let mut pairs = query.to_vec();
    pairs.sort();
    let mut key = parts.join("/");
    if !pairs.is_empty() {
        key.push('?');
        for (i, (k, v)) in pairs.into_iter().enumerate() {
            if i > 0 {
                key.push('&');
            }
            key.push_str(k);
            key.push('=');
            key.push_str(v);
        }
    }
    key
}

/// Write a complete file and swap it into place, so a reader never sees a torn cache entry.
pub fn atomic_write_with(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<std::fs::File>) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    {
        let mut w = BufWriter::with_capacity(1 << 20, std::fs::File::create(&tmp)?);
        write(&mut w)?;
        w.flush()?;
    }
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(path);
        std::fs::rename(&tmp, path)?;
    }
    Ok(())
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    atomic_write_with(path, |w| w.write_all(bytes))
}

/// A saved page as its file has it. The page is kept as the text it is: some are megabytes.
#[derive(Serialize, Deserialize)]
struct ViewEnvelope<'a> {
    version: u32,
    #[serde(borrow)]
    key: std::borrow::Cow<'a, str>,
    saved_at: i64,
    #[serde(borrow)]
    body: &'a RawValue,
}

fn envelope(key: &str, saved_at: i64, body: &str) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(&ViewEnvelope { version: VERSION, key: key.into(), saved_at, body: serde_json::from_str(body)? })
}

fn prune_views(dir: &Path) {
    const MAX_FILES: usize = 512;
    const MAX_BYTES: u64 = 64 << 20;
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_file() {
            files.push((meta.modified().ok(), meta.len(), entry.path()));
        }
    }
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if files.len() <= MAX_FILES && total <= MAX_BYTES {
        return;
    }
    files.sort_by_key(|f| f.0);
    let mut count = files.len();
    for (_, len, path) in files {
        if count <= MAX_FILES && total <= MAX_BYTES {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
            count -= 1;
        }
    }
}

/// The file a page is saved in. Live asks for a new window every half hour (`from=`) and its answer runs to 14 MB, so
/// all its windows share one file: only the newest is worth anything, and the key inside says which one it is.
fn view_path(dir: &Path, key: &str) -> PathBuf {
    let name = if key.starts_with("live?") { "live" } else { key };
    dir.join(format!("{}.json", key_hash(name)))
}

/// Live's windows were once a file each, up to 14 MB of them: removes any that aren't the one file they share now.
fn drop_old_windows(dir: &Path) {
    let live = view_path(dir, "live?");
    for path in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| *p != live) {
        let mut start = Vec::new();
        let read = std::fs::File::open(&path).and_then(|f| f.take(64).read_to_end(&mut start));
        if read.is_ok() && String::from_utf8_lossy(&start).starts_with(&format!("{{\"version\":{VERSION},\"key\":\"live?")) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn read_view(dir: &Path, key: &str) -> Option<Value> {
    serde_json::from_str(&read_view_json(dir, key)?).ok()
}

/// Read a saved first view as JSON text without starting core (used by the embedded client).
pub fn read_view_json(dir: &Path, key: &str) -> Option<String> {
    let mut file = std::fs::File::open(view_path(dir, key)).ok()?;
    // Whose it is comes first: Live's windows share a file of megabytes, which is only read when it's the one asked for.
    let start = format!("{{\"version\":{VERSION},\"key\":{},", serde_json::to_string(key).ok()?);
    let mut text = Vec::new();
    (&mut file).take(start.len() as u64).read_to_end(&mut text).ok()?;
    if text != start.as_bytes() {
        return None;
    }
    file.read_to_end(&mut text).ok()?;
    let envelope: ViewEnvelope = serde_json::from_slice(&text).ok()?;
    (envelope.saved_at > 0).then(|| envelope.body.get().to_string())
}

/// Last successful response for each page's first query. A hit is one small file read and
/// parse, independent of the catalogue index, provider files, account or network.
pub struct ViewCache {
    dir: PathBuf,
    seen: Mutex<HashSet<String>>,
    pending: Arc<(Mutex<HashMap<String, String>>, Condvar)>,
}

impl ViewCache {
    pub fn new(dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        let pending: Arc<(Mutex<HashMap<String, String>>, Condvar)> =
            Arc::new((Mutex::new(HashMap::new()), Condvar::new()));
        {
            let pending = pending.clone();
            let dir = dir.clone();
            let _ = std::thread::Builder::new()
                .name("jasktv-view-cache".into())
                .spawn(move || {
                    drop_old_windows(&dir);
                    let (lock, ready) = &*pending;
                    // What each file was last written with, as a hash: the pages themselves can be large.
                    let mut written: HashMap<PathBuf, u64> = HashMap::new();
                    let mut writes = 0usize;
                    loop {
                        let batch = {
                            let mut slots = lock.lock().unwrap();
                            while slots.is_empty() {
                                slots = ready.wait(slots).unwrap();
                            }
                            std::mem::take(&mut *slots)
                        };
                        for (key, body) in batch {
                            let path = view_path(&dir, &key);
                            let hash = {
                                use std::hash::{Hash, Hasher};
                                let mut h = std::hash::DefaultHasher::new();
                                (&key, &body).hash(&mut h);
                                h.finish()
                            };
                            if written.get(&path) == Some(&hash) {
                                continue;
                            }
                            let Ok(bytes) = envelope(&key, now_ms(), &body) else {
                                continue;
                            };
                            if atomic_write(&path, &bytes).is_ok() {
                                written.insert(path, hash);
                                writes += 1;
                                if written.len() > 256 {
                                    written.clear();
                                }
                                if writes % 32 == 0 {
                                    prune_views(&dir);
                                }
                            }
                        }
                    }
                });
        }
        Self {
            dir,
            seen: Mutex::new(HashSet::new()),
            pending,
        }
    }

    /// True the first time this endpoint+query is requested in this process.
    pub fn first_request(&self, key: &str) -> bool {
        self.seen.lock().unwrap().insert(key.to_string())
    }

    pub fn get(&self, key: &str) -> Option<Value> {
        read_view(&self.dir, key)
    }

    pub fn get_text(&self, key: &str) -> Option<String> {
        read_view_json(&self.dir, key)
    }

    pub fn put(&self, key: &str, body: &Value) {
        self.put_text(key, body.to_string());
    }

    /// [`Self::put`] for a page that is JSON text already.
    pub fn put_text(&self, key: &str, body: String) {
        let (lock, ready) = &*self.pending;
        lock.lock().unwrap().insert(key.to_string(), body);
        ready.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_keeps_only_its_newest_window() {
        let dir = std::env::temp_dir().join(format!("jasktv-live-view-{}", std::process::id()));
        let cache = ViewCache::new(dir.clone());
        for from in ["live?from=1000", "live?from=2000"] {
            cache.put(from, &serde_json::json!({ "from": from }));
            for _ in 0..200 {
                if cache.get(from).is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(cache.get(from).unwrap()["from"], from);
        }
        assert!(cache.get("live?from=1000").is_none(), "the old window is gone, not shown for the new one");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_lives_old_windows_are_dropped() {
        let dir = std::env::temp_dir().join(format!("jasktv-old-windows-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let save = |path: PathBuf, key: &str| {
            std::fs::write(path, envelope(key, 1, "null").unwrap()).unwrap();
        };
        save(dir.join("old.json"), "live?from=1000");
        save(view_path(&dir, "live?from=2000"), "live?from=2000");
        save(view_path(&dir, "live/on"), "live/on");
        save(view_path(&dir, "home/movies"), "home/movies");
        drop_old_windows(&dir);
        assert!(!dir.join("old.json").exists());
        for key in ["live?from=2000", "live/on", "home/movies"] {
            assert!(read_view(&dir, key).is_some(), "{key}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A page saved by an earlier version is read as it was, and one of another version, or for another question, isn't.
    #[test]
    fn a_saved_page_is_read_when_it_is_the_one_asked_for() {
        let dir = std::env::temp_dir().join(format!("jasktv-saved-pages-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let key = "home/movies?a=\"b\"&c=\u{e9}";
        let old = serde_json::json!({ "x": [1, "\u{e9}\n"], "y": null });
        #[derive(Serialize)]
        struct Before<'a> { version: u32, key: &'a str, saved_at: i64, body: &'a Value }
        for (version, saved_at, found) in [(VERSION, 5, true), (VERSION + 1, 5, false), (VERSION, 0, false)] {
            std::fs::write(view_path(&dir, key), serde_json::to_vec(&Before { version, key, saved_at, body: &old }).unwrap()).unwrap();
            assert_eq!(read_view(&dir, key), found.then(|| old.clone()));
        }
        std::fs::write(view_path(&dir, "live?from=1"), envelope("live?from=1", 5, "{\"a\":1}").unwrap()).unwrap();
        assert_eq!(read_view_json(&dir, "live?from=1").as_deref(), Some("{\"a\":1}"));
        assert!(read_view_json(&dir, "live?from=11").is_none() && read_view_json(&dir, "live?from=2").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn view_round_trip_and_key_mismatch() {
        let dir = std::env::temp_dir().join(format!(
            "jasktv-view-cache-test-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let cache = ViewCache::new(dir.clone());
        assert!(cache.first_request("home/movies?compact=1"));
        assert!(!cache.first_request("home/movies?compact=1"));
        assert!(cache.get("home/movies?compact=1").is_none());
        let body = serde_json::json!({ "title": "Home", "items": [1, 2, 3] });
        cache.put("home/movies?compact=1", &body);
        let mut got = None;
        for _ in 0..100 {
            if let Some(v) = cache.get("home/movies?compact=1") {
                got = Some(v);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(got, Some(body));
        assert!(
            cache.get("home/shows?compact=1").is_none(),
            "a different key never sees another view"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
