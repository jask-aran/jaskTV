//! Title details for the home network: devices ask core for TMDB details (cast, logos, age ratings, collections,
//! recommendations, seasons, people) and OMDb review scores, and core fetches each once with the account's keys,
//! keeps it on disk and serves it to every device. Weak devices then make one quick request per page, not ten
//! TMDB calls, and the OMDb daily limit is spent once per title for the whole network.
//!
//!  - GET /meta/tmdb/<path>?<query>: a TMDB v3 GET (movie/…, tv/…, collection/…, person/…; nothing else).
//!  - GET /meta/omdb?i=tt…: OMDb's answer for an IMDb id.
//! Kept 3 days (people and collections 7, OMDb 7); a stale copy is served when TMDB or OMDb can't be reached.

use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

mod cinemeta;

pub struct Meta {
    flights: crate::flight::Flights<Vec<u8>>,
    dir: PathBuf,
    http: ureq::Agent,
    refreshing: Arc<Mutex<HashSet<PathBuf>>>,
    retry_after: Arc<Mutex<HashMap<PathBuf, Instant>>>,
}

const DAY: u64 = 24 * 60 * 60;

impl Meta {
    pub fn new(dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        Meta {
            flights: crate::flight::Flights::new(),
            dir,
            http: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(5))
                .timeout(Duration::from_secs(12))
                .build(),
            refreshing: Arc::new(Mutex::new(HashSet::new())),
            retry_after: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// TMDB's answer for [path] (e.g. "movie/550") with [query] (its own parameters; any api_key in it is dropped).
    pub fn tmdb(&self, path: &str, query: &str, key: &str) -> Option<Vec<u8>> {
        let ok = path.len() < 120
            && !path.contains("..")
            && [
                "movie/",
                "tv/",
                "collection/",
                "person/",
                "search/movie",
                "search/tv",
                "search/person",
                "trending/",
            ]
            .iter()
            .any(|p| path.starts_with(p))
            && path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-'));
        if !ok || key.is_empty() {
            return None;
        }
        let own = own(query);
        if own.len() > 400 {
            return None;
        }
        let keep = if path.starts_with("person/") || path.starts_with("collection/") {
            7 * DAY
        } else {
            3 * DAY
        };
        let url = format!(
            "https://api.themoviedb.org/3/{path}?api_key={key}{}{own}",
            if own.is_empty() { "" } else { "&" }
        );
        self.cached(&format!("tmdb {path}?{own}"), keep, &url)
    }

    /// That answer as it is kept here, however old, and nobody is asked for a newer one.
    pub fn kept_tmdb(&self, path: &str, query: &str) -> Option<serde_json::Value> {
        serde_json::from_slice(&std::fs::read(self.file(&format!("tmdb {path}?{}", own(query)))).ok()?).ok()
    }

    /// Whether that answer is kept here, however old, so that asking for it won't wait for TMDB.
    pub fn has_tmdb(&self, path: &str, query: &str) -> bool {
        self.file(&format!("tmdb {path}?{}", own(query))).exists()
    }

    /// OMDb's answer for an IMDb id ("tt0903747").
    pub fn omdb(&self, imdb: &str, key: &str) -> Option<Vec<u8>> {
        let ok = imdb.starts_with("tt")
            && imdb.len() < 16
            && imdb[2..].bytes().all(|b| b.is_ascii_digit());
        if !ok || key.is_empty() {
            return None;
        }
        self.cached(
            &format!("omdb {imdb}"),
            7 * DAY,
            &format!("https://www.omdbapi.com/?apikey={key}&i={imdb}"),
        )
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{:x}.json", Sha256::digest(name.as_bytes())))
    }

    fn cached(&self, name: &str, keep: u64, url: &str) -> Option<Vec<u8>> {
        let file = self.file(name);
        if let Ok(body) = std::fs::read(&file) {
            let age = std::fs::metadata(&file)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .map(|d| d.as_secs())
                .unwrap_or(u64::MAX);
            if age < keep {
                return Some(body);
            }
            // Stale copy: show it at once and refresh in the background, with a backoff after failures
            // so an offline device doesn't keep hammering the network.
            let now = Instant::now();
            let allowed = self
                .retry_after
                .lock()
                .unwrap()
                .get(&file)
                .is_none_or(|until| now >= *until);
            if allowed && self.refreshing.lock().unwrap().insert(file.clone()) {
                let (url, http, refreshing, retry_after, file) = (
                    url.to_string(),
                    self.http.clone(),
                    self.refreshing.clone(),
                    self.retry_after.clone(),
                    file.clone(),
                );
                let _ = std::thread::Builder::new()
                    .name("jasktv-meta-refresh".into())
                    .spawn(move || {
                        let fresh = fetch(&http, &url);
                        match fresh {
                            Some(body) => {
                                let tmp =
                                    file.with_extension(format!("part{}", std::process::id()));
                                if std::fs::write(&tmp, &body).is_ok() {
                                    let _ = std::fs::rename(&tmp, &file);
                                }
                                retry_after.lock().unwrap().remove(&file);
                            }
                            None => {
                                retry_after
                                    .lock()
                                    .unwrap()
                                    .insert(file.clone(), Instant::now() + Duration::from_secs(60));
                            }
                        }
                        refreshing.lock().unwrap().remove(&file);
                    });
            }
            return Some(body);
        }
        self.flights.get(file.clone(), || {
            if let Ok(b) = std::fs::read(&file) {
                return Some(b);
            }
            let body = fetch(&self.http, url)?;
            let tmp = file.with_extension(format!("part{}", std::process::id()));
            if std::fs::write(&tmp, &body).is_ok() {
                let _ = std::fs::rename(&tmp, &file);
            }
            Some(body)
        })
    }
}

/// A query's own parameters, in one order whatever order they came in.
fn own(query: &str) -> String {
    let mut params: Vec<&str> = query.split('&').filter(|p| !p.is_empty() && !p.starts_with("api_key=")).collect();
    params.sort_unstable();
    params.join("&")
}

fn fetch(http: &ureq::Agent, url: &str) -> Option<Vec<u8>> {
    let r = http.get(url).call().ok()?;
    let mut body = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(r.into_reader(), 4 << 20),
        &mut body,
    )
    .ok()?;
    Some(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_kept_is_known_without_asking() {
        let dir = std::env::temp_dir().join(format!("jasktv-meta-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let m = Meta::new(dir.clone());
        assert!(!m.has_tmdb("movie/7", "b=2&a=1"));
        std::fs::write(m.file("tmdb movie/7?a=1&b=2"), "{\"id\":7}").unwrap();
        assert!(m.has_tmdb("movie/7", "b=2&a=1") && m.has_tmdb("movie/7", "a=1&api_key=x&b=2"), "in whatever order it is asked");
        assert!(!m.has_tmdb("movie/7", "a=1") && !m.has_tmdb("tv/7", "a=1&b=2"));
        assert_eq!(m.tmdb("movie/7", "b=2&a=1", "key").as_deref(), Some(&b"{\"id\":7}"[..]), "and that is the one it answers with");
        // Cinemeta can't be asked about a title it never named, so there is nothing to wait for.
        assert!(m.has_cinemeta(false, 7));
        std::fs::write(dir.join("cinemeta-ids.json"), "{\"movie:7\":\"tt7\"}").unwrap();
        assert!(!m.has_cinemeta(false, 7) && m.has_cinemeta(true, 7));
        std::fs::write(m.file("cinemeta meta/movie/tt7.json"), "{}").unwrap();
        assert!(m.has_cinemeta(false, 7));
        let _ = std::fs::remove_dir_all(dir);
    }
}
