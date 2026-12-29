//! Which of AniList's titles is which of TMDB's: Fribb's anime-lists (ODbL-1.0, github.com/Fribb/anime-lists), fetched once
//! a week. It's 6 MB as it comes, read as it arrives and never held: what is kept is a line for each title both know
//! (some 200 KB), and a question reads that through.
use serde::de::{Deserializer, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

const ADDRESS: &str = "https://raw.githubusercontent.com/Fribb/anime-lists/master/anime-list-mini.json";
const WEEK: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// One title of AniList's, and where TMDB has it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    pub anilist: i64,
    pub show: bool,
    pub tmdb: i64,
    /// TMDB's season, and how many of its episodes come before this. None: the list doesn't say.
    pub season: Option<i64>,
    pub offset: i64,
}

pub enum Fetched {
    New { from: Box<dyn Read>, tag: String },
    Same,
    Failed,
}
/// Fetches the list, unless it's still the one with this tag.
pub type Fetch = Box<dyn Fn(&str) -> Fetched + Send + Sync>;

pub struct List(Arc<Inner>);

struct Inner {
    file: PathBuf,
    fetch: Fetch,
    failed: Mutex<Option<Instant>>,
    busy: AtomicBool,
}

impl List {
    pub fn new(dir: &Path, fetch: Fetch) -> Self {
        List(Arc::new(Inner { file: dir.join("tmdb-ids.txt"), fetch, failed: Mutex::new(None), busy: AtomicBool::new(false) }))
    }

    /// The titles `wanted` picks. None: there is no list yet and it can't be had now, which isn't the same as not in it.
    pub fn rows(&self, wanted: impl Fn(&Row) -> bool) -> Option<Vec<Row>> {
        let age = std::fs::metadata(&self.0.file).and_then(|m| m.modified()).ok().map(|t| SystemTime::now().duration_since(t).unwrap_or_default());
        match age {
            // One at a time: whoever else asks waits for the same one.
            None => self.0.refresh(true),
            Some(age) if age > WEEK && !self.0.busy.swap(true, Ordering::SeqCst) => {
                let inner = self.0.clone();
                let _ = std::thread::Builder::new().name("jasktv-anime-list".into()).spawn(move || {
                    inner.refresh(false);
                    inner.busy.store(false, Ordering::SeqCst);
                });
            }
            _ => {}
        }
        let text = std::fs::read_to_string(&self.0.file).ok()?;
        Some(text.lines().skip(1).filter_map(read).filter(|r| wanted(r)).collect())
    }
}

impl Inner {
    fn refresh(&self, first: bool) {
        let mut failed = self.failed.lock().unwrap();
        if (first && self.file.exists()) || failed.is_some_and(|t| t.elapsed() < Duration::from_secs(600)) {
            return;
        }
        let tag = std::fs::read_to_string(&self.file).ok().and_then(|t| t.lines().next().map(String::from)).unwrap_or_default();
        let done = match (self.fetch)(&tag) {
            Fetched::New { from, tag } => shorten(from).is_some_and(|rows| {
                let tmp = self.file.with_extension("part");
                std::fs::write(&tmp, format!("{}\n{rows}", tag.replace('\n', " "))).is_ok() && std::fs::rename(&tmp, &self.file).is_ok()
            }),
            Fetched::Same => std::fs::File::options().append(true).open(&self.file).and_then(|f| f.set_modified(SystemTime::now())).is_ok(),
            Fetched::Failed => false,
        };
        *failed = (!done).then(Instant::now);
    }
}

fn read(line: &str) -> Option<Row> {
    let mut p = line.split(' ');
    Some(Row { anilist: p.next()?.parse().ok()?, show: p.next()? == "tv", tmdb: p.next()?.parse().ok()?, season: p.next()?.parse().ok(), offset: p.next()?.parse().ok()? })
}

/// The list's titles as lines of our own. None for a list cut short, or with nothing in it.
fn shorten(from: Box<dyn Read>) -> Option<String> {
    #[derive(Deserialize)]
    struct Title {
        anilist_id: Option<i64>,
        themoviedb_id: Option<BTreeMap<String, Value>>,
        season: Option<BTreeMap<String, Value>>,
        episode_offset: Option<BTreeMap<String, Value>>,
    }
    struct Titles;
    impl<'de> Visitor<'de> for Titles {
        type Value = String;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("a list of titles") }
        fn visit_seq<A: SeqAccess<'de>>(self, mut all: A) -> Result<String, A::Error> {
            let mut out = String::new();
            while let Some(t) = all.next_element::<Title>()? {
                let (Some(id), Some(tmdb)) = (t.anilist_id, t.themoviedb_id) else { continue };
                let of = |m: &Option<BTreeMap<String, Value>>| m.as_ref().and_then(|m| m.get("tmdb")?.as_i64());
                for (kind, ids) in tmdb.iter().filter(|(k, _)| matches!(k.as_str(), "tv" | "movie")) {
                    for n in ids.as_array().map_or(std::slice::from_ref(ids), Vec::as_slice).iter().filter_map(Value::as_i64) {
                        let season = of(&t.season).map_or("-".to_string(), |s| s.to_string());
                        let _ = writeln!(out, "{id} {kind} {n} {season} {}", of(&t.episode_offset).unwrap_or(0));
                    }
                }
            }
            Ok(out)
        }
    }
    let mut json = serde_json::Deserializer::from_reader(BufReader::new(from.take(64 << 20)));
    json.deserialize_seq(Titles).ok().filter(|t| !t.is_empty())
}

pub fn fetch() -> Fetch {
    let http = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(5)).timeout_read(Duration::from_secs(20)).user_agent(super::ask::AGENT).build();
    Box::new(move |tag| {
        let mut ask = http.get(ADDRESS).set("Accept-Encoding", "gzip");
        if !tag.is_empty() { ask = ask.set("If-None-Match", tag); }
        match ask.call() {
            Ok(r) if r.status() == 304 => Fetched::Same,
            Ok(r) => {
                let tag = r.header("ETag").unwrap_or("").to_string();
                let gzip = r.header("Content-Encoding") == Some("gzip");
                let body = r.into_reader();
                Fetched::New { from: if gzip { Box::new(flate2::read::GzDecoder::new(body)) } else { body }, tag }
            }
            Err(_) => Fetched::Failed,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_both_know_is_kept_and_a_broken_list_isnt() {
        let dir = std::env::temp_dir().join(format!("jasktv-anime-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let broken = List::new(&dir, Box::new(|_| Fetched::New { from: Box::new(&br#"[{"anilist_id":1,"themoviedb_id":{"tv":5}},{"anil"#[..]), tag: String::new() }));
        assert!(broken.rows(|_| true).is_none());
        let list = List::new(&dir, Box::new(|_| Fetched::New { from: Box::new(&br#"[{"type":"TV","anilist_id":21,"themoviedb_id":{"tv":37854}},{"anilist_id":3,"mal_id":9},{"themoviedb_id":{"tv":1}},
            {"anilist_id":104578,"themoviedb_id":{"tv":1429},"season":{"tvdb":3,"tmdb":3},"episode_offset":{"tmdb":12}},{"anilist_id":20954,"themoviedb_id":{"movie":[378064]},"imdb_id":["tt1"]}]"#[..]), tag: "W/\"a\"".into() }));
        assert_eq!(list.rows(|_| true).unwrap(), [Row { anilist: 21, show: true, tmdb: 37854, season: None, offset: 0 }, Row { anilist: 104578, show: true, tmdb: 1429, season: Some(3), offset: 12 },
            Row { anilist: 20954, show: false, tmdb: 378064, season: None, offset: 0 }]);
        assert_eq!(list.rows(|r| r.tmdb == 9).unwrap(), []);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
