//! AniList beside TMDB, for anime. TMDB stays the first source and what a title is known by; this adds two things:
//!
//!  - What a file is, where TMDB's search has nothing for its name (anime/files.rs).
//!  - More about an anime's title page: GET /api/anime/<movie|show>/<tmdb id> (anime/page.rs).
//!  - The score on an anime's card: POST /api/anime/scores (anime/scores.rs).
//!
//! AniList's terms: free while an app earns under $150 a month, no mass collection, not a store of its data. So only what
//! a file, an opened page or a card in sight needs is asked for, and answers are kept for days or weeks, then thrown away. Two addresses
//! are asked: graphql.anilist.co, and the list that says which title is which of TMDB's (anime/list.rs). A card's picture
//! comes from AniList's picture host, when the card is drawn.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

mod ask;
mod files;
mod list;
mod names;
mod page;
mod scores;

pub use ask::Later;
pub use files::{Asked, At, Why};
pub use names::{alike, same};
use list::{List, Row};

/// How TMDB is asked: a path and a query.
type Tmdb<'a> = &'a (dyn Fn(&str, &str) -> Option<Value> + Sync);

const DAY: u64 = 24 * 60 * 60;
/// Searches in one question: AniList counts each of them.
const BATCH: usize = 5;
/// What is asked of every title.
const FIELDS: &str = "id type format status episodes duration isAdult countryOfOrigin averageScore siteUrl title{romaji english native} startDate{year month day} endDate{year month day}";

pub struct Anime {
    dir: PathBuf,
    queue: ask::Queue,
    list: List,
    /// One page is made at a time, and those being made again behind an answer.
    making: Mutex<()>,
    scoring: Mutex<()>,
    again: Mutex<HashSet<PathBuf>>,
}

impl Anime {
    pub fn new(dir: PathBuf) -> Arc<Self> {
        Self::with(dir, ask::Queue::new(ask::post(), Duration::from_millis(700)), list::fetch())
    }

    fn with(dir: PathBuf, queue: ask::Queue, fetch: list::Fetch) -> Arc<Self> {
        let _ = std::fs::create_dir_all(&dir);
        tidy(&dir);
        Arc::new(Anime { list: List::new(&dir, fetch), dir, queue, making: Mutex::new(()), scoring: Mutex::new(()), again: Mutex::default() })
    }

    /// One that never hears anything, for tests that aren't about it.
    #[cfg(test)]
    pub fn nobody(dir: &Path) -> Arc<Self> {
        Self::with(dir.to_path_buf(), ask::Queue::new(Box::new(|_| ask::Reply { status: 500, ..Default::default() }), Duration::ZERO), Box::new(|_| list::Fetched::Failed))
    }

    fn keep(&self, file: &Path, v: &Value) {
        let tmp = file.with_extension("part");
        if std::fs::write(&tmp, v.to_string()).is_ok() { let _ = std::fs::rename(&tmp, file); }
    }

    /// What AniList's search has for each of these names. Kept two weeks, or one for a name it has nothing for.
    fn found(&self, asked: &[String]) -> Result<HashMap<String, Vec<Value>>, Later> {
        let file = |n: &str| self.dir.join(format!("found-{:x}.json", Sha256::digest(n.to_lowercase().as_bytes())));
        let (mut out, mut left) = (HashMap::new(), Vec::new());
        for n in asked {
            let kept = kept(&file(n)).and_then(|(v, age)| Some((v.as_array()?.clone(), age))).filter(|(v, age)| *age < if v.is_empty() { 7 } else { 14 } * DAY);
            match kept {
                Some((v, _)) => { out.insert(n.clone(), v); }
                None if !left.contains(n) => left.push(n.clone()),
                None => {}
            }
        }
        for some in left.chunks(BATCH) {
            let about = format!("{FIELDS} synonyms description(asHtml:false) genres coverImage{{large}} bannerImage");
            let params: Vec<String> = (0..some.len()).map(|i| format!("$q{i}:String")).collect();
            let pages: Vec<String> = (0..some.len()).map(|i| format!("q{i}:Page(perPage:10){{media(search:$q{i},type:ANIME){{{about}}}}}")).collect();
            let names: serde_json::Map<String, Value> = some.iter().enumerate().map(|(i, n)| (format!("q{i}"), json!(n))).collect();
            let v = self.queue.ask(&format!("query({}){{{}}}", params.join(","), pages.join(" ")), Value::Object(names))?;
            for (i, n) in some.iter().enumerate() {
                let Some(all) = v[format!("q{i}")]["media"].as_array() else { return Err(Later { seconds: 60, limit: false }) };
                self.keep(&file(n), &json!(all));
                out.insert(n.clone(), all.clone());
            }
        }
        Ok(out)
    }
}

/// A kept answer and its age in seconds.
fn kept(file: &Path) -> Option<(Value, u64)> {
    let age = std::fs::metadata(file).and_then(|m| m.modified()).ok()?;
    Some((serde_json::from_slice(&std::fs::read(file).ok()?).ok()?, SystemTime::now().duration_since(age).map_or(0, |d| d.as_secs())))
}

/// Answers nobody has asked for again in two months go.
fn tidy(dir: &Path) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|d| d.as_secs() > 60 * DAY);
        if old && e.path().extension().is_some_and(|x| x == "json") { let _ = std::fs::remove_file(e.path()); }
    }
}

/// A day as a number, from AniList's date ({year, month, day}); None when it doesn't say all of it.
fn day(d: &Value) -> Option<i64> {
    Some(jasktv_engine::live::events::days(d["year"].as_i64()?, d["month"].as_i64()?, d["day"].as_i64()?))
}

/// The same, from TMDB's "2013-04-07".
fn tmdb_day(d: &Value) -> Option<i64> {
    let mut p = d.as_str()?.splitn(3, '-').map(|n| n.parse::<i64>().ok());
    Some(jasktv_engine::live::events::days(p.next()??, p.next()??, p.next()??))
}

/// How far apart the two may date the same episode: late showings, and a first night shown early.
const NEAR: i64 = 45;

fn near(a: Option<i64>, b: Option<i64>) -> bool {
    a.zip(b).is_none_or(|(a, b)| (a - b).abs() <= NEAR)
}

#[cfg(test)]
mod tests;
