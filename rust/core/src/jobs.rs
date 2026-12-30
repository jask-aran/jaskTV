//! What this core is busy with that someone may be waiting for, for the app's syncing button (`GET /api/syncing`): what,
//! where it comes from, how far along and since when. Work that is over in a moment is never listed.

use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct Job {
    id: u64,
    title: String,
    from: String,
    detail: String,
    progress: Option<f64>,
    since: Instant,
}

static JOBS: Mutex<(u64, Vec<Job>)> = Mutex::new((0, Vec::new()));

/// Listed until dropped.
pub struct Doing(u64);

pub fn doing(title: &str, from: &str) -> Doing {
    let mut jobs = JOBS.lock().unwrap();
    jobs.0 += 1;
    let id = jobs.0;
    jobs.1.push(Job { id, title: title.into(), from: from.into(), detail: String::new(), progress: None, since: Instant::now() });
    Doing(id)
}

impl Doing {
    /// How far it is, in words, and from 0 to 1 when that's known.
    pub fn say(&self, detail: String, progress: Option<f64>) {
        if let Some(j) = JOBS.lock().unwrap().1.iter_mut().find(|j| j.id == self.0) {
            (j.detail, j.progress) = (detail, progress.map(|p| p.clamp(0.0, 1.0)));
        }
    }
}

impl Drop for Doing {
    fn drop(&mut self) {
        JOBS.lock().unwrap().1.retain(|j| j.id != self.0);
    }
}

/// Those going on for longer than `than`, oldest first.
pub fn list(than: Duration) -> Vec<Value> {
    let jobs = JOBS.lock().unwrap();
    let long = jobs.1.iter().filter(|j| j.since.elapsed() >= than);
    long.map(|j| json!({"title": j.title, "from": j.from, "detail": j.detail, "progress": j.progress, "seconds": j.since.elapsed().as_secs()})).collect()
}

/// A server's name as people know it: the computer's.
pub fn known_as(server: &str) -> &str {
    ["jasktv-core on ", "zedTV server on ", "zedTV on ", "jaskTV server on ", "jaskTV on "].iter().find_map(|p| server.strip_prefix(p)).unwrap_or(server)
}

/// Says how much of a download has come, as it's read.
pub struct Counted<'a, R> {
    pub inner: R,
    pub job: Option<&'a Doing>,
    /// About how much there is, or 0.
    pub of: u64,
    pub read: u64,
}

impl<R: std::io::Read> std::io::Read for Counted<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        let before = self.read >> 20;
        self.read += n as u64;
        if let Some(job) = self.job.filter(|_| self.read >> 20 != before) {
            // A list that grew since isn't past its end.
            let part = (self.of > 0).then(|| (self.read as f64 / self.of as f64).min(0.99));
            job.say(format!("{} MB", self.read >> 20), part);
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn a_job_is_listed_while_it_goes_on() {
        let mine = |than| list(than).into_iter().find(|j| j["title"] == "A test's job");
        let job = doing("A test's job", known_as("jasktv-core on DESKTOP"));
        assert!(mine(Duration::from_secs(60)).is_none(), "too short to show");
        let body = vec![0u8; 3 << 20];
        Counted { inner: &body[..], job: Some(&job), of: 6 << 20, read: 0 }.read_to_end(&mut Vec::new()).unwrap();
        let j = mine(Duration::ZERO).unwrap();
        assert_eq!((j["from"].as_str(), j["detail"].as_str(), j["progress"].as_f64()), (Some("DESKTOP"), Some("3 MB"), Some(0.5)));
        drop(job);
        assert!(mine(Duration::ZERO).is_none());
    }
}
