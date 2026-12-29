//! How AniList is asked: one question at a time for the whole of core, no faster than it says it allows, and not at all
//! while it has asked us to wait. It's told a plain client name and nothing of who is asking.
use serde_json::{json, Value};
use std::io::Read;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const AGENT: &str = "jaskTV";
const ADDRESS: &str = "https://graphql.anilist.co";

/// What came back: the status (0: nothing did), what it says of its limit, and the body.
#[derive(Default)]
pub struct Reply {
    pub status: u16,
    pub limit: Option<u64>,
    pub left: Option<u64>,
    pub wait: Option<u64>,
    pub body: Value,
}

pub type Post = Box<dyn Fn(&Value) -> Reply + Send + Sync>;

struct Pace {
    until: Option<(Instant, bool)>,
    last: Option<Instant>,
    limit: u64,
    left: u64,
}

pub struct Queue {
    post: Post,
    /// The least time between two questions.
    gap: Duration,
    pace: Mutex<Pace>,
}

/// It can't be asked now: try again in so many seconds. `limit`: it's there, and has been asked all it allows for now.
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Later {
    pub seconds: u64,
    pub limit: bool,
}

impl Queue {
    pub fn new(post: Post, gap: Duration) -> Self {
        Queue { post, gap, pace: Mutex::new(Pace { until: None, last: None, limit: 30, left: 30 }) }
    }

    pub fn ask(&self, query: &str, variables: Value) -> Result<Value, Later> {
        let mut pace = self.pace.lock().unwrap();
        if let Some((left, limit)) = pace.until.and_then(|(t, limit)| Some((t.checked_duration_since(Instant::now())?, limit))) {
            return Err(Later { seconds: left.as_secs() + 1, limit });
        }
        // Quick for a page's two or three questions; evenly spread over the minute once most of it is spent.
        let gap = if pace.left * 2 > pace.limit { self.gap } else { self.gap.max(Duration::from_secs(60) / pace.limit.max(1) as u32).min(self.gap * 4) };
        if let Some(early) = pace.last.and_then(|t| gap.checked_sub(t.elapsed())) {
            std::thread::sleep(early);
        }
        let reply = (self.post)(&json!({ "query": query, "variables": variables }));
        pace.last = Some(Instant::now());
        pace.limit = reply.limit.unwrap_or(pace.limit).max(1);
        pace.left = reply.left.unwrap_or(pace.left);
        let hold = match reply.status {
            200 if reply.body["data"].is_object() => {
                // The next would be refused.
                pace.until = (reply.left == Some(0)).then(|| (Instant::now() + Duration::from_secs(60), true));
                return Ok(reply.body["data"].clone());
            }
            429 => reply.wait.unwrap_or(60).clamp(1, 3600),
            // Closed for now, or closed to us.
            403 => 1800,
            400..=499 => 600,
            _ => 60,
        };
        let limit = reply.status == 429;
        pace.until = Some((Instant::now() + Duration::from_secs(hold), limit));
        Err(Later { seconds: hold, limit })
    }
}

pub fn post() -> Post {
    let http = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(5)).timeout(Duration::from_secs(15)).user_agent(AGENT).build();
    Box::new(move |question| {
        let r = match http.post(ADDRESS).set("Accept", "application/json").send_json(question) {
            Ok(r) | Err(ureq::Error::Status(_, r)) => r,
            Err(_) => return Reply::default(),
        };
        let number = |name: &str| r.header(name).and_then(|v| v.trim().parse().ok());
        let mut reply = Reply { status: r.status(), limit: number("X-RateLimit-Limit"), left: number("X-RateLimit-Remaining"), wait: number("Retry-After"), body: Value::Null };
        reply.body = serde_json::from_reader(r.into_reader().take(8 << 20)).unwrap_or_default();
        reply
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn it_isnt_asked_again_before_it_said() {
        let asked = Arc::new(AtomicUsize::new(0));
        let said = asked.clone();
        let q = Queue::new(Box::new(move |_| match said.fetch_add(1, Ordering::SeqCst) {
            0 => Reply { status: 200, limit: Some(30), left: Some(1), body: json!({ "data": { "a": 1 } }), ..Default::default() },
            1 => Reply { status: 429, left: Some(0), wait: Some(30), ..Default::default() },
            _ => panic!("asked while it had said to wait"),
        }), Duration::ZERO);
        assert_eq!(q.ask("", json!({})).unwrap()["a"], 1);
        assert_eq!(q.ask("", json!({})), Err(Later { seconds: 30, limit: true }));
        assert!(q.ask("", json!({})).is_err_and(|l| l.seconds <= 31 && l.limit));
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn the_last_question_allowed_is_the_last_one_asked() {
        let q = Queue::new(Box::new(|_| Reply { status: 200, limit: Some(30), left: Some(0), body: json!({ "data": {} }), ..Default::default() }), Duration::ZERO);
        assert!(q.ask("", json!({})).is_ok());
        assert!(q.ask("", json!({})).is_err());
    }
}
