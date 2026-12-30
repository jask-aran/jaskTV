//! Your own media: folders of films and shows on this machine that the jaskTV server scans, identifies from file
//! and folder names, matches to TMDB and serves to devices at home, like Plex or Jellyfin's library.
//!
//! State lives in media.json beside the server's library: the folders, and every file with what was guessed from
//! its name and what it was matched to. A match set by hand is kept across scans.

use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::anime::{Anime, Asked, At, Later, Why};

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct MediaFile {
    pub id: String,
    pub path: String,
    pub size: u64,
    /// Video dimensions supplied by a media server, when known.
    pub video_width: Option<i64>,
    pub video_height: Option<i64>,
    /// "movie" or "episode".
    pub kind: String,
    /// What the name says: title (the show's for an episode), year, season, episode.
    pub guess_title: String,
    pub guess_year: Option<i32>,
    /// The name before the episode number in the file's own name, tried when the folder's name finds nothing.
    pub alt_title: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    /// The TMDB match (the show's id for an episode), its title, year and poster path.
    pub tmdb: Option<i64>,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub poster: Option<String>,
    pub backdrop: Option<String>,
    pub overview: Option<String>,
    /// Set by hand on the server's page: scans leave it alone.
    pub manual: bool,
    pub added: i64,
    /// From TMDB's details, fetched once per match: genres and score, and for an episode its own name, still and
    /// synopsis. `details` says they were fetched (an episode TMDB doesn't list stays without them).
    pub genres: Vec<String>,
    pub rating: Option<f64>,
    pub ep_title: Option<String>,
    pub still: Option<String>,
    pub ep_overview: Option<String>,
    pub details: bool,
    /// TMDB's original language code ("ja", "en", …) from the title's details, when fetched.
    pub original_language: Option<String>,
    /// TMDB's adult flag from the title's details, when fetched.
    pub nsfw: bool,
    /// Version of the fetched title metadata above (0: not yet, so rows saved before it existed fetch it once).
    pub meta_version: u8,
    /// Opening titles and end credits, [start, end] in seconds, and the file's length: found by `skips` from
    /// chapters or audio shared with neighbouring episodes. `skips` is the detection version that last looked (0:
    /// not yet), so improved detection looks again.
    pub intro: Option<[f64; 2]>,
    pub credits: Option<[f64; 2]>,
    pub duration: Option<f64>,
    pub skips: u32,
    /// AniList's id, for a file TMDB's search had nothing for and AniList knew. Without `tmdb`, the title, picture and
    /// the rest are AniList's.
    pub anilist: Option<i64>,
    /// The season and episode its name says, where its match put it elsewhere ("- 30" is the fifth of season 2).
    pub named: Option<(Option<i32>, Option<i32>)>,
    /// TMDB's search had nothing for its name, or something that plainly isn't it: AniList is still to be asked.
    pub unsure: bool,
}

impl MediaFile {
    /// Its match is to be somebody else's than AniList's: what the name says counts again.
    fn drop_anilist(&mut self) {
        if let Some((season, episode)) = self.named.take() { (self.season, self.episode) = (season, episode); }
        (self.anilist, self.unsure) = (None, false);
    }
    fn take_match(&mut self, k: &MediaFile) {
        (
            self.tmdb,
            self.title,
            self.year,
            self.poster,
            self.backdrop,
            self.overview,
        ) = (
            k.tmdb,
            k.title.clone(),
            k.year,
            k.poster.clone(),
            k.backdrop.clone(),
            k.overview.clone(),
        );
        (self.genres, self.rating) = (k.genres.clone(), k.rating);
    }
    fn take_details(&mut self, k: &MediaFile) {
        (self.ep_title, self.still, self.ep_overview, self.details) = (
            k.ep_title.clone(),
            k.still.clone(),
            k.ep_overview.clone(),
            k.details,
        );
        (self.original_language, self.nsfw, self.meta_version) =
            (k.original_language.clone(), k.nsfw, k.meta_version);
    }
    fn take_skips(&mut self, k: &MediaFile) {
        (self.intro, self.credits, self.duration, self.skips) =
            (k.intro, k.credits, k.duration, k.skips);
    }
    fn clear_details(&mut self) {
        (
            self.genres,
            self.rating,
            self.ep_title,
            self.still,
            self.ep_overview,
            self.details,
        ) = (Vec::new(), None, None, None, None, false);
        (self.original_language, self.nsfw, self.meta_version) = (None, false, 0);
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct State {
    folders: Vec<Folder>,
    files: Vec<MediaFile>,
    scanned: i64,
}

/// How TMDB is asked: a path and a query.
type Ask<'a> = &'a (dyn Fn(&str, &str) -> Option<Value> + Sync);

/// The answers to `asks`, asked several at a time, each given as it comes.
fn each<T: Send>(asks: usize, ask: impl Fn(usize) -> T + Sync, mut got: impl FnMut(usize, T)) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..asks.min(6) {
            let (tx, next, ask) = (tx.clone(), &next, &ask);
            s.spawn(move || loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= asks || tx.send((i, ask(i))).is_err() { break; }
            });
        }
        drop(tx);
        for (i, v) in rx { got(i, v); }
    });
}

/// What a file is of: the same as the key of its card (api.rs, `group_owned_files`).
pub fn title_key(f: &MediaFile) -> String {
    match (f.kind == "episode", f.tmdb) {
        (true, Some(t)) => format!("show:{t}"),
        (true, None) => format!("show:{}", f.guess_title.to_lowercase()),
        (false, Some(t)) => format!("own:{t}"),
        (false, None) => format!("own:{}", f.id),
    }
}

fn file_name(f: &MediaFile) -> &str { f.path.rsplit(['\\', '/']).next().unwrap_or("") }

/// What the library held of a file when a scan last looked: set by hand or not, and as what.
type Was = HashMap<String, (bool, Option<i64>)>;

pub struct Media {
    /// The finished downloads (library.rs): part of the library though their folder wasn't added.
    kept: Mutex<Vec<crate::library::Kept>>,
    /// The folders that couldn't be read the last time they were looked through.
    away: Mutex<Vec<String>>,
    path: PathBuf,
    /// Read from its file by whoever asks first (`state()`): a large library's takes a while, and not everything needs it.
    held: OnceLock<Mutex<State>>,
    /// Bumped on every files/metadata change, so derived snapshots (the API's owned catalogue) can
    /// tell "nothing changed" from a cheap counter read instead of cloning and comparing every file.
    revision: AtomicU64,
    scanning: AtomicBool,
    /// Asked to scan while one ran: one more pass after it, so a folder added mid-scan isn't missed.
    again: AtomicBool,
    progress: Mutex<String>,
    /// Where fingerprints for intro and credits detection are cached.
    dir: PathBuf,
    detecting: AtomicBool,
}

const VIDEO: &[&str] = &[
    "mkv", "mp4", "m4v", "avi", "ts", "m2ts", "webm", "mov", "wmv", "mpg",
];

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn id_for(path: &str) -> String {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(path.as_bytes());
    h[..8].iter().map(|b| format!("{b:02x}")).collect()
}

struct Res {
    bare: Regex,
    year_bracket: Regex,
    extra: Regex,
    episode: Regex,
    cross: Regex,
    absolute: Regex,
    season_num: Regex,
    year: Regex,
    junk: Regex,
    brackets: Regex,
}
fn res() -> &'static Res {
    static R: OnceLock<Res> = OnceLock::new();
    R.get_or_init(|| Res {
        bare: Regex::new(r"(?:^|\s)(\d{1,3})(?:v\d)?(?:\s|$)").unwrap(),
        year_bracket: Regex::new(r"\[((?:19|20)\d\d)\]").unwrap(),
        extra: Regex::new(r"(?i)\b(NCOP\d*|NCED\d*|creditless|OP\d*|ED\d*|PV\d*|preview|trailer|menu)\b(?:\s*\d+)?\s*(?:\[|\(|$)").unwrap(),
        episode: Regex::new(r"(?i)\bS(\d{1,2})[ ._-]?E(\d{1,3})").unwrap(),
        cross: Regex::new(r"(?i)\b(\d{1,2})x(\d{2,3})\b").unwrap(),
        year: Regex::new(r"\b(19[2-9]\d|20[0-4]\d)\b").unwrap(),
        junk: Regex::new(r"(?i)\b(2160p|1080p|720p|576p|480p|4k|uhd|hdr10?|dv|bluray|blu-ray|bdrip|brrip|web-?dl|webrip|web|hdtv|dvdrip|remux|x264|x265|h\.?264|h\.?265|hevc|avc|aac|ac3|dts|atmos|ddp?5\.1|10bit|proper|repack|extended|unrated|imax|multi|complete)\b").unwrap(),
        absolute: Regex::new(r"(?i)(?:\s-\s|\b(?:episode|ep|e)\s?)(\d{1,4})(?:v\d)?\b").unwrap(),
        season_num: Regex::new(r"(?i)^(?:season|series|staffel|saison|s)\s*(\d{1,2})$").unwrap(),
        brackets: Regex::new(r"\[[^\]]*\]|\{[^}]*\}").unwrap(),
    })
}

/// What a file's name and folders say. [shows]: the folder holds shows (the show is its top folder under [root]);
/// otherwise films. "The.Bear.S02E03.1080p.WEB.mkv" → S2 E3; "[Group] Bocchi the Rock! - 05 [1080p].mkv" → E5;
/// "Dune.Part.Two.2024.2160p.mkv" → ("Dune Part Two", 2024).
thread_local! { static ALT: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) }; }

/// The show's name as the last guessed file says it ("Bakemonogatari" in a folder named "Bakemonogateri").
pub fn last_alt() -> String {
    ALT.with(|a| a.borrow().clone())
}

pub fn guess(
    path: &Path,
    root: &Path,
    shows: bool,
) -> (String, Option<i32>, Option<i32>, Option<i32>) {
    let r = res();
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let name = clean(stem);
    let cut = |s: &str| -> (String, Option<i32>) {
        // The title is what comes before the year or the first quality word.
        let mut end = s.len();
        let mut year = None;
        if let Some(m) = r.year.find_iter(s).filter(|m| m.start() > 0).last() {
            end = m.start();
            year = m.as_str().parse().ok();
        }
        if let Some(m) = r.junk.find(s) {
            if m.start() < end {
                end = m.start();
            }
        }
        (
            s[..end]
                .trim()
                .trim_end_matches(|c: char| c == '(' || c == '-' || c == ' ')
                .trim()
                .to_string(),
            year,
        )
    };
    if shows {
        // The show: its top folder under the library folder (else the name before the episode number).
        let top = path
            .strip_prefix(root)
            .ok()
            .and_then(|rel| {
                let mut c = rel.components();
                let first = c.next()?;
                c.next()?;
                Some(first)
            })
            .and_then(|c| c.as_os_str().to_str())
            .map(clean);
        let (mut season, mut episode) = (None, None);
        let mut before = name.clone();
        if let Some(c) = r
            .episode
            .captures(&name)
            .or_else(|| r.cross.captures(&name))
        {
            season = c[1].parse().ok();
            episode = c[2].parse().ok();
            before = name[..c.get(0).unwrap().start()].to_string();
        } else if let Some(c) = r.absolute.captures(&name) {
            episode = c[1].parse().ok();
            before = name[..c.get(0).unwrap().start()].to_string();
        } else if let Some(c) = r
            .bare
            .captures_iter(&name)
            .find(|c| !r.year.is_match(&c[1]))
        {
            // "Bakemonogatari 01", "01 The Lord's Greatest Gift": a lone number is the episode.
            let m = c.get(1).unwrap();
            episode = m.as_str().parse().ok();
            before = name[..m.start()].to_string();
        }
        // "Season 2" folders say the season when the name doesn't.
        if season.is_none() {
            season = path
                .ancestors()
                .skip(1)
                .take(3)
                .filter_map(|a| a.file_name()?.to_str())
                .find_map(|n| r.season_num.captures(n).and_then(|c| c[1].parse().ok()))
                .or(episode.map(|_| 1));
        }
        let (title, year) = match top {
            Some(t) => cut(&t),
            None => cut(&before),
        };
        ALT.with(|a| *a.borrow_mut() = cut(&before).0);
        return (title, year, season, episode);
    }
    let (mut title, mut year) = cut(&name);
    // A film file named "movie.mkv" or "Star.Wars.Despecialized…": the folder under the library names it better when
    // the file's name is short.
    if title.len() < 3 {
        if let Some(d) = path.parent().filter(|d| *d != root) {
            let (t, y) = cut(&clean(d.file_name().and_then(|s| s.to_str()).unwrap_or("")));
            title = t;
            year = year.or(y);
        }
    }
    (title, year, None, None)
}

fn clean(s: &str) -> String {
    let s = res().year_bracket.replace_all(s, " $1 ");
    let s = res().brackets.replace_all(&s, " ");
    let s: String = s
        .chars()
        .map(|c| if matches!(c, '.' | '_') { ' ' } else { c })
        .collect();
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches(|c: char| c == '-' || c == '(' || c == ' ')
        .to_string()
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Folder {
    pub path: String,
    /// "movies" or "shows".
    pub kind: String,
}

impl Media {
    pub fn new(dir: &Path) -> Self {
        Media {
            path: dir.join("media.json"),
            held: OnceLock::new(),
            revision: AtomicU64::new(0),
            scanning: AtomicBool::new(false),
            again: AtomicBool::new(false),
            progress: Mutex::new(String::new()),
            dir: dir.to_path_buf(),
            detecting: AtomicBool::new(false),
            away: Mutex::default(),
            kept: Mutex::default(),
        }
    }

    /// Takes the finished downloads as they are now. Those that were deleted leave at once; new ones are there without
    /// waiting for a scan, which adds their pictures.
    pub fn keep(&self, now: Vec<crate::library::Kept>) {
        let was: std::collections::HashSet<String> = std::mem::replace(&mut *self.kept.lock().unwrap(), now.clone()).into_iter().map(|k| k.path.to_string_lossy().into_owned()).collect();
        let mut s = self.state();
        let State { folders, files, .. } = &mut *s;
        let is: std::collections::HashSet<String> = now.iter().map(|k| k.path.to_string_lossy().into_owned()).collect();
        let before = files.len();
        // Those of a run before this one aren't in `was`: the next scan drops them.
        files.retain(|f| !was.contains(&f.path) || is.contains(&f.path) || watched(folders, &f.path));
        let mut changed = files.len() != before;
        let held: std::collections::HashSet<String> = files.iter().map(|f| f.path.clone()).collect();
        for k in now.iter().filter(|k| !held.contains(&*k.path.to_string_lossy())) {
            files.push(of_kept(k));
            changed = true;
        }
        if !changed { return; }
        self.save(&s);
        drop(s);
        self.bump();
    }

    fn is_kept(&self, path: &str) -> bool {
        self.kept.lock().unwrap().iter().any(|k| k.path.to_string_lossy() == path)
    }

    /// What it holds. The others who ask while the file is being read wait for it.
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.held.get_or_init(|| Mutex::new(crate::link::read_kept(&self.path).unwrap_or_default())).lock().unwrap()
    }

    /// Reads it, where nobody waits.
    pub fn open(&self) {
        drop(self.state());
    }

    /// The current revision: changes whenever the files or their metadata change (see bump call sites).
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    fn bump(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    fn save(&self, s: &State) {
        if let Ok(t) = serde_json::to_string(s) {
            if let Err(e) = crate::link::write_kept(&self.path, &t) {
                eprintln!("media: can't write {}: {e}", self.path.display());
            }
        }
    }

    pub fn folders(&self) -> Vec<Folder> {
        self.state().folders.clone()
    }

    pub fn add_folder(&self, folder: &str, kind: &str) -> Result<(), String> {
        let folder = folder
            .trim()
            .trim_matches('"')
            .trim_end_matches(['/', '\\'])
            .to_string();
        let folder = if folder.ends_with(':') {
            format!("{folder}\\")
        } else {
            folder
        };
        if !Path::new(&folder).is_dir() {
            return Err(format!("{folder} isn't a folder this server can see"));
        }
        let kind = if kind == "shows" { "shows" } else { "movies" }.to_string();
        let mut s = self.state();
        s.folders.retain(|f| f.path != folder);
        s.folders.push(Folder { path: folder, kind });
        self.save(&s);
        self.bump();
        Ok(())
    }

    /// Stops watching a folder; its files leave the library (the files themselves are untouched).
    pub fn remove_folder(&self, folder: &str) {
        let mut s = self.state();
        s.folders.retain(|f| f.path != folder);
        // By folder, not by letters: "D:\Films" isn't "D:\Films 4K".
        let s_ = &mut *s;
        s_.files.retain(|f| !Path::new(&f.path).starts_with(folder) || watched(&s_.folders, &f.path) || self.is_kept(&f.path));
        self.save(&s);
        self.bump();
    }

    pub fn status(&self) -> Value {
        let s = self.state();
        let matched = s.files.iter().filter(|f| f.tmdb.or(f.anilist).is_some()).count();
        let intros = s.files.iter().filter(|f| f.intro.is_some()).count();
        let credits = s.files.iter().filter(|f| f.credits.is_some()).count();
        let checked = s
            .files
            .iter()
            .filter(|f| f.skips >= crate::skips::VERSION)
            .count();
        let away = self.away.lock().unwrap();
        let folders: Vec<Value> = s.folders.iter().map(|d| {
            let (mut files, mut size, mut titles) = (0, 0, std::collections::HashSet::new());
            for f in s.files.iter().filter(|f| Path::new(&f.path).starts_with(&d.path)) {
                files += 1;
                size += f.size;
                titles.insert(title_key(f));
            }
            json!({ "path": d.path, "kind": d.kind, "files": files, "size": size, "titles": titles.len(), "away": away.contains(&d.path) })
        }).collect();
        json!({ "folders": folders, "files": s.files.len(), "matched": matched, "scanned": s.scanned,
            "intros": intros, "credits": credits, "skips_checked": checked, "skips_tools": crate::skips::tools().is_some(),
            "scanning": self.scanning.load(Ordering::SeqCst), "progress": *self.progress.lock().unwrap() })
    }

    /// Count titles as api::owned does, without copying files or constructing cards.
    pub fn library_counts(&self) -> Value {
        let state = self.state();
        let mut films = std::collections::HashSet::new();
        let mut shows = std::collections::HashSet::new();
        for f in &state.files {
            if f.kind == "episode" {
                shows.insert(
                    f.tmdb
                        .map(|id| id.to_string())
                        .unwrap_or_else(|| f.guess_title.to_lowercase()),
                );
            } else {
                films.insert(
                    f.tmdb
                        .map(|id| id.to_string())
                        .unwrap_or_else(|| f.id.clone()),
                );
            }
        }
        json!({ "films": films.len(), "shows": shows.len() })
    }

    /// Every file, for devices (paths left out: devices play by id).
    pub fn list(&self) -> Value {
        let s = self.state();
        let files: Vec<Value> = s
            .files
            .iter()
            .map(|f| {
                let mut v = serde_json::to_value(f).unwrap_or(Value::Null);
                if let Some(o) = v.as_object_mut() {
                    o.remove("path");
                    o.insert(
                        "filename".into(),
                        json!(f.path.rsplit(['\\', '/']).next().unwrap_or("")),
                    );
                }
                v
            })
            .collect();
        json!({ "files": files })
    }

    /// The films and shows whose name or file name has [`q`] in it, or, without one, those that weren't identified. A show
    /// is one row, whose match is set through its first file. At most [`most`] of them, and how many there are.
    pub fn titles(&self, q: Option<&str>, most: usize) -> (Vec<Value>, usize) {
        let s = self.state();
        let q = q.map(str::to_lowercase);
        let mut rows: Vec<(&MediaFile, usize)> = Vec::new();
        let mut shows: HashMap<&str, usize> = HashMap::new();
        for f in &s.files {
            let name = f.path.rsplit(['\\', '/']).next().unwrap_or("");
            let wanted = match &q {
                Some(q) => [f.title.as_deref().unwrap_or(""), &f.guess_title, name].iter().any(|t| t.to_lowercase().contains(q.as_str())),
                None => f.tmdb.or(f.anilist).is_none(),
            };
            if !wanted { continue; }
            if f.kind == "episode" {
                if let Some(at) = shows.get(f.guess_title.as_str()) { rows[*at].1 += 1; continue; }
                shows.insert(&f.guess_title, rows.len());
            }
            rows.push((f, 1));
        }
        rows.sort_by_key(|(f, _)| f.title.as_deref().unwrap_or(&f.guess_title).to_lowercase());
        let all = rows.len();
        let rows = rows.into_iter().take(most).map(|(f, n)| json!({
            "id": f.id, "show": f.kind == "episode", "title": f.title.as_deref().unwrap_or(&f.guess_title), "guess": f.guess_title,
            "year": f.year.or(f.guess_year), "poster": f.poster, "known": f.tmdb.or(f.anilist).is_some(), "manual": f.manual, "files": n, "path": f.path }));
        (rows.collect(), all)
    }

    /// One film's or show's files. Those whose names say the same show are one part, as their match is set together; each
    /// copy of a film is a part of its own.
    pub fn holding(&self, key: &str) -> Value {
        let s = self.state();
        let mut parts: Vec<(&MediaFile, Vec<&MediaFile>)> = Vec::new();
        for f in s.files.iter().filter(|f| title_key(f) == key) {
            match parts.iter_mut().find(|(p, _)| f.kind == "episode" && p.guess_title == f.guess_title) {
                Some((_, files)) => files.push(f),
                None => parts.push((f, vec![f])),
            }
        }
        let parts: Vec<Value> = parts.into_iter().map(|(first, mut files)| {
            files.sort_by_key(|f| (f.season.unwrap_or(0), f.episode.unwrap_or(0), file_name(f).to_lowercase()));
            json!({ "id": first.id, "guess": first.guess_title, "manual": first.manual, "files": files.iter().map(|f| json!({ "id": f.id, "name": file_name(f), "path": f.path,
                "season": f.season, "episode": f.episode, "title": f.ep_title, "size": f.size, "intro": f.intro.is_some(), "credits": f.credits.is_some() })).collect::<Vec<_>>() })
        }).collect();
        json!({ "key": key, "parts": parts })
    }

    /// The film or show a file is of now.
    pub fn key_of(&self, id: &str) -> Option<String> {
        self.state().files.iter().find(|f| f.id == id).map(title_key)
    }

    /// Every file with its path, for the server's own page.
    pub fn list_full(&self) -> Vec<MediaFile> {
        self.state().files.clone()
    }

    pub fn file(&self, id: &str) -> Option<PathBuf> {
        self.state()
            .files
            .iter()
            .find(|f| f.id == id)
            .map(|f| PathBuf::from(&f.path))
    }

    /// Looks through every folder for new, changed and removed files, then matches the new ones to TMDB.
    /// Those it has nothing for are looked for in AniList.
    pub fn scan(&self, tmdb: Ask, anime: &Anime) {
        if self.scanning.swap(true, Ordering::SeqCst) {
            self.again.store(true, Ordering::SeqCst);
            return;
        }
        loop {
            self.again.store(false, Ordering::SeqCst);
            self.scan_once(tmdb);
            self.ask_anilist(tmdb, anime);
            if !self.again.load(Ordering::SeqCst) {
                break;
            }
        }
        self.scanning.store(false, Ordering::SeqCst);
        // Then, on this same thread, intros and credits for files not looked at yet (slow the first time: about 3 s
        // an episode; a scan asked for meanwhile runs on its own thread).
        self.find_skips();
    }

    fn scan_once(&self, tmdb: Ask) {
        *self.progress.lock().unwrap() = "Looking through the folders…".into();
        let folders = self.folders();
        let mut found: Vec<(PathBuf, u64, PathBuf, bool)> = Vec::new();
        // Folders that couldn't be read: a drive that is unplugged or asleep, a share that isn't there yet. What is known
        // of the files in them stays as it is, with the matches set by hand.
        let mut away: Vec<PathBuf> = Vec::new();
        for f in &folders {
            let mut here = Vec::new();
            walk(Path::new(&f.path), &mut here, 0, &mut away);
            // A share that isn't mounted can be an empty folder.
            if here.is_empty() && std::fs::read_dir(&f.path).is_ok_and(|mut d| d.next().is_none()) {
                away.push(PathBuf::from(&f.path));
            }
            found.extend(
                here.into_iter()
                    .map(|(p, n)| (p, n, PathBuf::from(&f.path), f.kind == "shows")),
            );
        }
        let known: HashMap<String, MediaFile> = self
            .state()
            .files
            .iter()
            .map(|f| (f.path.clone(), f.clone()))
            .collect();
        let mut files: Vec<MediaFile> = Vec::with_capacity(found.len());
        let seen: std::collections::HashSet<_> = found.iter().map(|(p, ..)| p.to_string_lossy().to_string()).collect();
        let gone = |f: &&MediaFile| !seen.contains(&f.path) && away.iter().any(|d| Path::new(&f.path).starts_with(d));
        files.extend(known.values().filter(gone).cloned());
        for (p, size, root, shows) in found {
            let key = p.to_string_lossy().to_string();
            // A hand match always stands.
            if let Some(k) = known.get(&key).filter(|k| k.manual) {
                let mut k = k.clone();
                k.size = size;
                files.push(k);
                continue;
            }
            ALT.with(|a| a.borrow_mut().clear());
            let (mut title, mut year, mut season, mut episode) = guess(&p, &root, shows);
            // A TV-show folder can hold films too (anime folders often do): a file there with no episode number is a
            // movie, named as a movie would be.
            // A file there with no episode number is one of the show's specials (OVAs, pilots: season 0), unless its
            // name says it's a film ("Movie", "Film", or a year), which anime folders often hold.
            let film = Regex::new(r"(?i)\b(movie|film|gekijouban)\b|\b(19|20)\d\d\b").unwrap();
            let stem = clean(p.file_stem().and_then(|s| s.to_str()).unwrap_or(""));
            let shows = shows && (episode.is_some() || !film.is_match(&stem));
            if shows && episode.is_none() {
                season = Some(0);
            }
            if !shows {
                (title, year, season, episode) = guess(&p, &root, false);
            }
            let alt_title = last_alt();
            files.push(MediaFile {
                id: id_for(&key),
                path: key.clone(),
                size,
                kind: if shows { "episode" } else { "movie" }.into(),
                guess_title: title,
                guess_year: year,
                alt_title,
                season,
                episode,
                added: now_ms(),
                ..Default::default()
            });
            // Names are read again every scan (the reading improves); a match is kept while the reading is the same.
            if let (Some(k), Some(f)) = (known.get(&key), files.last_mut()) {
                f.added = k.added;
                if k.size == f.size {
                    f.take_skips(k);
                }
                if k.kind == f.kind
                    && k.guess_title == f.guess_title
                    && k.guess_year == f.guess_year
                {
                    f.take_match(k);
                    (f.anilist, f.unsure) = (k.anilist, k.unsure);
                    if k.named == Some((f.season, f.episode)) {
                        (f.season, f.episode, f.named) = (k.season, k.episode, k.named);
                    }
                    if k.season == f.season && k.episode == f.episode {
                        f.take_details(k);
                    }
                }
            }
        }
        // The downloads. What they are of is known, so their names aren't read.
        let kept = self.kept.lock().unwrap().clone();
        let of: HashMap<String, usize> = files.iter().enumerate().map(|(i, f)| (f.path.clone(), i)).collect();
        for k in &kept {
            let key = k.path.to_string_lossy().to_string();
            let known = known.get(&key);
            let Ok(size) = std::fs::metadata(&k.path).map(|m| m.len()) else {
                // On a drive that isn't there now it stays as it was.
                if let (Some(f), false, false) = (known, k.root.is_dir(), of.contains_key(&key)) { files.push(f.clone()); }
                continue;
            };
            let f = match known {
                Some(f) if f.manual || (f.tmdb.is_some() && f.tmdb == k.item.tmdb) => MediaFile { size, ..f.clone() },
                Some(f) => { let mut new = of_kept(k); if f.size == size { new.take_skips(f); } if new.tmdb.is_none() { new = MediaFile { size, ..f.clone() }; } new }
                None => of_kept(k),
            };
            match of.get(&key) { Some(i) => files[*i] = f, None => files.push(f) }
        }
        let folders: Vec<String> = folders.into_iter().map(|f| f.path).filter(|f| away.iter().any(|a| a == Path::new(f))).collect();
        *self.away.lock().unwrap() = folders;
        let mut was: Was = known.values().map(|f| (f.path.clone(), (f.manual, f.tmdb))).collect();
        drop(known);
        // Another file of the same show that's already matched (its specials, a new episode) is followed.
        let matched: HashMap<String, MediaFile> = files.iter().filter(|f| f.kind == "episode" && f.tmdb.is_some() && f.anilist.is_none()).map(|f| (f.guess_title.clone(), f.clone())).collect();
        // Those AniList knew are asked of it again, so each finds its own season.
        let anilists: std::collections::HashSet<String> = files.iter().filter(|f| f.kind == "episode" && f.anilist.is_some()).map(|f| f.guess_title.clone()).collect();
        // The rest: one search per film, one per show.
        let mut jobs: Vec<Vec<usize>> = Vec::new();
        let mut of: HashMap<String, usize> = HashMap::new();
        for i in 0..files.len() {
            let f = &files[i];
            if f.tmdb.is_some() || f.manual || f.guess_title.is_empty() { continue; }
            if f.kind == "episode" {
                if let Some(o) = matched.get(&f.guess_title) { files[i].take_match(o); files[i].unsure = o.unsure; continue; }
            }
            if f.anilist.is_some() || (f.kind == "episode" && anilists.contains(&f.guess_title)) { files[i].unsure = true; continue; }
            let key = if f.kind == "episode" { format!("tv|{}", f.guess_title.to_lowercase()) } else { format!("movie|{}|{:?}", f.guess_title.to_lowercase(), f.guess_year) };
            let at = *of.entry(key).or_insert_with(|| { jobs.push(Vec::new()); jobs.len() - 1 });
            jobs[at].push(i);
        }
        // Read by those who ask, while the files take the answers.
        let asks: Vec<(bool, Vec<(String, String, Option<i32>)>)> = jobs.iter().map(|job| {
            let mut names: Vec<_> = job.iter().map(|i| (files[*i].guess_title.clone(), files[*i].alt_title.clone(), files[*i].guess_year)).collect();
            names.dedup();
            names.truncate(3);
            (files[job[0]].kind == "episode", names)
        }).collect();
        let (mut done, mut given) = (0, std::time::Instant::now());
        each(asks.len(), |n| {
            // Nothing found, or nothing heard: AniList is no stand-in for a TMDB that is away.
            let silent = AtomicBool::new(false);
            let tmdb = |p: &str, q: &str| { let v = tmdb(p, q); if v.is_none() { silent.store(true, Ordering::Relaxed); } v };
            let hit = asks[n].1.iter().find_map(|(title, alt, year)| {
                if !asks[n].0 { return search(&tmdb, "movie", title, *year); }
                search(&tmdb, "tv", title, *year).or_else(|| (!alt.is_empty() && alt != title).then(|| search(&tmdb, "tv", alt, *year)).flatten())
            });
            (hit, silent.into_inner())
        }, |n, (hit, silent)| {
            done += 1;
            *self.progress.lock().unwrap() = format!("Finding out what they are: {done} of {}", asks.len());
            for i in &jobs[n] {
                files[*i].unsure = !silent && hit.as_ref().is_none_or(|h| isnt_it(&files[*i], h));
                if let Some(h) = &hit { apply(&mut files[*i], h); }
            }
            // They join the library as they're found.
            if given.elapsed().as_millis() > 600 {
                self.give(&mut files, &mut was);
                given = std::time::Instant::now();
            }
        });
        if !asks.is_empty() { self.give(&mut files, &mut was); }
        details(&mut files, tmdb, &self.progress);
        let mut s = self.state();
        // What was set by hand while this looked (it can take minutes), and the folders taken out, stand.
        let held: HashMap<&str, &MediaFile> = s.files.iter().map(|f| (f.path.as_str(), f)).collect();
        for f in &mut files {
            if let Some(now) = held.get(f.path.as_str()).filter(|n| Some(&(n.manual, n.tmdb)) != was.get(&f.path)) {
                *f = (*now).clone();
            }
        }
        drop(held);
        files.retain(|f| watched(&s.folders, &f.path) || self.is_kept(&f.path));
        s.files = files;
        s.scanned = now_ms();
        self.save(&s);
        self.bump();
        drop(s);
        *self.progress.lock().unwrap() = String::new();
    }

    /// Asks AniList about the files TMDB had nothing for, or something that plainly isn't it. The library already has them,
    /// so nobody waits for this. What was set by hand meanwhile stands, and what can't be asked now is asked by the next scan.
    fn ask_anilist(&self, tmdb: Ask, anime: &Anime) {
        let mut jobs: Vec<Vec<MediaFile>> = Vec::new();
        let mut of: HashMap<(bool, String, String, Option<i32>), usize> = HashMap::new();
        for f in self.list_full().into_iter().filter(|f| f.unsure && !f.manual) {
            let film = f.kind != "episode";
            let at = *of.entry((film, f.guess_title.clone(), if film { String::new() } else { f.alt_title.clone() }, f.guess_year)).or_insert_with(|| { jobs.push(Vec::new()); jobs.len() - 1 });
            jobs[at].push(f);
        }
        let mut waits = 0;
        for (n, mut files) in jobs.iter().cloned().enumerate() {
            *self.progress.lock().unwrap() = format!("Looking for anime: {} of {}", n + 1, jobs.len());
            let asked = Asked {
                film: files[0].kind != "episode",
                names: anime_names(&files[0]),
                year: files[0].guess_year,
                files: files.iter().map(|f| f.named.unwrap_or((f.season, f.episode))).collect(),
            };
            let had = files[0].tmdb.filter(|_| files[0].anilist.is_none());
            let said = loop {
                match anime.identify(&asked, had, tmdb) {
                    Ok(said) => break Some(said),
                    // Its limit: over in a minute. It's waited for a few times in a scan, and not when there is another to do.
                    // Away, it isn't waited for at all.
                    Err(Why::Anilist(Later { seconds: s, limit: true })) if s <= 90 && waits < 5 => {
                        waits += 1;
                        let until = std::time::Instant::now() + std::time::Duration::from_secs(s);
                        while std::time::Instant::now() < until && !self.again.load(Ordering::SeqCst) { std::thread::sleep(std::time::Duration::from_millis(250)); }
                        if self.again.load(Ordering::SeqCst) { break None; }
                    }
                    Err(Why::Anilist(_)) => break None,
                    Err(Why::Away) => break Some(Vec::new()),
                }
            };
            let Some(said) = said else { break };
            if said.is_empty() { continue; }
            for (f, at) in files.iter_mut().zip(said) {
                f.unsure = false;
                let named = f.named.unwrap_or((f.season, f.episode));
                match at {
                    At::Tmdb(title, place, id) => {
                        let new = place.map_or(named, |(s, e)| (Some(s), Some(e)));
                        apply(f, &title);
                        f.clear_details();
                        (f.season, f.episode, f.named) = (new.0, new.1, (new != named).then_some(named));
                        f.anilist = Some(id);
                    }
                    // Of a show TMDB has, but it doesn't say where: it stays there.
                    At::Own(_) if f.tmdb.is_some() && f.anilist.is_none() && !unlike(f, &json!({ "title": f.title })) => {}
                    At::Own(title) => {
                        f.clear_details();
                        f.drop_anilist();
                        own_title(f, &title);
                    }
                    At::No => {}
                }
            }
            details(&mut files, tmdb, &self.progress);
            let mut s = self.state();
            for (mut f, was) in files.into_iter().zip(&jobs[n]) {
                if let Some(held) = s.files.iter_mut().find(|h| h.id == f.id && !h.manual && h.tmdb == was.tmdb && h.unsure && h.guess_title == f.guess_title) {
                    f.take_skips(held);
                    *held = f;
                }
            }
            self.save(&s);
            self.bump();
        }
        *self.progress.lock().unwrap() = String::new();
    }

    /// Puts what a scan has found so far in the library. `was` is what the library had of each file when it last looked:
    /// where that isn't so any more, someone has set it by hand, and the scan takes it over.
    fn give(&self, files: &mut [MediaFile], was: &mut Was) {
        let mut s = self.state();
        let State { folders, files: held, .. } = &mut *s;
        let at: HashMap<String, usize> = held.iter().enumerate().map(|(i, f)| (f.path.clone(), i)).collect();
        for f in files.iter_mut() {
            match at.get(&f.path) {
                Some(i) if was.get(&f.path) != Some(&(held[*i].manual, held[*i].tmdb)) => *f = held[*i].clone(),
                Some(i) => if f.tmdb.is_some() { held[*i] = f.clone(); },
                None => if f.tmdb.is_some() && !was.contains_key(&f.path) && watched(folders, &f.path) { held.push(f.clone()); } else { continue },
            }
            let now = if let Some(i) = at.get(&f.path) { &held[*i] } else { &*f };
            was.insert(f.path.clone(), (now.manual, now.tmdb));
        }
        drop(s);
        self.bump();
    }

    /// Finds the intro and credits of every file not yet looked at by this version of the detection: chapters
    /// first, else audio shared with up to two episodes either side of it in the same show. Films get chapters only.
    pub fn find_skips(&self) {
        if self.detecting.swap(true, Ordering::SeqCst) {
            return;
        }
        if crate::skips::tools().is_some() {
            self.skips_pass();
        }
        self.detecting.store(false, Ordering::SeqCst);
    }

    fn skips_pass(&self) {
        use crate::skips;
        let files = self.list_full();
        let todo: std::collections::HashSet<&str> = files
            .iter()
            .filter(|f| f.skips < skips::VERSION)
            .map(|f| f.id.as_str())
            .collect();
        if todo.is_empty() {
            return;
        }
        let cache = self.dir.join("fingerprints");
        let total = todo.len();
        let mut done = 0usize;
        let mut note = |what: &str, done: usize| {
            *self.progress.lock().unwrap() =
                format!("Finding intros and credits: {what} ({done} of {total})")
        };
        // Results land as each show (or film) finishes, so a long first pass is useful as it goes.
        let store = |found: Vec<(String, u64, Option<[f64; 2]>, Option<[f64; 2]>, Option<f64>)>| {
            let mut s = self.state();
            for (id, size, intro, credits, duration) in found {
                if let Some(f) = s.files.iter_mut().find(|f| f.id == id && f.size == size) {
                    (f.intro, f.credits, f.duration, f.skips) =
                        (intro, credits, duration, skips::VERSION);
                }
            }
            self.save(&s);
            self.bump();
        };
        for f in files
            .iter()
            .filter(|f| f.kind == "movie" && todo.contains(f.id.as_str()))
        {
            note(f.title.as_deref().unwrap_or(&f.guess_title), done);
            let p = skips::probe(Path::new(&f.path));
            let (intro, credits) = p.as_ref().map(skips::from_chapters).unwrap_or((None, None));
            store(vec![(
                f.id.clone(),
                f.size,
                intro,
                credits,
                p.map(|p| p.duration),
            )]);
            done += 1;
        }
        let mut shows: HashMap<String, Vec<&MediaFile>> = HashMap::new();
        for f in files.iter().filter(|f| f.kind == "episode") {
            let key = f
                .tmdb
                .map(|t| format!("tmdb:{t}"))
                .unwrap_or_else(|| format!("name:{}", f.guess_title.to_lowercase()));
            shows.entry(key).or_default().push(f);
        }
        for eps in shows.values_mut() {
            if !eps.iter().any(|f| todo.contains(f.id.as_str())) {
                continue;
            }
            // In airing order, specials last.
            eps.sort_by_key(|f| {
                (
                    f.season == Some(0),
                    f.season.unwrap_or(1),
                    f.episode.unwrap_or(0),
                )
            });
            let name = eps[0]
                .title
                .clone()
                .unwrap_or_else(|| eps[0].guess_title.clone());
            let wanted: Vec<usize> = (0..eps.len())
                .filter(|&i| todo.contains(eps[i].id.as_str()))
                .collect();
            let near = |i: usize| i.saturating_sub(2)..(i + 3).min(eps.len());
            let mut probes: HashMap<usize, Option<skips::Probe>> = HashMap::new();
            let mut prints: HashMap<usize, Option<skips::Prints>> = HashMap::new();
            for &i in &wanted {
                for j in near(i) {
                    if prints.contains_key(&j) {
                        continue;
                    }
                    note(&name, done);
                    let p = skips::probe(Path::new(&eps[j].path));
                    let fp = p.as_ref().and_then(|p| {
                        skips::prints_for(
                            &cache,
                            &eps[j].id,
                            eps[j].size,
                            Path::new(&eps[j].path),
                            p.duration,
                        )
                    });
                    probes.insert(j, p);
                    prints.insert(j, fp);
                }
            }
            let mut pairs: HashMap<(usize, usize), skips::Pair> = HashMap::new();
            let mut found = Vec::new();
            for &i in &wanted {
                let (mut intros, mut credits, mut compared) = (Vec::new(), Vec::new(), 0);
                for j in near(i).filter(|&j| j != i) {
                    let (lo, hi) = (i.min(j), i.max(j));
                    let pair = *pairs.entry((lo, hi)).or_insert_with(|| {
                        match (&prints[&lo], &prints[&hi]) {
                            (Some(a), Some(b)) => skips::compare(a, b),
                            _ => (None, None, None, None),
                        }
                    });
                    if prints[&lo].is_some() && prints[&hi].is_some() {
                        compared += 1;
                    }
                    let (my_intro, my_credits) = if i == lo {
                        (pair.0, pair.2)
                    } else {
                        (pair.1, pair.3)
                    };
                    intros.extend(my_intro);
                    credits.extend(my_credits);
                }
                let (intro, credits) = (
                    skips::pick(&intros, compared),
                    skips::pick(&credits, compared),
                );
                let probe = probes.get(&i).and_then(|p| p.as_ref());
                let (ch_intro, ch_credits) =
                    probe.map(skips::from_chapters).unwrap_or((None, None));
                found.push((
                    eps[i].id.clone(),
                    eps[i].size,
                    ch_intro.or(intro),
                    ch_credits.or(credits),
                    probe.map(|p| p.duration),
                ));
                done += 1;
            }
            store(found);
        }
        *self.progress.lock().unwrap() = String::new();
    }

    /// Sets a file's match by hand (a TMDB id and kind); for an episode, every file of the same guessed show follows.
    pub fn set_match(
        &self,
        id: &str,
        kind: &str,
        tmdb_id: i64,
        tmdb: Ask,
    ) -> Result<String, String> {
        let path = if kind == "tv" {
            format!("tv/{tmdb_id}")
        } else {
            format!("movie/{tmdb_id}")
        };
        let hit = tmdb(&path, "")
            .ok_or("TMDB doesn't know that id (or the server has no TMDB key yet)")?;
        // Worked out on copies: TMDB is asked once for every season, and everything that plays waits for this lock.
        let s = self.state();
        let show = s
            .files
            .iter()
            .find(|f| f.id == id)
            .map(|f| (f.kind.clone(), f.guess_title.clone()))
            .ok_or("no such file")?;
        let mut changed = 0;
        let of_it = |f: &&MediaFile| {
            f.id == id || (show.0 == "episode" && f.kind == "episode" && f.guess_title == show.1)
        };
        let mut files: Vec<MediaFile> = s.files.iter().filter(of_it).cloned().collect();
        drop(s);
        for f in &mut files {
            f.drop_anilist();
            apply(f, &hit);
            f.clear_details();
            f.manual = true;
            changed += 1;
        }
        details(&mut files, tmdb, &self.progress);
        let mut s = self.state();
        for mut f in files {
            if let Some(held) = s.files.iter_mut().find(|h| h.id == f.id) {
                f.take_skips(held);
                *held = f;
            }
        }
        self.save(&s);
        self.bump();
        Ok(format!(
            "{} matched to {}",
            if changed == 1 {
                "1 file".to_string()
            } else {
                format!("{changed} files")
            },
            hit["title"]
                .as_str()
                .or(hit["name"].as_str())
                .unwrap_or("?")
        ))
    }

    /// Forgets a hand-set match so the next scan matches it again: of a show, every episode's, as [`Media::set_match`] set it.
    pub fn unmatch(&self, id: &str) {
        let mut s = self.state();
        let show = s.files.iter().find(|f| f.id == id && f.kind == "episode").map(|f| f.guess_title.clone());
        for f in s.files.iter_mut().filter(|f| f.id == id || (f.kind == "episode" && show.as_ref() == Some(&f.guess_title))) {
            f.tmdb = None;
            f.title = None;
            f.year = None;
            f.poster = None;
            f.manual = false;
            f.drop_anilist();
            f.clear_details();
        }
        self.save(&s);
        self.bump();
    }
}

/// How many files of a title are second copies: of the film, or of an episode.
pub fn spare(files: &[&MediaFile]) -> usize {
    if files[0].kind != "episode" { return files.len() - 1; }
    let mut seen = std::collections::HashSet::new();
    files.iter().filter(|f| f.episode.is_some()).filter(|f| !seen.insert((f.season, f.episode))).count()
}

/// Fills in genres, score, original language and adult flag (one TMDB call per film or show) and each episode's
/// name, still and synopsis (one call per season), for matched files that don't have them yet.
fn details(
    files: &mut [MediaFile],
    tmdb: Ask,
    progress: &Mutex<String>,
) {
    let todo: Vec<usize> = files
        .iter()
        .enumerate()
        .filter(|(_, f)| f.tmdb.is_some() && (!f.details || f.meta_version < 1))
        .map(|(i, _)| i)
        .collect();
    if todo.is_empty() {
        return;
    }
    let paths = |f: &MediaFile| {
        let id = f.tmdb.unwrap();
        if f.kind == "episode" { (format!("tv/{id}"), Some(format!("tv/{id}/season/{}", f.season.unwrap_or(1)))) } else { (format!("movie/{id}"), None) }
    };
    let mut asks: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for i in &todo {
        let (title, season) = paths(&files[*i]);
        asks.extend([Some(title), season].into_iter().flatten().filter(|p| seen.insert(p.clone())));
    }
    let mut said: HashMap<&str, Value> = HashMap::new();
    let mut done = 0;
    each(asks.len(), |n| tmdb(&asks[n], ""), |n, v| {
        done += 1;
        *progress.lock().unwrap() = format!("Getting their details: {done} of {}", asks.len());
        if let Some(v) = v { said.insert(&asks[n], v); }
    });
    for i in &todo {
        let (title, season) = paths(&files[*i]);
        let title = said.get(title.as_str());
        let season = season.and_then(|p| said.get(p.as_str()));
        let f = &mut files[*i];
        if let Some(t) = title {
            f.genres = t["genres"]
                .as_array()
                .map(|g| {
                    g.iter()
                        .filter_map(|x| x["name"].as_str().map(Into::into))
                        .collect()
                })
                .unwrap_or_default();
            f.rating = t["vote_average"].as_f64().filter(|r| *r > 0.0);
            f.original_language = t["original_language"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(Into::into);
            f.nsfw = t["adult"].as_bool().unwrap_or(false);
            f.meta_version = 1;
            // A download is known by its number alone: the rest of what a search would have given.
            if f.backdrop.is_none() && f.overview.is_none() {
                let mut said = f.clone();
                apply(&mut said, t);
                (f.title, f.year, f.backdrop, f.overview) = (said.title.or(f.title.take()), said.year.or(f.year), said.backdrop, said.overview);
                f.poster = said.poster.or(f.poster.take());
            }
        }
        if let (Some(sv), Some(ep)) = (season, f.episode) {
            if let Some(e) = sv["episodes"].as_array().and_then(|a| {
                a.iter()
                    .find(|e| e["episode_number"].as_i64() == Some(ep as i64))
            }) {
                f.ep_title = e["name"].as_str().filter(|s| !s.is_empty()).map(Into::into);
                f.still = e["still_path"]
                    .as_str()
                    .map(|p| format!("https://image.tmdb.org/t/p/w300{p}"));
                f.ep_overview = e["overview"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(Into::into);
            }
        }
        // Fetched (or TMDB had nothing): don't ask again until the match changes. A failed call is tried next scan.
        f.details = title.is_some();
    }
}

fn apply(f: &mut MediaFile, h: &Value) {
    f.tmdb = h["id"].as_i64();
    f.title = h["title"].as_str().or(h["name"].as_str()).map(Into::into);
    f.year = h["release_date"]
        .as_str()
        .or(h["first_air_date"].as_str())
        .and_then(|d| d.get(..4))
        .and_then(|y| y.parse().ok());
    f.poster = h["poster_path"]
        .as_str()
        .map(|p| format!("https://image.tmdb.org/t/p/w342{p}"));
    f.backdrop = h["backdrop_path"]
        .as_str()
        .map(|p| format!("https://image.tmdb.org/t/p/w780{p}"));
    f.overview = h["overview"].as_str().map(Into::into);
}

/// Takes AniList's word for what a file is, where TMDB hasn't the title.
fn own_title(f: &mut MediaFile, m: &Value) {
    let said = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);
    f.anilist = m["id"].as_i64();
    f.tmdb = None;
    f.title = said(&m["title"]["english"]).or_else(|| said(&m["title"]["romaji"])).or_else(|| said(&m["title"]["native"]));
    f.year = m["startDate"]["year"].as_i64().map(|y| y as i32);
    f.poster = said(&m["coverImage"]["large"]);
    f.backdrop = said(&m["bannerImage"]);
    // It comes with a page's marks in it, and where it was taken from.
    let text = Regex::new(r"(?i)<br\s*/?>").unwrap().replace_all(m["description"].as_str().unwrap_or(""), "\n").into_owned();
    let text = Regex::new(r"<[^>]*>|\((?i:source)[:\s][^)]*\)").unwrap().replace_all(&text, "").into_owned();
    let text = text.replace("&quot;", "\"").replace("&#039;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
    f.overview = Some(text.split('\n').map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")).filter(|t| !t.is_empty());
    f.genres = m["genres"].as_array().into_iter().flatten().filter_map(|g| g.as_str().map(Into::into)).collect();
    f.rating = m["averageScore"].as_f64().filter(|s| *s > 0.0).map(|s| s / 10.0);
    f.nsfw = m["isAdult"] == true;
    f.original_language = match m["countryOfOrigin"].as_str() { Some("JP") => Some("ja"), Some("KR") => Some("ko"), Some("CN" | "TW") => Some("zh"), _ => None }.map(Into::into);
}

/// Whether what TMDB's search gave plainly isn't what the file's name says: nothing to do with it, or an anime where the
/// name says more than the show's ("Nisemonogatari - 02" isn't the second episode of Monogatari). TMDB knows titles by
/// other names too, so this is only a reason to ask AniList.
fn isnt_it(f: &MediaFile, hit: &Value) -> bool {
    let anime = matches!(hit["original_language"].as_str(), Some("ja" | "zh" | "cn" | "ko")) && hit["genre_ids"].as_array().is_some_and(|g| g.iter().any(|g| g == 16));
    unlike(f, hit) || (anime && anime_names(f).first().is_some_and(|n| !hit_names(hit).iter().any(|h| crate::anime::same(n, h))))
}

fn hit_names(hit: &Value) -> Vec<&str> {
    ["title", "name", "original_title", "original_name"].iter().filter_map(|k| hit[k].as_str()).collect()
}

/// No word of either in the other, or a film of another year.
fn unlike(f: &MediaFile, hit: &Value) -> bool {
    let names = hit_names(hit);
    let said = [&f.guess_title, &f.alt_title];
    let alike = said.iter().filter(|s| !s.is_empty()).any(|s| names.iter().any(|n| crate::anime::alike(s, n)));
    let year = hit["release_date"].as_str().and_then(|d| d.get(..4)?.parse::<i32>().ok());
    !alike || (f.kind == "movie" && f.guess_year.zip(year).is_some_and(|(a, b)| (a - b).abs() > 1))
}

/// The names to look for a file by, the likeliest first: an episode's own, which can say more than its folder's (a season
/// named as a title of its own), then the folder's.
fn anime_names(f: &MediaFile) -> Vec<String> {
    let mut names = Vec::new();
    if f.kind == "episode" {
        // One that has nothing to do with the folder is as likely an episode's name.
        if f.alt_title.chars().count() > 9 || crate::anime::alike(&f.alt_title, &f.guess_title) { names.push(f.alt_title.clone()); }
        names.push(f.guess_title.clone());
    } else {
        names.push(f.guess_title.clone());
        // "Jujutsu Kaisen - Movie 01 - Jujutsu Kaisen 0"
        names.extend(f.guess_title.rsplit(" - ").filter(|p| p.chars().count() > 9 && *p != f.guess_title).map(String::from));
    }
    names.retain(|n| !n.is_empty());
    names.dedup();
    names
}

/// TMDB's best result for a title: the first whose year is within one of [year] when there is one, else the first.
/// Tries the whole name, then the parts a release name is made of: "Jujutsu Kaisen - Movie 01 - Jujutsu Kaisen 0"
/// finds nothing whole, but its last part is the film's TMDB title. Parts like "Movie 01" or "Part 2" alone are skipped.
fn search(
    tmdb: &dyn Fn(&str, &str) -> Option<Value>,
    kind: &str,
    title: &str,
    year: Option<i32>,
) -> Option<Value> {
    let filler =
        Regex::new(r"(?i)^(movie|film|the movie|part|vol(ume)?|ova|special|sp|chapter)\s*\d*$")
            .unwrap();
    // Edition words aren't part of a film's name: "Star Wars Despecialized Edition v2.5" is Star Wars.
    let edition = Regex::new(r"(?i)\b(despecialized|special|extended|remastered|restored|uncut|unrated|theatrical|director'?s|cut|edition|version|v\d+([. ]\d+)*)\b").unwrap();
    let plain = edition
        .replace_all(title, " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let title = if kind == "movie" && plain.len() > 1 {
        plain.as_str()
    } else {
        title
    };
    let mut tries: Vec<String> = vec![title.to_string()];
    let parts: Vec<&str> = title
        .split(" - ")
        .map(str::trim)
        .filter(|p| !p.is_empty() && !filler.is_match(p))
        .collect();
    if parts.len() > 1 {
        tries.push(parts.join(" "));
        tries.extend(parts.iter().rev().map(|p| p.to_string()));
    }
    let stripped = Regex::new(r"(?i)\b(movie|the movie)\s*\d+\b")
        .unwrap()
        .replace_all(title, " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if stripped != title {
        tries.push(stripped);
    }
    let mut seen = std::collections::HashSet::new();
    tries
        .into_iter()
        .filter(|t| t.len() > 1 && seen.insert(t.to_lowercase()))
        .find_map(|t| search_one(tmdb, kind, &t, year))
}

fn search_one(
    tmdb: &dyn Fn(&str, &str) -> Option<Value>,
    kind: &str,
    title: &str,
    year: Option<i32>,
) -> Option<Value> {
    let q = crate::search::enc(title);
    let run = |y: Option<i32>| -> Vec<Value> {
        let extra = match (kind, y) {
            ("movie", Some(y)) => format!("&year={y}"),
            ("tv", Some(y)) => format!("&first_air_date_year={y}"),
            _ => String::new(),
        };
        tmdb(&format!("search/{kind}"), &format!("query={q}{extra}"))
            .and_then(|v| v["results"].as_array().cloned())
            .unwrap_or_default()
    };
    let mut results = run(year);
    if results.is_empty() && year.is_some() {
        results = run(None);
    }
    let year_of = |v: &Value| {
        v["release_date"]
            .as_str()
            .or(v["first_air_date"].as_str())
            .and_then(|d| d.get(..4))
            .and_then(|y| y.parse::<i32>().ok())
    };
    match year {
        Some(y) => results
            .iter()
            .find(|r| year_of(r).is_some_and(|ry| (ry - y).abs() <= 1))
            .or(results.first())
            .cloned(),
        None => results.first().cloned(),
    }
}

/// Whether a file is in one of the folders.
/// A finished download as one of the library's files.
fn of_kept(k: &crate::library::Kept) -> MediaFile {
    let path = k.path.to_string_lossy().into_owned();
    let i = &k.item;
    MediaFile {
        id: id_for(&path), path, size: i.size, kind: if i.kind == "episode" { "episode" } else { "movie" }.into(), guess_title: i.title.clone(), guess_year: i.year,
        season: i.season, episode: i.episode, tmdb: i.tmdb, title: i.tmdb.map(|_| i.title.clone()), year: i.year, poster: i.poster.clone(), added: i.added, ..Default::default()
    }
}

fn watched(folders: &[Folder], file: &str) -> bool {
    folders.iter().any(|d| Path::new(file).starts_with(&d.path))
}

/// `away`: the folders that couldn't be read.
fn walk(dir: &Path, out: &mut Vec<(PathBuf, u64)>, depth: u32, away: &mut Vec<PathBuf>) {
    if depth > 8 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        away.push(dir.to_path_buf());
        return;
    };
    for e in entries {
        // Cut off half way: the rest of it wasn't seen.
        let Ok(e) = e else {
            away.push(dir.to_path_buf());
            break;
        };
        let p = e.path();
        let Ok(meta) = e.metadata() else { continue };
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name.starts_with('.')
            || [
                "sample",
                "samples",
                "extra",
                "extras",
                "featurettes",
                "behind the scenes",
                "deleted scenes",
                "trailers",
                "nc",
                "ncop",
                "nced",
                "menu",
            ]
            .contains(&name.to_lowercase().as_str())
        {
            continue;
        }
        if meta.is_dir() {
            walk(&p, out, depth + 1, away);
            continue;
        }
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        // Samples and extras are small; a real film or episode is over 40 MB.
        if VIDEO.contains(&ext.as_str())
            && meta.len() > 40_000_000
            && !name.to_lowercase().contains("sample")
            && !res()
                .extra
                .is_match(&clean(p.file_stem().and_then(|s| s.to_str()).unwrap_or("")))
        {
            out.push((p, meta.len()));
        }
    }
}

/// Whether its name is a video's.
pub(crate) fn is_video(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| VIDEO.contains(&e.to_ascii_lowercase().as_str()))
}

pub fn walk_pub(dir: &Path, out: &mut Vec<(PathBuf, u64)>) {
    walk(dir, out, 0, &mut Vec::new())
}

#[cfg(test)]
mod scan_tests {
    use super::*;

    fn tmdb(path: &str, q: &str) -> Option<Value> {
        std::thread::sleep(std::time::Duration::from_millis(60));
        let q = q.to_lowercase();
        let film = |id: i64, t: &str, y: &str| json!({ "id": id, "title": t, "release_date": format!("{y}-01-01"), "poster_path": "/p.jpg" });
        Some(match path {
            "search/movie" => json!({ "results": if q.contains("akira") { vec![film(149, "Akira", "1988")] } else if q.contains("heat") { vec![film(949, "Heat", "1995")] } else { vec![] } }),
            "search/tv" => json!({ "results": if q.contains("dark") { vec![json!({ "id": 70523, "name": "Dark", "first_air_date": "2017-12-01" })] } else { vec![] } }),
            "movie/7" => film(7, "Another", "2001"),
            p if p.contains("/season/") => json!({ "episodes": [{ "episode_number": 1, "name": "Secrets" }] }),
            _ => json!({ "genres": [{ "name": "Drama" }], "vote_average": 8.1 }),
        })
    }

    #[test]
    fn what_is_found_is_there_before_the_scan_ends_and_a_hand_match_made_meanwhile_stands() {
        let at = std::env::temp_dir().join(format!("jasktv-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        let put = |p: &str| { let p = at.join(p); std::fs::create_dir_all(p.parent().unwrap()).unwrap(); std::fs::File::create(p).unwrap().set_len(60 << 20).unwrap(); };
        for i in 0..40 { put(&format!("films/Nothing {i:02} (19{:02})/Nothing {i:02} (19{:02}).mkv", 50 + i, 50 + i)); }
        for f in ["films/Akira (1988)/Akira (1988) 1080p.mkv", "films/Akira (1988) 4K/Akira (1988) 2160p.mkv", "films/Heat (1995)/Heat (1995).mkv", "shows/Dark/Dark S01E01.mkv", "shows/Dark/Dark S01E02.mkv"] { put(f); }
        let m = std::sync::Arc::new(Media::new(&at.join("data")));
        m.add_folder(at.join("films").to_str().unwrap(), "movies").unwrap();
        m.add_folder(at.join("shows").to_str().unwrap(), "shows").unwrap();
        let anime = Anime::nobody(&at.join("anilist"));
        let scan = { let m = m.clone(); std::thread::spawn(move || m.scan(&tmdb, &anime)) };
        let began = std::time::Instant::now();
        while m.list_full().is_empty() && began.elapsed().as_secs() < 20 { std::thread::sleep(std::time::Duration::from_millis(5)); }
        assert_eq!(m.status()["scanning"], true, "the first are there while it goes on");
        let early = m.list_full();
        assert!(early.iter().all(|f| f.tmdb.is_some()), "only what it knows joins before the end");
        let heat = early.iter().find(|f| f.title.as_deref() == Some("Heat")).map(|f| f.id.clone());
        if let Some(id) = &heat { m.set_match(id, "movie", 7, &tmdb).unwrap(); }
        scan.join().unwrap();
        let all = m.list_full();
        assert_eq!((all.len(), all.iter().filter(|f| f.tmdb.is_none()).count(), m.library_counts()), (45, 40, json!({ "films": 42, "shows": 1 })));
        if heat.is_some() { assert!(all.iter().any(|f| f.manual && f.title.as_deref() == Some("Another"))); }
        let akira: Vec<&MediaFile> = all.iter().filter(|f| title_key(f) == "own:149").collect();
        assert_eq!(spare(&akira), 1);
        assert_eq!(m.holding("own:149")["parts"].as_array().unwrap().len(), 2, "each copy has a match of its own");
        let dark = m.holding("show:70523");
        assert_eq!((dark["parts"].as_array().unwrap().len(), &dark["parts"][0]["files"][0]["title"]), (1, &json!("Secrets")));
        assert_eq!(m.status()["folders"][1]["titles"], 1);
        std::fs::remove_dir_all(&at).unwrap();
    }
}
