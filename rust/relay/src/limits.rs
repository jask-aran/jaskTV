//! Host keys and what each key's plan allows. The keys are never stored: the file holds their SHA-256, and a presented
//! key is hashed and compared in constant time. What goes out is counted per key and month, and the counts are kept in a
//! small file beside the keys file. This is where paid plans hang later. A limit of 0 means no limit.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use subtle::ConstantTimeEq;

#[derive(Clone, Debug, Deserialize)]
pub struct Plan {
    pub name: String,
    /// The SHA-256 of the host key, in hex.
    pub key_sha256: String,
    #[serde(default)]
    pub max_rooms: u32,
    #[serde(default)]
    pub max_viewers: u32,
    #[serde(default)]
    pub max_bps_in: u64,
    #[serde(default)]
    pub max_bps_out: u64,
    #[serde(default)]
    pub gb_a_month: u64,
}

struct Entry {
    plan: Plan,
    hash: [u8; 32],
    rooms: AtomicU32,
    viewers: AtomicU32,
}

#[derive(Default, Serialize, Deserialize)]
struct Usage {
    month: String,
    out_bytes: HashMap<String, u64>,
}

struct Inner {
    usage: Usage,
    last_save_ms: Option<u64>,
    dirty: bool,
}

pub struct Limits {
    plans: Vec<Entry>,
    file: Option<PathBuf>,
    inner: Mutex<Inner>,
}

#[derive(Clone, Copy)]
enum Count {
    Room,
    Viewer,
}

/// One room or one viewer counted against a plan; it is given back when this is dropped.
pub struct Guard {
    limits: Arc<Limits>,
    plan: usize,
    what: Count,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let e = &self.limits.plans[self.plan];
        let c = match self.what {
            Count::Room => &e.rooms,
            Count::Viewer => &e.viewers,
        };
        c.fetch_sub(1, Ordering::Relaxed);
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<[u8; 32]> {
    let b = s.trim().as_bytes();
    if b.len() != 64 {
        return None;
    }
    let nib = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = nib(b[2 * i])? << 4 | nib(b[2 * i + 1])?;
    }
    Some(out)
}

/// "2026-12" for a time in seconds since 1970 (UTC), by the usual days-to-calendar arithmetic.
pub fn month_of(unix_secs: u64) -> String {
    let z = (unix_secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}")
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Limits {
    /// The keys come from JSON text; the counts are read from and kept in `usage_file` when there is one.
    pub fn from_json(text: &str, usage_file: Option<PathBuf>) -> Result<Limits, String> {
        let plans: Vec<Plan> = serde_json::from_str(text).map_err(|e| format!("keys file: {e}"))?;
        let mut entries = Vec::new();
        for plan in plans {
            let hash = unhex(&plan.key_sha256).ok_or_else(|| format!("keys file: key_sha256 of {:?} is not 64 hex digits", plan.name))?;
            entries.push(Entry { plan, hash, rooms: AtomicU32::new(0), viewers: AtomicU32::new(0) });
        }
        let usage = usage_file
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str::<Usage>(&t).ok())
            .unwrap_or_default();
        Ok(Limits { plans: entries, file: usage_file, inner: Mutex::new(Inner { usage, last_save_ms: None, dirty: false }) })
    }

    /// Reads the keys file; the counts live in the same place with `.usage` added.
    pub fn load(path: &Path) -> Result<Limits, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("keys file: {e}"))?;
        let mut usage = path.as_os_str().to_owned();
        usage.push(".usage");
        Limits::from_json(&text, Some(PathBuf::from(usage)))
    }

    pub fn plan(&self, i: usize) -> &Plan {
        &self.plans[i].plan
    }

    /// Which plan a presented key belongs to. Every entry is compared, so the time taken says nothing about which.
    pub fn authorise(&self, key: &str) -> Option<usize> {
        let h = Sha256::digest(key.as_bytes());
        let mut found = None;
        for (i, e) in self.plans.iter().enumerate() {
            if bool::from(e.hash.as_slice().ct_eq(h.as_slice())) {
                found = Some(i);
            }
        }
        found
    }

    pub fn try_room(self: &Arc<Self>, plan: usize) -> Option<Guard> {
        self.try_count(plan, Count::Room)
    }

    pub fn try_viewer(self: &Arc<Self>, plan: usize) -> Option<Guard> {
        self.try_count(plan, Count::Viewer)
    }

    fn try_count(self: &Arc<Self>, plan: usize, what: Count) -> Option<Guard> {
        let e = self.plans.get(plan)?;
        let (c, max) = match what {
            Count::Room => (&e.rooms, e.plan.max_rooms),
            Count::Viewer => (&e.viewers, e.plan.max_viewers),
        };
        if c.fetch_add(1, Ordering::Relaxed) >= max && max != 0 {
            c.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        Some(Guard { limits: self.clone(), plan, what })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Counts bytes sent to viewers against a key, in the month `now_secs` falls in.
    pub fn add_out(&self, plan: usize, bytes: u64, now_secs: u64) {
        let Some(e) = self.plans.get(plan) else { return };
        let month = month_of(now_secs);
        let mut g = self.lock();
        if g.usage.month != month {
            g.usage = Usage { month, out_bytes: HashMap::new() };
        }
        *g.usage.out_bytes.entry(e.plan.name.clone()).or_insert(0) += bytes;
        g.dirty = true;
    }

    pub fn out_bytes(&self, plan: usize, now_secs: u64) -> u64 {
        let Some(e) = self.plans.get(plan) else { return 0 };
        let g = self.lock();
        if g.usage.month != month_of(now_secs) {
            return 0;
        }
        g.usage.out_bytes.get(&e.plan.name).copied().unwrap_or(0)
    }

    /// True when the key has used up its month.
    pub fn over_month(&self, plan: usize, now_secs: u64) -> bool {
        let Some(e) = self.plans.get(plan) else { return true };
        e.plan.gb_a_month != 0 && self.out_bytes(plan, now_secs) >= e.plan.gb_a_month.saturating_mul(1_000_000_000)
    }

    /// Writes the counts if a minute has passed since the last write (and there is something new).
    pub fn maybe_save(&self, now_ms: u64) {
        {
            let g = self.lock();
            if !g.dirty || g.last_save_ms.map_or(false, |t| now_ms.saturating_sub(t) < 60_000) {
                return;
            }
        }
        self.save(now_ms);
    }

    /// Writes a new file and renames it over the old one, so a crash never leaves half a file.
    pub fn save(&self, now_ms: u64) {
        let Some(path) = &self.file else { return };
        let text = {
            let mut g = self.lock();
            g.last_save_ms = Some(now_ms);
            g.dirty = false;
            match serde_json::to_string(&g.usage) {
                Ok(t) => t,
                Err(_) => return,
            }
        };
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".new");
        let tmp = PathBuf::from(tmp);
        if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(key: &str) -> String {
        hex(&Sha256::digest(key.as_bytes()))
    }

    fn two() -> Arc<Limits> {
        let text = format!(
            r#"[{{"name":"a","key_sha256":"{}","max_rooms":1,"max_viewers":2,"max_bps_in":0,"max_bps_out":0,"gb_a_month":1}},
                {{"name":"b","key_sha256":"{}","max_rooms":5,"max_viewers":0,"max_bps_in":0,"max_bps_out":0,"gb_a_month":0}}]"#,
            sha("key-a"),
            sha("key-b")
        );
        Arc::new(Limits::from_json(&text, None).unwrap())
    }

    #[test]
    fn keys_are_told_apart() {
        let l = two();
        assert_eq!(l.authorise("key-a"), Some(0));
        assert_eq!(l.authorise("key-b"), Some(1));
        assert_eq!(l.authorise("key-c"), None);
        assert_eq!(l.authorise(""), None);
    }

    #[test]
    fn bad_hash_is_refused() {
        assert!(Limits::from_json(r#"[{"name":"x","key_sha256":"abc"}]"#, None).is_err());
        assert!(Limits::from_json("nonsense", None).is_err());
    }

    #[test]
    fn rooms_and_viewers_are_counted_and_given_back() {
        let l = two();
        let r = l.try_room(0).unwrap();
        assert!(l.try_room(0).is_none());
        drop(r);
        assert!(l.try_room(0).is_some());
        let v1 = l.try_viewer(0).unwrap();
        let _v2 = l.try_viewer(0).unwrap();
        assert!(l.try_viewer(0).is_none());
        drop(v1);
        assert!(l.try_viewer(0).is_some());
        // Plan b has no viewer limit.
        let held: Vec<_> = (0..50).filter_map(|_| l.try_viewer(1)).collect();
        assert_eq!(held.len(), 50);
    }

    #[test]
    fn months_are_counted_and_roll_over() {
        assert_eq!(month_of(0), "1970-01");
        assert_eq!(month_of(1_798_675_200), "2026-12");
        assert_eq!(month_of(1_798_675_200 + 31 * 86_400), "2027-01");
        let l = two();
        let dec = 1_798_675_200;
        l.add_out(0, 600_000_000, dec);
        assert!(!l.over_month(0, dec));
        l.add_out(0, 600_000_000, dec + 5);
        assert!(l.over_month(0, dec));
        assert!(!l.over_month(0, dec + 31 * 86_400));
        // Plan b has no monthly limit.
        l.add_out(1, 9_000_000_000_000, dec);
        assert!(!l.over_month(1, dec));
    }

    #[test]
    fn counts_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("zedtv-relay-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("keys.json.usage");
        let text = format!(r#"[{{"name":"a","key_sha256":"{}"}}]"#, sha("k"));
        let l = Limits::from_json(&text, Some(file.clone())).unwrap();
        let now = 1_798_675_200;
        l.add_out(0, 1234, now);
        l.maybe_save(100_000);
        assert!(file.exists());
        // Less than a minute later nothing is written, even with new counts.
        l.add_out(0, 1, now);
        std::fs::remove_file(&file).unwrap();
        l.maybe_save(110_000);
        assert!(!file.exists());
        l.save(120_000);
        let again = Limits::from_json(&text, Some(file.clone())).unwrap();
        assert_eq!(again.out_bytes(0, now), 1235);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
