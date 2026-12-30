//! Every film and show there is to play, as a database on disk: a title, and its copies in each playlist. A screen reads the
//! rows it shows and nothing is loaded whole, so a playlist of 200,000 titles costs an idle core nothing.
//!
//! It's kept up to date by what changed. A playlist's list is read again only when its bytes differ, and then only the rows
//! that differ are written; a title matched or described anew is noted by the match database itself (`touched`, matcher.rs),
//! whoever wrote it. Your own files, Jellyfin's and the home server's join in when it's asked: `owned` is a few thousand
//! rows at most, paired with the titles once for each change of either. A Stremio add-on has no list, and is asked when a
//! title is opened.
use super::{own_key, FilmCopy, Info, Login, Owned, SeriesRow, ShowCopy, VodRow, Words};
use jasktv_engine::search::{line, Marks, Name, Query};
use rusqlite::{functions::FunctionFlags, params, params_from_iter, types::Value as Sql, Connection, OptionalExtension};
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

const NAME: &str = "catalogue.db";
/// Another shape of the tables starts it anew: everything in it comes from elsewhere.
const SHAPE: i64 = 1;
/// How `names` is written. Another way of writing it, or of taking a name apart (engine's `search::line`), has it made
/// again from the titles, which takes a second or so on a TV and leaves the rest as it is.
const NAMES: i64 = 1;

/// The catalogue as it is now, to read from. A change of it makes another.
pub(super) struct Index {
    /// Different whenever what's in it is.
    pub fingerprint: u64,
    pub logins: Vec<Login>,
    counts: [usize; 2],
    db: Mutex<Connection>,
    /// Which owned files are paired with the titles in this connection's own tables.
    paired: Mutex<Option<Paired>>,
}

/// Your own files, as they are paired with the titles.
struct Paired {
    owned: Arc<Vec<Owned>>,
    /// The titles that are yours too.
    titles: HashSet<(bool, i64)>,
    /// The files that are no playlist's title, written as `names` is, each by its place in `owned`.
    alone: Vec<u8>,
}

/// One title as a search needs it. `names` has them one after another in 256 pieces by their ids, so that a title that
/// changes has its piece written again and no other, and a search reads 3 MB from start to end instead of 79,000 rows.
struct Known<'a> { show: bool, id: i64, year: Option<i64>, rating: Option<f64>, many: i64, marks: Marks, line: &'a [u8] }

impl<'a> Known<'a> {
    const HEAD: usize = 30;
    /// Playlists carry many copies of what many people watch. More than this say no more.
    const MANY: i64 = 40;

    fn put(out: &mut Vec<u8>, show: bool, id: i64, name: &str, year: Option<i64>, rating: Option<f64>, many: i64) {
        let mut line = line(name);
        line.truncate((0..=line.len().min(1000)).rev().find(|n| line.is_char_boundary(*n)).unwrap_or(0));
        let m = Marks::of(&line);
        out.extend((line.len() as u16).to_le_bytes());
        out.extend(year.and_then(|y| i16::try_from(y).ok()).unwrap_or(i16::MIN).to_le_bytes());
        out.push(u8::from(show));
        out.push(many.clamp(0, Self::MANY) as u8);
        out.extend(rating.unwrap_or(0.0).to_le_bytes());
        out.extend(m.has.to_le_bytes());
        out.extend(m.begins.to_le_bytes());
        out.extend(id.to_le_bytes());
        out.extend(line.as_bytes());
    }

    /// The first of these, and what comes after it.
    fn next(all: &'a [u8]) -> Option<(Known<'a>, &'a [u8])> {
        let (head, rest) = all.split_at_checked(Self::HEAD)?;
        let (four, eight) = (|at: usize| head[at..at + 4].try_into().ok(), |at: usize| head[at..at + 8].try_into().ok());
        let (line, rest) = rest.split_at_checked(usize::from(u16::from_le_bytes([head[0], head[1]])))?;
        Some((Known {
            show: head[4] != 0, id: i64::from_le_bytes(eight(22)?), many: i64::from(head[5]),
            year: Some(i16::from_le_bytes([head[2], head[3]])).filter(|y| *y != i16::MIN).map(i64::from),
            rating: Some(f64::from_le_bytes(eight(6)?)).filter(|r| *r > 0.0),
            marks: Marks { has: u32::from_le_bytes(four(14)?), begins: u32::from_le_bytes(four(18)?) }, line,
        }, rest))
    }

    fn each(mut all: &'a [u8], mut f: impl FnMut(Known<'a>, &'a [u8])) {
        while let Some((one, rest)) = Self::next(all) { f(one, &all[..all.len() - rest.len()]); all = rest; }
    }
}

/// Brings `names` in step with the titles: those in `dirty`, or all of them.
fn write_names(db: &Connection, all: bool) -> rusqlite::Result<()> {
    let mut pieces: Vec<Option<Vec<u8>>> = vec![None; 256];
    if all {
        pieces.fill(Some(Vec::new()));
    } else {
        let gone: HashSet<(bool, i64)> = db.prepare_cached("SELECT show, id FROM dirty")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        let mut read = db.prepare_cached("SELECT names FROM names WHERE piece = ?")?;
        for (_, id) in &gone {
            let piece = &mut pieces[(id & 255) as usize];
            if piece.is_some() { continue; }
            let was: Vec<u8> = read.query_row([id & 255], |r| r.get(0)).optional()?.unwrap_or_default();
            let mut kept = Vec::with_capacity(was.len() + 64);
            Known::each(&was, |k, bytes| if !gone.contains(&(k.show, k.id)) { kept.extend(bytes) });
            *piece = Some(kept);
        }
    }
    let from = if all { "titles t INDEXED BY titles_shown WHERE t.show IN (0, 1)" } else { "dirty d CROSS JOIN titles t ON t.show = d.show AND t.id = d.id WHERE true" };
    let mut st = db.prepare_cached(&format!("SELECT t.show, t.id, t.lower, t.year, t.rating, (SELECT count(*) FROM copies c WHERE c.show = t.show AND c.id = t.id) FROM {from} AND t.has = 1"))?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(1)?;
        if let Some(piece) = &mut pieces[(id & 255) as usize] { Known::put(piece, r.get(0)?, id, r.get_ref(2)?.as_str().unwrap_or(""), r.get(3)?, r.get(4)?, r.get(5)?); }
    }
    let mut write = db.prepare_cached("INSERT INTO names VALUES (?1, ?2) ON CONFLICT (piece) DO UPDATE SET names = excluded.names WHERE names IS NOT excluded.names")?;
    for (n, piece) in pieces.iter().enumerate() {
        if let Some(piece) = piece { write.execute(params![n as i64, piece])?; }
    }
    Ok(())
}

/// A title as the personal rows weigh it: small, for there is one for each.
#[derive(Clone, Copy)]
pub(super) struct Weighed { pub id: i64, pub year: i16, pub rating: f32, pub many: u8 }

/// What a page of the catalogue is to have. Nothing set: all of it.
#[derive(Default)]
pub(super) struct Wanted<'a> {
    pub shows: bool,
    pub playlist: Option<&'a str>,
    /// "server", "playlists", or anything else for both.
    pub scope: &'a str,
    /// In the title, in small letters.
    pub q: &'a str,
    pub genre: &'a str,
    /// "title", "recent", "year" or "rating"; anything else has the playlists' titles from A to Z and then your own.
    pub sort: &'a str,
    pub offset: usize,
    pub limit: usize,
}

/// One title of a page: the playlists' own, with which of your files it is too, or only a file of yours.
pub(super) enum Entry {
    Listed { info: Info, quality: i32, added: i64, owned: bool },
    Owned(usize),
}

const INFO: &str = "id, title, year, poster, backdrop, overview, genres, rating, network, network_logo, status, language, nsfw";

fn info_of(r: &rusqlite::Row) -> rusqlite::Result<Info> {
    let genres: Option<String> = r.get(6)?;
    let title: String = r.get(1)?;
    Ok(Info {
        tmdb: r.get(0)?, year: r.get(2)?, poster: r.get(3)?, backdrop: r.get(4)?, overview: r.get(5)?,
        genres: genres.unwrap_or_default().split(',').map(|g| g.trim().to_string()).filter(|g| !g.is_empty()).collect(),
        rating: r.get(7)?, network: r.get(8)?, network_logo: r.get(9)?, status: r.get(10)?, original_language: r.get(11)?, nsfw: r.get(12)?, title,
    })
}

fn tables(db: &Connection) -> rusqlite::Result<()> {
    // Titles nobody plays from here are there too: something watched may have left the playlist since. `has`: it can be
    // played. `own`: only its playlist describes it. A copy's `hint` is the title it was matched to, `words` the one its
    // playlist makes of it, and `id` which of the two it goes by.
    db.execute_batch("
        CREATE TABLE IF NOT EXISTS about (k TEXT PRIMARY KEY, v) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS lists (src TEXT NOT NULL, action TEXT NOT NULL, stamp TEXT NOT NULL, PRIMARY KEY (src, action)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS titles (show INTEGER NOT NULL, id INTEGER NOT NULL, title TEXT NOT NULL, lower TEXT NOT NULL, key TEXT NOT NULL, said TEXT NOT NULL DEFAULT '',
            year INTEGER, poster TEXT, backdrop TEXT, overview TEXT, genres TEXT, tags TEXT, rating REAL, network TEXT, network_logo TEXT, status TEXT,
            language TEXT, nsfw INTEGER NOT NULL DEFAULT 0, own INTEGER NOT NULL DEFAULT 0, has INTEGER NOT NULL DEFAULT 0,
            quality INTEGER NOT NULL DEFAULT 0, added INTEGER NOT NULL DEFAULT 0,
            seen INTEGER GENERATED ALWAYS AS (poster IS NOT NULL AND nsfw = 0) VIRTUAL, PRIMARY KEY (show, id));
        CREATE TABLE IF NOT EXISTS copies (show INTEGER NOT NULL, src TEXT NOT NULL, item TEXT NOT NULL, id INTEGER, hint INTEGER, words INTEGER,
            ext TEXT, quality INTEGER NOT NULL, added INTEGER NOT NULL, name TEXT NOT NULL, cover TEXT, PRIMARY KEY (show, src, item)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS names (piece INTEGER PRIMARY KEY, names BLOB NOT NULL);
    ")
}

/// Made after the first fill: one pass each, instead of a place looked up in five of them for every row.
fn indexes(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("
        CREATE INDEX IF NOT EXISTS copies_of ON copies (show, id, src, quality, added);
        CREATE INDEX IF NOT EXISTS copies_hint ON copies (show, hint);
        CREATE INDEX IF NOT EXISTS titles_shown ON titles (show, has, lower, id, added, year, rating, tags, quality, seen);
        CREATE INDEX IF NOT EXISTS titles_key ON titles (show, key);
        CREATE INDEX IF NOT EXISTS titles_said ON titles (show, said);
    ")
}

/// This connection's own words for SQL: a title as it's searched, paired and spoken of by.
fn teach(db: &Connection) -> rusqlite::Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    db.create_scalar_function("small", 1, flags, |c| Ok(c.get::<Option<String>>(0)?.map(|t| t.to_lowercase())))?;
    db.create_scalar_function("own_key", 2, flags, |c| Ok(own_key(&c.get::<String>(0)?, c.get(1)?)))?;
    db.create_scalar_function("said", 1, flags, |c| Ok(jasktv_engine::live::names::words(&c.get::<String>(0)?)))?;
    // ",drama,sci-fi,": one of them is found whole.
    db.create_scalar_function("tags", 1, flags, |c| {
        let g: Option<String> = c.get(0)?;
        Ok(g.map(|g| format!(",{},", g.split(',').map(|g| g.trim().to_lowercase()).collect::<Vec<_>>().join(","))))
    })
}

/// Hands over a list's rows one at a time: it's tens of MB, and never held whole.
fn each<T: serde::de::DeserializeOwned>(file: &Path, row: impl FnMut(T)) -> bool {
    struct Rows<T, F>(F, std::marker::PhantomData<T>);
    impl<'de, T: serde::de::DeserializeOwned, F: FnMut(T)> serde::de::Visitor<'de> for Rows<T, F> {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("a list") }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(mut self, mut all: A) -> Result<(), A::Error> {
            while let Some(one) = all.next_element()? { (self.0)(one) }
            Ok(())
        }
    }
    let Ok(f) = std::fs::File::open(file) else { return false };
    let mut json = serde_json::Deserializer::from_reader(std::io::BufReader::with_capacity(256 << 10, f));
    serde::Deserializer::deserialize_seq(&mut json, Rows(row, std::marker::PhantomData)).is_ok()
}

/// One of a playlist's lists, as it is on disk.
pub(super) struct List {
    pub src: String,
    /// The playlist's name in the match database.
    pub source: String,
    pub shows: bool,
    /// Says which bytes the file has.
    pub stamp: String,
    pub file: Option<std::path::PathBuf>,
    /// Nothing identifies its titles (no TMDB key, or no matches yet), so they're what the playlist says they are.
    pub words: bool,
}

pub(super) struct Keeper {
    db: Connection,
    revision: i64,
    /// Lists that can't be read, by what they were: the same bytes won't do better another time.
    bad: HashSet<String>,
}

impl Keeper {
    /// Removes the file.
    pub fn forget(dir: &Path) {
        for end in ["", "-wal", "-shm"] { let _ = std::fs::remove_file(dir.join(format!("{NAME}{end}"))); }
    }

    /// `matches`: the match database's file.
    pub fn open(dir: &Path, matches: Option<&Path>) -> Result<Keeper, String> {
        let _ = std::fs::create_dir_all(dir);
        // What there was before this was read whole into memory.
        let _ = std::fs::remove_file(dir.join("index.cache"));
        let path = dir.join(NAME);
        let open = || -> rusqlite::Result<Keeper> {
            let db = Connection::open(&path)?;
            db.busy_timeout(std::time::Duration::from_secs(20))?;
            db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA journal_size_limit = 4194304; PRAGMA temp_store = FILE; PRAGMA cache_size = -4096;")?;
            let shape: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            if shape != SHAPE {
                db.execute_batch("DROP TABLE IF EXISTS about; DROP TABLE IF EXISTS lists; DROP TABLE IF EXISTS titles; DROP TABLE IF EXISTS copies; DROP TABLE IF EXISTS names;")?;
                db.pragma_update(None, "user_version", SHAPE)?;
            }
            tables(&db)?;
            teach(&db)?;
            if let Some(m) = matches { db.execute("ATTACH ? AS m", [m.display().to_string()])?; }
            let revision = db.query_row("SELECT v FROM about WHERE k = 'revision'", [], |r| r.get(0)).optional()?.unwrap_or(0);
            Ok(Keeper { db, revision, bad: HashSet::new() })
        };
        open().or_else(|e| {
            // Damaged, or not a database: everything in it can be had again.
            eprintln!("api: the catalogue is made anew ({e})");
            Self::forget(dir);
            open()
        }).map_err(|e| e.to_string())
    }

    /// Lets go of what its connection holds for next time.
    pub fn rest(&self) { shrink(&self.db); }

    /// The last thing the match database noted.
    fn noted(&self) -> rusqlite::Result<i64> { self.db.query_row("SELECT COALESCE(max(n), 0) FROM m.touched", [], |r| r.get(0)) }

    /// Whether there is anything to do. A look, no more: it's asked every few seconds.
    pub fn stale(&self, lists: &[List]) -> bool {
        self.revision == 0 || !self.names_are_current() || lists.iter().any(|l| other(&self.db, &self.bad, l).unwrap_or(false)) || self.others(lists) || self.noted().unwrap_or(0) > 0
    }

    /// Whether `names` was written this way, and for the titles as they are: a version of the app from before it changes
    /// them without it.
    fn names_are_current(&self) -> bool {
        let of: Option<String> = self.db.query_row("SELECT v FROM about WHERE k = 'names'", [], |r| r.get(0)).optional().unwrap_or(None);
        of == Some(names_mark(self.revision))
    }

    /// Whether it has a playlist that is gone.
    fn others(&self, lists: &[List]) -> bool {
        let Ok(mut st) = self.db.prepare_cached("SELECT DISTINCT src FROM lists") else { return false };
        let gone = st.query_map([], |r| r.get::<_, String>(0)).is_ok_and(|all| all.flatten().any(|s| !lists.iter().any(|l| l.src == s)));
        gone
    }

    /// Takes over what changed. Returns whether anything did, and what the match database noted that is now in: that can go.
    pub fn update(&mut self, lists: &[List]) -> rusqlite::Result<(bool, i64)> {
        let first = self.revision == 0;
        let unnamed = !self.names_are_current();
        // Read before the rows are, so that nothing written meanwhile is missed.
        let noted = self.noted()?;
        let tx = self.db.transaction()?;
        tx.execute_batch("CREATE TEMP TABLE IF NOT EXISTS dirty (show INTEGER, id INTEGER, PRIMARY KEY (show, id)) WITHOUT ROWID; DELETE FROM dirty;
            CREATE TEMP TABLE IF NOT EXISTS seen (item TEXT PRIMARY KEY) WITHOUT ROWID;")?;

        // What TMDB says of the titles.
        for show in [false, true] {
            let (table, more, ok) = if show {
                ("canonical_shows", "network, networkLogo, CASE WHEN status = 'Ended' THEN 'Ended' WHEN status = 'Canceled' THEN 'Cancelled' WHEN status IS NOT NULL THEN 'Running' END", "validated = 1 AND title IS NOT NULL")
            } else {
                ("canonical_movies", "NULL, NULL, NULL", "true")
            };
            let which = if first { "" } else { "AND tmdbId IN (SELECT id FROM m.touched WHERE what = ?2)" };
            let sql = format!("INSERT INTO titles (show, id, title, lower, key, said, year, poster, backdrop, overview, genres, tags, rating, language, network, network_logo, status)
                SELECT ?1, tmdbId, title, small(title), own_key(title, year), said(title), year, posterUrl, backdropUrl, synopsis, genres, tags(genres), rating, originalLanguage, {more}
                FROM m.{table} WHERE {ok} {which}
                ON CONFLICT (show, id) DO UPDATE SET title = excluded.title, lower = excluded.lower, key = excluded.key, said = excluded.said, year = excluded.year, poster = excluded.poster,
                    backdrop = excluded.backdrop, overview = excluded.overview, genres = excluded.genres, tags = excluded.tags, rating = excluded.rating, language = excluded.language,
                    network = excluded.network, network_logo = excluded.network_logo, status = excluded.status, own = 0, nsfw = 0");
            if first { tx.execute(&sql, [show])?; } else {
                tx.execute(&sql, params![show, if show { "show" } else { "movie" }])?;
                // A copy that waited for its title to be described.
                tx.execute("INSERT OR IGNORE INTO dirty SELECT ?1, id FROM m.touched WHERE what = ?2 AND id IS NOT NULL", params![show, if show { "show" } else { "movie" }])?;
            }
        }

        // The playlists' lists that aren't as they were.
        let mut whole = first;
        for l in lists {
            if !other(&tx, &self.bad, l)? { continue; }
            if !read_list(&tx, l)? {
                eprintln!("api: a playlist's list of {} can't be read; the one before it stays", if l.shows { "shows" } else { "films" });
                self.bad.insert(mark(l));
                continue;
            }
            whole = true;
            tx.execute("INSERT OR REPLACE INTO lists VALUES (?, ?, ?)", params![l.src, l.shows, mark(l)])?;
        }
        let here: Vec<&str> = lists.iter().map(|l| l.src.as_str()).collect();
        let marks = vec!["?"; here.len()].join(",");
        whole |= tx.execute(&format!("DELETE FROM lists WHERE src NOT IN ({marks})"), params_from_iter(&here))? > 0;
        if whole { tx.execute(&format!("DELETE FROM copies WHERE src NOT IN ({marks})"), params_from_iter(&here))?; }

        // Films matched, or matched to something else.
        if !first {
            for l in lists.iter().filter(|l| !l.shows) {
                let mut st = tx.prepare_cached("SELECT DISTINCT item FROM m.touched WHERE what = 'match' AND source = ?")?;
                let items: Vec<String> = st.query_map([&l.source], |r| r.get(0))?.collect::<Result<_, _>>()?;
                for item in items {
                    let hint = matched(&tx, &l.source, &item)?;
                    let was: Option<(Option<i64>, Option<i64>)> = tx.prepare_cached("SELECT id, hint FROM copies WHERE show = 0 AND src = ? AND item = ?")?
                        .query_row(params![l.src, item], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
                    let Some((id, held)) = was.filter(|w| w.1 != hint) else { continue };
                    tx.prepare_cached("UPDATE copies SET hint = ? WHERE show = 0 AND src = ? AND item = ?")?.execute(params![hint, l.src, item])?;
                    for id in [id, held, hint].into_iter().flatten() { tx.prepare_cached("INSERT OR IGNORE INTO dirty VALUES (0, ?)")?.execute([id])?; }
                }
            }
        }

        // Which title each copy goes by, then what a title's copies come to. Only rows that differ are written.
        let goes_by = "CASE WHEN EXISTS (SELECT 1 FROM titles t WHERE t.show = copies.show AND t.id = hint AND t.own = 0) THEN hint ELSE words END";
        let sums = "(SELECT count(*) > 0, COALESCE(max(quality), 0), COALESCE(max(added), 0) FROM copies c WHERE c.show = titles.show AND c.id = titles.id)";
        let mut changed = whole;
        if first { indexes(&tx)?; }
        if whole {
            tx.execute(&format!("UPDATE copies SET id = {goes_by} WHERE id IS NOT {goes_by}"), [])?;
            tx.execute(&format!("UPDATE titles SET (has, quality, added) = {sums} WHERE (has, quality, added) IS NOT {sums}"), [])?;
            tx.execute("DELETE FROM titles WHERE own = 1 AND has = 0", [])?;
        } else {
            tx.execute(&format!("UPDATE copies SET id = {goes_by} WHERE id IS NOT {goes_by} AND (show, hint) IN (SELECT show, id FROM dirty)"), [])?;
            tx.execute(&format!("UPDATE copies SET id = {goes_by} WHERE id IS NOT {goes_by} AND (show, id) IN (SELECT show, id FROM dirty)"), [])?;
            tx.execute(&format!("UPDATE titles SET (has, quality, added) = {sums} WHERE (show, id) IN (SELECT show, id FROM dirty) AND (has, quality, added) IS NOT {sums}"), [])?;
            tx.execute("DELETE FROM titles WHERE own = 1 AND has = 0 AND (show, id) IN (SELECT show, id FROM dirty)", [])?;
            // One that is described anew looks different, if it can be seen at all.
            changed |= tx.query_row("SELECT EXISTS (SELECT 1 FROM dirty d JOIN titles t ON t.show = d.show AND t.id = d.id WHERE t.has = 1)", [], |r| r.get::<_, bool>(0))?;
        }
        if changed {
            self.revision += 1;
            tx.execute("INSERT OR REPLACE INTO about VALUES ('revision', ?)", [self.revision])?;
        }
        write_names(&tx, whole || unnamed)?;
        tx.execute("INSERT OR REPLACE INTO about VALUES ('names', ?)", [names_mark(self.revision)])?;
        tx.commit()?;
        if whole { let _ = self.db.execute_batch("PRAGMA optimize; PRAGMA wal_checkpoint(TRUNCATE);"); }
        self.rest();
        Ok((changed, noted))
    }
}

/// A connection keeps the pages it read lately, and its questions ready.
pub(crate) fn shrink(db: &Connection) {
    db.flush_prepared_statement_cache();
    let _ = db.execute_batch("PRAGMA shrink_memory;");
}

/// What `about` says of `names`: how it was written, and for which titles.
fn names_mark(revision: i64) -> String { format!("{NAMES}|{revision}") }

fn mark(l: &List) -> String { format!("{}|{}|{}", l.source, l.stamp, u8::from(l.words)) }

/// Whether a list isn't the one that was read. One whose file is gone is, as long as it's the same playlist's: what it
/// had stays until there is another.
fn other(db: &Connection, bad: &HashSet<String>, l: &List) -> rusqlite::Result<bool> {
    let was: Option<String> = db.query_row("SELECT stamp FROM lists WHERE src = ? AND action = ?", params![l.src, l.shows], |r| r.get(0)).optional()?;
    let now = mark(l);
    Ok(match was {
        Some(was) if l.file.is_none() => !was.starts_with(&format!("{}|", l.source)),
        was => was.as_deref() != Some(&now) && !bad.contains(&now),
    })
}

/// The film a playlist's row was matched to.
fn matched(db: &Connection, source: &str, item: &str) -> rusqlite::Result<Option<i64>> {
    db.prepare_cached("SELECT tmdbId FROM m.movie_identity_matches WHERE source = ? AND streamId = ? AND tmdbId IS NOT NULL AND confidence >= 0.95")?
        .query_row([source, item], |r| r.get(0)).optional()
}

/// Reads a list into `copies`. False when the file can't be read whole: it's tried again.
fn read_list(tx: &Connection, l: &List) -> rusqlite::Result<bool> {
    let Some(file) = &l.file else {
        tx.execute("DELETE FROM copies WHERE show = ? AND src = ?", params![l.shows, l.src])?;
        return Ok(true);
    };
    tx.execute_batch("SAVEPOINT list; DELETE FROM seen;")?;
    let mut failed = None;
    let mut put = |item: String, name: String, ext: Option<String>, added: i64, cover: Option<String>, hint: Option<i64>, words: Option<Info>| {
        if item.is_empty() || failed.is_some() { return; }
        let mut write = || -> rusqlite::Result<()> {
            tx.prepare_cached("INSERT OR IGNORE INTO seen VALUES (?)")?.execute([&item])?;
            if let Some(i) = &words {
                tx.prepare_cached("INSERT OR IGNORE INTO titles (show, id, title, lower, key, said, year, poster, backdrop, overview, genres, tags, rating, nsfw, own)
                    VALUES (?1, ?2, ?3, small(?3), own_key(?3, ?4), said(?3), ?4, ?5, ?6, ?7, ?8, tags(?8), ?9, ?10, 1)")?
                    .execute(params![l.shows, i.tmdb, i.title, i.year, i.poster, i.backdrop, i.overview, i.genres.join(","), i.rating, i.nsfw])?;
            }
            tx.prepare_cached("INSERT INTO copies (show, src, item, hint, words, ext, quality, added, name, cover, id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10,
                    CASE WHEN EXISTS (SELECT 1 FROM titles t WHERE t.show = ?1 AND t.id = ?4 AND t.own = 0) THEN ?4 ELSE ?5 END)
                ON CONFLICT (show, src, item) DO UPDATE SET hint = excluded.hint, words = excluded.words, ext = excluded.ext, quality = excluded.quality, added = excluded.added,
                    name = excluded.name, cover = excluded.cover
                WHERE (hint, words, ext, quality, added, name, cover) IS NOT (excluded.hint, excluded.words, excluded.ext, excluded.quality, excluded.added, excluded.name, excluded.cover)")?
                .execute(params![l.shows, l.src, item, hint, words.map(|i| i.tmdb), ext, super::quality(&name), added, name, cover])?;
            Ok(())
        };
        if let Err(e) = write() { failed = Some(e); }
    };
    let (text, num) = (super::text, super::num);
    let ext = |v: &serde_json::Value| Some(text(v)).filter(|e| !e.is_empty()).or_else(|| Some("mp4".into()));
    let web = |v: &serde_json::Value| Some(text(v)).filter(|c| c.starts_with("http"));
    let hint = |item: &str| matched(tx, &l.source, item).ok().flatten();
    let known = |id: i64| Some(id).filter(|id| *id > 0);
    let read = match (l.shows, l.words) {
        (false, false) => each(file, |r: VodRow| { let item = text(&r.stream_id); let h = hint(&item); put(item, text(&r.name), ext(&r.container_extension), num(&r.added), None, h, None) }),
        (false, true) => each(file, |r: Words| { let item = text(&r.stream_id); let h = hint(&item); put(item, text(&r.name), ext(&r.container_extension), num(&r.added), None, h, r.info(false)) }),
        (true, false) => each(file, |r: SeriesRow| put(text(&r.series_id), text(&r.name), None, num(&r.last_modified), web(&r.cover), known(num(&r.tmdb)), None)),
        (true, true) => each(file, |r: Words| put(text(&r.series_id), text(&r.name), None, num(&r.last_modified), web(&r.cover), known(num(&r.tmdb)), r.info(true))),
    };
    if let Some(e) = failed { return Err(e); }
    if !read {
        tx.execute_batch("ROLLBACK TO list; RELEASE list;")?;
        return Ok(false);
    }
    tx.execute("DELETE FROM copies WHERE show = ? AND src = ? AND item NOT IN (SELECT item FROM seen)", params![l.shows, l.src])?;
    tx.execute_batch("DELETE FROM seen; RELEASE list;")?;
    Ok(true)
}

impl Index {
    pub fn open(dir: &Path, logins: Vec<Login>) -> Result<Index, String> {
        let open = || -> rusqlite::Result<Index> {
            let db = Connection::open_with_flags(dir.join(NAME), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
            db.busy_timeout(std::time::Duration::from_secs(5))?;
            teach(&db)?;
            // The pages read lately, a few MB of them: what is on screen, or was a moment ago.
            db.execute_batch("PRAGMA cache_size = -4096; PRAGMA temp_store = MEMORY;
                CREATE TEMP TABLE mine (slot INTEGER PRIMARY KEY, show INTEGER, id INTEGER, key TEXT, lower TEXT, added INTEGER, year INTEGER, rating REAL, tags TEXT, listed INTEGER);
                CREATE TEMP TABLE pairs (show INTEGER, id INTEGER, slot INTEGER, PRIMARY KEY (show, id)) WITHOUT ROWID;")?;
            db.set_prepared_statement_cache_capacity(48);
            let count = |show: bool| db.query_row("SELECT count(*) FROM titles WHERE show = ? AND has = 1", [show], |r| r.get::<_, i64>(0)).map(|n| n as usize);
            let counts = [count(false)?, count(true)?];
            let revision: i64 = db.query_row("SELECT v FROM about WHERE k = 'revision'", [], |r| r.get(0))?;
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut h = DefaultHasher::new();
            revision.hash(&mut h);
            for l in &logins { (&l.uid, &l.url, &l.user, &l.pass, &l.agent, &l.name).hash(&mut h); }
            Ok(Index { fingerprint: h.finish(), logins: Vec::new(), counts, db: Mutex::new(db), paired: Mutex::new(None) })
        };
        let mut index = open().map_err(|e| e.to_string())?;
        index.logins = logins;
        Ok(index)
    }

    /// Nobody asks anything for now.
    pub fn rest(&self) { shrink(&self.db.lock().unwrap()); }

    /// Runs one question. One that fails (the file went away) has no answer, and says so in the log.
    fn ask<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Option<T> {
        f(&self.db.lock().unwrap()).inspect_err(|e| if !matches!(e, rusqlite::Error::QueryReturnedNoRows) { eprintln!("api: the catalogue: {e}") }).ok()
    }

    fn login(&self, src: &str) -> Option<usize> { self.logins.iter().position(|l| l.uid == src) }

    /// How many films, or shows, can be played from a playlist.
    pub fn count(&self, shows: bool) -> usize { self.counts[usize::from(shows)] }

    /// What is known of a title, whether or not a playlist still has it.
    pub fn info(&self, show: bool, id: i64) -> Option<Info> {
        self.ask(|db| db.prepare_cached(&format!("SELECT {INFO} FROM titles WHERE show = ? AND id = ?"))?.query_row(params![show, id], info_of))
    }

    /// The best quality a title's copies have: 0 without one.
    pub fn best(&self, show: bool, id: i64) -> i32 {
        self.ask(|db| db.prepare_cached("SELECT quality FROM titles WHERE show = ? AND id = ?")?.query_row(params![show, id], |r| r.get(0))).unwrap_or(0)
    }

    /// A title a playlist has, and its best quality.
    pub fn listed(&self, show: bool, id: i64) -> Option<(Info, i32)> {
        self.ask(|db| db.prepare_cached(&format!("SELECT {INFO}, quality FROM titles WHERE show = ? AND id = ? AND has = 1"))?.query_row(params![show, id], |r| Ok((info_of(r)?, r.get(13)?))))
    }

    pub fn films(&self, id: i64) -> Vec<FilmCopy> {
        self.copies(false, id, |login, r| Ok(FilmCopy { login, stream: r.get(1)?, quality: r.get(2)?, added: r.get(3)?, ext: r.get(4)?, name: r.get(5)? }))
    }

    pub fn shows(&self, id: i64) -> Vec<ShowCopy> {
        self.copies(true, id, |login, r| Ok(ShowCopy { login, series: r.get(1)?, quality: r.get(2)?, added: r.get(3)? }))
    }

    fn copies<T>(&self, show: bool, id: i64, row: impl Fn(usize, &rusqlite::Row) -> rusqlite::Result<T>) -> Vec<T> {
        let all = self.ask(|db| {
            // Said by name: SQLite's own guess is to read through every copy of every film, half a second and more.
            let mut st = db.prepare_cached("SELECT src, item, quality, added, COALESCE(ext, ''), name FROM copies INDEXED BY copies_of WHERE show = ? AND id = ?")?;
            let mut rows = st.query(params![show, id])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                if let Some(login) = self.login(&r.get::<_, String>(0)?) { out.push((login, row(login, r)?)); }
            }
            Ok(out)
        });
        let mut all = all.unwrap_or_default();
        all.sort_by_key(|(login, _)| *login);
        all.into_iter().map(|(_, c)| c).collect()
    }

    /// The film a playlist's stream is.
    pub fn film_of(&self, login: usize, stream: &str) -> Option<i64> { self.series(false, login, stream)?.0 }

    /// The show a playlist's series is, if that is known, and what the playlist calls it and has for a picture.
    pub fn show_of(&self, login: usize, series: &str) -> Option<(Option<i64>, String, Option<String>)> { self.series(true, login, series) }

    fn series(&self, show: bool, login: usize, item: &str) -> Option<(Option<i64>, String, Option<String>)> {
        let src = &self.logins.get(login)?.uid;
        self.ask(|db| db.prepare_cached("SELECT id, name, cover FROM copies WHERE show = ? AND src = ? AND item = ?")?.query_row(params![show, src, item], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))))
    }

    /// The titles that go by these words (names::words), and whether each can be played.
    pub fn named(&self, show: bool, words: &str) -> Vec<(Info, bool)> {
        self.ask(|db| db.prepare_cached(&format!("SELECT {INFO}, has FROM titles WHERE show = ? AND said = ?"))?.query_map(params![show, words], |r| Ok((info_of(r)?, r.get(13)?)))?.collect()).unwrap_or_default()
    }

    /// The first [n] from A to Z.
    pub fn first(&self, shows: bool, n: usize) -> Vec<i64> {
        self.ask(|db| db.prepare_cached("SELECT id FROM titles WHERE show = ? AND has = 1 ORDER BY lower, id LIMIT ?")?.query_map(params![shows, n as i64], |r| r.get(0))?.collect()).unwrap_or_default()
    }

    /// The titles with a picture that come first by [by], of those [only] lets through.
    pub fn leading(&self, shows: bool, only: &str, by: &str, n: usize) -> Vec<i64> {
        self.ask(|db| db.prepare_cached(&format!("SELECT id FROM titles WHERE show = ? AND has = 1 AND seen = 1 AND ({only}) ORDER BY {by} DESC, lower, id LIMIT ?"))?
            .query_map(params![shows, n as i64], |r| r.get(0))?.collect()).unwrap_or_default()
    }

    /// Hands over every title with a picture that is rated at least so well, with how many copies there are of it: read off
    /// an index and `names`, so no title's own row is touched. It takes a moment and holds this connection meanwhile: for one
    /// opened for it (personal.rs).
    pub fn weighed(&self, shows: bool, least: f64, mut f: impl FnMut(Weighed, Option<&str>)) {
        self.ask(|db| {
            let mut many: Vec<(i64, u8)> = Vec::new();
            let mut st = db.prepare_cached("SELECT names FROM names")?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                Known::each(r.get_ref(0)?.as_blob().unwrap_or_default(), |k, _| if k.show == shows && k.many > 1 && k.rating.is_some_and(|r| r >= least) { many.push((k.id, k.many as u8)) });
            }
            many.sort_unstable();
            let mut st = db.prepare_cached("SELECT id, year, rating, tags FROM titles WHERE show = ? AND has = 1 AND seen = 1 AND rating >= ?")?;
            let mut rows = st.query(params![shows, least])?;
            while let Some(r) = rows.next()? {
                let id = r.get(0)?;
                let copies = many.binary_search_by_key(&id, |m| m.0).map_or(1, |n| many[n].1);
                f(Weighed { id, year: r.get::<_, Option<i16>>(1)?.unwrap_or(0), rating: r.get(2)?, many: copies }, r.get_ref(3)?.as_str().ok());
            }
            Ok(())
        });
    }

    /// The films or shows whose name is this, or begins with it and goes on as a series does: "heat", "heat 2", "heat: part 3".
    /// With its year, and whether that is all its name is.
    pub fn series_named(&self, shows: bool, base: &str) -> Vec<(i64, Option<i64>, bool)> {
        self.ask(|db| db.prepare_cached("SELECT id, year, lower FROM titles WHERE show = ?1 AND has = 1 AND lower >= ?2 AND lower < ?2 || char(1114111) AND seen = 1 LIMIT 200")?
            .query_map(params![shows, base], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?)))?.collect::<rusqlite::Result<Vec<_>>>())
            .unwrap_or_default().into_iter().filter(|(_, _, name)| super::personal::series_of(name) == base).map(|(id, year, name)| (id, year, name == base)).collect()
    }

    /// Whether a playlist's own name for a copy says it's for adults only: TMDB doesn't always.
    pub fn for_adults(&self, show: bool, id: i64) -> bool {
        self.ask(|db| Ok(db.prepare_cached("SELECT name FROM copies INDEXED BY copies_of WHERE show = ? AND id = ?")?.query_map(params![show, id], |r| r.get::<_, String>(0))?
            .flatten().any(|n| super::tag(&n).is_some_and(|(t, _)| t.contains("XXX"))))).unwrap_or(false)
    }

    /// Pairs your own files with the playlists' titles, once for each change of either: by TMDB id, else by title and year.
    fn pair(&self, db: &Connection, owned: &Arc<Vec<Owned>>) -> rusqlite::Result<()> {
        let mut paired = self.paired.lock().unwrap();
        if paired.as_ref().is_some_and(|p| Arc::ptr_eq(&p.owned, owned)) { return Ok(()); }
        db.execute_batch("BEGIN; DELETE FROM mine; DELETE FROM pairs;")?;
        {
            let mut st = db.prepare_cached("INSERT INTO mine VALUES (?, ?, ?, ?, ?, ?, ?, ?, tags(?), ?)")?;
            for (slot, o) in owned.iter().enumerate() {
                let genres = o.card["genres"].as_array().map(|g| g.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(","));
                st.execute(params![slot as i64, o.show, o.tmdb, o.own_key, o.title_lower, o.card["added"].as_i64().unwrap_or(0), o.card["year"].as_i64(), o.card["rating"].as_f64(), genres, o.card["playlists"] == true])?;
            }
        }
        db.execute_batch("INSERT INTO pairs SELECT t.show, t.id, min(m.slot) FROM mine m CROSS JOIN titles t ON t.show = m.show AND t.id = m.id WHERE t.has = 1 GROUP BY t.show, t.id;
            INSERT OR IGNORE INTO pairs SELECT t.show, t.id, min(m.slot) FROM mine m CROSS JOIN titles t INDEXED BY titles_key ON t.show = m.show AND t.key = m.key WHERE t.has = 1 GROUP BY t.show, t.id;
            COMMIT;")?;
        let titles = db.prepare_cached("SELECT show, id FROM pairs")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        let mut alone = Vec::new();
        let mut st = db.prepare_cached("SELECT show, slot, lower, year, rating FROM mine m WHERE NOT EXISTS (SELECT 1 FROM pairs p WHERE p.show = m.show AND p.slot = m.slot)")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? { Known::put(&mut alone, r.get(0)?, r.get(1)?, r.get_ref(2)?.as_str().unwrap_or(""), r.get(3)?, r.get(4)?, 0); }
        *paired = Some(Paired { owned: owned.clone(), titles, alone });
        Ok(())
    }

    /// What someone typed, among every film and show of every source: the likeliest first, a title once. Every title's name
    /// is read for it (`names`), a piece at a time, and nothing is kept.
    pub fn find(&self, owned: &Arc<Vec<Owned>>, typed: &str, limit: usize) -> Vec<(bool, Entry)> {
        self.weigh(owned, typed, limit).into_iter().map(|(show, e, _)| (show, e)).collect()
    }

    /// The same, with what each title counts for besides how well its name fits: the same whatever is typed.
    pub fn weigh(&self, owned: &Arc<Vec<Owned>>, typed: &str, limit: usize) -> Vec<(bool, Entry, f64)> {
        /// Of a very short word there are thousands. More than this aren't told apart by how many copies they have.
        const WEIGHED: usize = 6000;
        /// With nothing that fits at least this well as it's written, a word may have been a slip.
        const SURE: f64 = 45.0;
        let Some(q) = Query::new(typed) else { return Vec::new() };
        struct Hit { score: f64, weight: f64, show: bool, own: bool, n: i64, many: i64 }
        self.ask(|db| {
            self.pair(db, owned)?;
            let paired = self.paired.lock().unwrap();
            let Some(paired) = paired.as_ref() else { return Ok(Vec::new()) };
            let read = |close: bool| -> rusqlite::Result<Vec<Hit>> {
                let mut hits = Vec::new();
                let mut room = Name::default();
                let mut look = |all: &[u8], own: bool| Known::each(all, |k, _| {
                    if !q.may_fit(k.marks, close) { return; }
                    let Some(fit) = std::str::from_utf8(k.line).ok().and_then(|line| q.fits(line, k.year, close, &mut room)) else { return };
                    // Between names that fit alike, the better liked. Without votes a rating says little, so it's little.
                    let liked = k.rating.map_or(-2.0, |r| (r - 6.0).clamp(-3.0, 3.0));
                    hits.push(Hit { score: f64::from(fit) + liked, weight: liked, own, show: k.show, n: k.id, many: k.many });
                });
                let mut st = db.prepare_cached("SELECT names FROM names")?;
                let mut rows = st.query([])?;
                while let Some(r) = rows.next()? { look(r.get_ref(0)?.as_blob().unwrap_or_default(), false); }
                look(&paired.alone, true);
                Ok(hits)
            };
            let mut hits = read(false)?;
            if hits.iter().all(|h| h.score < SURE) {
                let known: HashSet<(bool, bool, i64)> = hits.iter().map(|h| (h.show, h.own, h.n)).collect();
                hits.extend(read(true)?.into_iter().filter(|h| !known.contains(&(h.show, h.own, h.n))));
            }
            // The likeliest so many, in order.
            let best = |hits: &mut Vec<Hit>, n: usize| {
                let order = |a: &Hit, b: &Hit| b.score.total_cmp(&a.score).then((a.own, a.show, a.n).cmp(&(b.own, b.show, b.n)));
                if hits.len() > n { hits.select_nth_unstable_by(n, order); hits.truncate(n); }
                hits.sort_unstable_by(order);
            };
            best(&mut hits, WEIGHED);
            // Many copies of what many people watch. Your own you chose to have.
            for h in &mut hits {
                let more = 6.0 * (1.0 + h.many as f64).log2() + if h.own || paired.titles.contains(&(h.show, h.n)) { 8.0 } else { 0.0 };
                h.score += more;
                h.weight += more;
            }
            best(&mut hits, limit);
            let mut title = db.prepare_cached(&format!("SELECT {INFO}, quality, added, EXISTS (SELECT 1 FROM pairs p WHERE p.show = titles.show AND p.id = titles.id) FROM titles WHERE show = ? AND id = ?"))?;
            hits.into_iter().map(|h| Ok((h.show, if h.own { Entry::Owned(h.n as usize) } else {
                title.query_row(params![h.show, h.n], |r| Ok(Entry::Listed { info: info_of(r)?, quality: r.get(13)?, added: r.get(14)?, owned: r.get(15)? }))?
            }, h.weight))).collect()
        }).unwrap_or_default()
    }

    /// A page of everything there is, every source's: a title once, however many have it. And how many there are in all.
    pub fn page(&self, owned: &Arc<Vec<Owned>>, w: &Wanted) -> (Vec<Entry>, usize) {
        let answer = self.ask(|db| {
            self.pair(db, owned)?;
            let (mut listed, mut mine) = (String::from("t.show = ?1 AND t.has = 1"), String::from("m.show = ?1"));
            // What a playlist doesn't have isn't paired with it either, so then the file stands by itself.
            let mut paired = String::from("SELECT 1 FROM pairs p WHERE p.show = m.show AND p.slot = m.slot");
            let (mut quality, mut added) = ("t.quality".to_string(), "t.added".to_string());
            let mut given: Vec<Sql> = vec![Sql::from(w.shows)];
            let mut give = |v: String| { given.push(Sql::from(v)); format!("?{}", given.len()) };
            if let Some(src) = w.playlist {
                let src = give(src.to_string());
                let of = |id: &str| format!("FROM copies c WHERE c.show = ?1 AND c.id = {id} AND c.src = {src}");
                listed += &format!(" AND EXISTS (SELECT 1 {})", of("t.id"));
                paired += &format!(" AND EXISTS (SELECT 1 {})", of("p.id"));
                quality = format!("(SELECT max(c.quality) {})", of("t.id"));
                added = format!("(SELECT max(c.added) {})", of("t.id"));
            }
            mine += &format!(" AND NOT EXISTS ({paired})");
            match w.scope {
                "server" => listed += " AND EXISTS (SELECT 1 FROM pairs p WHERE p.show = t.show AND p.id = t.id)",
                "playlists" => mine += " AND m.listed = 1",
                _ => {}
            }
            if !w.q.is_empty() {
                let q = give(w.q.to_string());
                listed += &format!(" AND instr(t.lower, {q})");
                mine += &format!(" AND instr(m.lower, {q})");
            }
            if !w.genre.is_empty() {
                let g = give(format!(",{},", w.genre.to_lowercase()));
                listed += &format!(" AND instr(t.tags, {g})");
                mine += &format!(" AND instr(m.tags, {g})");
            }
            let total: i64 = db.prepare_cached(&format!("SELECT (SELECT count(*) FROM titles t WHERE {listed}) + (SELECT count(*) FROM mine m WHERE {mine})"))?.query_row(params_from_iter(&given), |r| r.get(0))?;
            // `part` keeps your own after a playlist's of the same rank.
            let (first, last) = match w.sort {
                "recent" => ("added DESC,", "lower, part, n"), "year" => ("COALESCE(year, 0) DESC,", "lower, part, n"), "rating" => ("COALESCE(rating, 0) DESC,", "lower, part, n"),
                "title" => ("", "lower, part, n"), _ => ("part,", "CASE part WHEN 0 THEN lower END, n"),
            };
            let sql = format!("SELECT part, n, quality, added FROM (
                    SELECT 0 AS part, t.id AS n, {quality} AS quality, {added} AS added, t.lower AS lower, t.year AS year, t.rating AS rating FROM titles t WHERE {listed}
                    UNION ALL SELECT 1, m.slot, 0, m.added, m.lower, m.year, m.rating FROM mine m WHERE {mine})
                ORDER BY {first} {last} LIMIT {} OFFSET {}", w.limit.min(i32::MAX as usize), w.offset.min(i32::MAX as usize));
            let rows: Vec<(bool, i64, i32, i64)> = db.prepare_cached(&sql)?.query_map(params_from_iter(&given), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<_, _>>()?;
            let mut out = Vec::with_capacity(rows.len());
            let mut title = db.prepare_cached(&format!("SELECT {INFO}, EXISTS (SELECT 1 FROM pairs p WHERE p.show = titles.show AND p.id = titles.id) FROM titles WHERE show = ? AND id = ?"))?;
            for (own, n, quality, added) in rows {
                out.push(if own { Entry::Owned(n as usize) } else { title.query_row(params![w.shows, n], |r| Ok(Entry::Listed { info: info_of(r)?, quality, added, owned: r.get(13)? }))? });
            }
            Ok((out, total as usize))
        });
        answer.unwrap_or_default()
    }
}

/// For tests: a catalogue made by hand.
#[cfg(test)]
pub(super) struct Made { pub dir: std::path::PathBuf, pub logins: Vec<Login>, db: Connection }

#[cfg(test)]
impl Made {
    pub fn new(logins: Vec<Login>) -> Made {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("jasktv-catalogue-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        let k = Keeper::open(&dir, None).unwrap();
        indexes(&k.db).unwrap();
        k.db.execute("INSERT INTO about VALUES ('revision', 1)", []).unwrap();
        Made { dir, logins, db: k.db }
    }
    pub fn title(&self, show: bool, i: &Info) {
        self.db.execute("INSERT INTO titles (show, id, title, lower, key, said, year, poster, backdrop, overview, genres, tags, rating, network, network_logo, status, language, nsfw) VALUES (?1, ?2, ?3, small(?3), own_key(?3, ?4), said(?3), ?4, ?5, ?6, ?7, ?8, tags(?8), ?9, ?10, ?11, ?12, ?13, ?14)",
            params![show, i.tmdb, i.title, i.year, i.poster, i.backdrop, i.overview, i.genres.join(","), i.rating, i.network, i.network_logo, i.status, i.original_language, i.nsfw]).unwrap();
    }
    /// Many titles in one go.
    pub fn at_once(&self, f: impl FnOnce(&Made)) { self.db.execute_batch("BEGIN").unwrap(); f(self); self.db.execute_batch("COMMIT").unwrap(); }
    pub fn copy(&self, show: bool, login: usize, item: &str, id: i64, quality: i32, added: i64, name: &str) {
        self.db.execute("INSERT INTO copies (show, src, item, id, hint, ext, quality, added, name) VALUES (?1, ?2, ?3, ?4, ?4, 'mkv', ?5, ?6, ?7)", params![show, self.logins[login].uid, item, id, quality, added, name]).unwrap();
        self.db.execute("UPDATE titles SET has = 1, quality = max(quality, ?3), added = max(added, ?4) WHERE show = ?1 AND id = ?2", params![show, id, quality, added]).unwrap();
    }
    pub fn index(&self) -> Index { write_names(&self.db, true).unwrap(); Index::open(&self.dir, self.logins.clone()).unwrap() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn login(uid: &str) -> Login { Login { uid: uid.into(), url: String::new(), user: String::new(), pass: String::new(), agent: String::new(), name: uid.into() } }

    /// A match database with the tables this reads, as matcher.rs makes them.
    fn matches(dir: &Path) -> Connection {
        std::fs::create_dir_all(dir).unwrap();
        let db = Connection::open(dir.join("core.db")).unwrap();
        db.execute_batch(crate::matcher::TABLES).unwrap();
        db
    }
    fn film(db: &Connection, id: i64, title: &str) { db.execute("INSERT OR REPLACE INTO canonical_movies VALUES (?, ?, ?, 2001, 'en', '/p', NULL, 'About it', 'Drama, Sci-Fi', 7.5, 100, 1)", params![id, title, title]).unwrap(); }
    fn is(db: &Connection, item: &str, id: Option<i64>) { db.execute("INSERT OR REPLACE INTO movie_identity_matches VALUES ('pl', ?, 'e', ?, 1.0, 'p', '', 1)", params![item, id]).unwrap(); }

    /// What a real catalogue answers, and how long it took: the first time, the middle one of nine,
    /// and that with its answer written. JASKTV_CATALOGUE is a
    /// folder with a copy of one, JASKTV_FIND the words, split by "|". JASKTV_ANSWERS: a file for all that was found, to
    /// hold two ways of looking against each other.
    #[test]
    #[ignore = "needs a real catalogue"]
    fn finds_in_a_real_catalogue() {
        let dir = std::env::var("JASKTV_CATALOGUE").unwrap();
        // As an app does that has one from before `names`.
        let t = std::time::Instant::now();
        let k = Keeper::open(Path::new(&dir), None).unwrap();
        if !k.names_are_current() {
            k.db.execute_batch("BEGIN").unwrap();
            write_names(&k.db, true).unwrap();
            k.db.execute("INSERT OR REPLACE INTO about VALUES ('names', ?)", [names_mark(k.revision)]).unwrap();
            k.db.execute_batch("COMMIT").unwrap();
            println!("the names are written in {} ms", t.elapsed().as_millis());
        }
        let ix = Index::open(Path::new(&dir), vec![]).unwrap();
        let own = Arc::new(vec![]);
        let mut all = String::new();
        for q in std::env::var("JASKTV_FIND").unwrap().split('|') {
            let mut took: Vec<f64> = (0..9).map(|_| { let t = std::time::Instant::now(); ix.find(&own, q, 120); t.elapsed().as_secs_f64() * 1000.0 }).collect();
            let first = took[0];
            took.sort_by(f64::total_cmp);
            let found = ix.find(&own, q, 120);
            let names: Vec<String> = found.iter().map(|(show, e)| match e { Entry::Listed { info, .. } => format!("{}{} {}", info.title, if *show { " (show)" } else { "" }, info.year.unwrap_or(0)), Entry::Owned(n) => format!("own {n}") }).collect();
            // With the cards made of them and written, as they are sent.
            let mut sent: Vec<(f64, usize)> = (0..9).map(|_| {
                let t = std::time::Instant::now();
                let cards: Vec<_> = ix.find(&own, q, 120).into_iter().filter_map(|(show, e)| super::super::entry_card(&own, show, e)).collect();
                let bytes = serde_json::to_vec(&cards).unwrap().len();
                (t.elapsed().as_secs_f64() * 1000.0, bytes >> 10)
            }).collect();
            sent.sort_by(|a, b| a.0.total_cmp(&b.0));
            println!("{q:20} {:4} {first:6.1} {:6.1} {:6.1} ms {:4} KB  {}", found.len(), took[4], sent[4].0, sent[4].1, names[..names.len().min(6)].join(" · "));
            all += &format!("{q}: {}\n", names.join(" · "));
        }
        if let Ok(file) = std::env::var("JASKTV_ANSWERS") { std::fs::write(file, all).unwrap(); }
    }

    /// Everything `names` has, in one order.
    fn names(db: &Connection) -> Vec<(bool, i64, String, i64)> {
        let mut st = db.prepare("SELECT names FROM names").unwrap();
        let mut all = Vec::new();
        for piece in st.query_map([], |r| r.get::<_, Vec<u8>>(0)).unwrap() {
            Known::each(&piece.unwrap(), |k, _| all.push((k.show, k.id, String::from_utf8(k.line.to_vec()).unwrap(), k.many)));
        }
        all.sort();
        all
    }

    #[test]
    fn a_catalogue_from_before_is_searched_without_being_made_again() {
        let dir = std::env::temp_dir().join(format!("jasktv-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let m = matches(&dir);
        film(&m, 1, "Amélie");
        is(&m, "10", Some(1));
        let vod = dir.join("vod.json");
        std::fs::write(&vod, json!([{ "stream_id": 10, "name": "4K | Amelie" }]).to_string()).unwrap();
        let lists = [List { src: "a".into(), source: "pl".into(), shows: false, stamp: "one".into(), file: Some(vod), words: false }];
        let open = || Keeper::open(&dir, Some(&dir.join("core.db"))).unwrap();
        let mut k = open();
        k.update(&lists).unwrap();
        m.execute("DELETE FROM touched", []).unwrap();
        let found = || Index::open(&dir, vec![login("a")]).unwrap().find(&Arc::new(vec![]), "amelie", 9).len();
        // As it was before there were names, and as a version from then leaves it that has changed the titles since.
        for before in ["DROP TABLE names; DELETE FROM about WHERE k = 'names'", "DELETE FROM names; UPDATE about SET v = v + 1 WHERE k = 'revision'"] {
            assert!(!k.stale(&lists));
            k.db.execute_batch(before).unwrap();
            drop(k);
            // Without the list being read again: it's gone.
            let _ = std::fs::remove_file(dir.join("vod.json"));
            k = open();
            assert!(k.stale(&lists));
            assert!(!k.update(&lists).unwrap().0, "nothing else changed");
            assert_eq!((found(), k.stale(&lists)), (1, false));
        }
        drop(k);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_what_changed_is_taken_over() {
        let dir = std::env::temp_dir().join(format!("jasktv-keeper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let m = matches(&dir);
        film(&m, 1, "Alpha");
        is(&m, "10", Some(1));
        is(&m, "11", Some(2));
        let (vod, ser) = (dir.join("vod.json"), dir.join("ser.json"));
        let row = |id: i64, name: &str| json!({ "stream_id": id, "name": name, "container_extension": "mkv", "added": "5" });
        std::fs::write(&vod, json!([row(10, "4K | Alpha"), row(11, "Beta"), row(12, "Unknown")]).to_string()).unwrap();
        std::fs::write(&ser, json!([{ "series_id": 7, "name": "A Show", "tmdb": "70", "last_modified": "9", "cover": "http://c" }]).to_string()).unwrap();
        let lists = |stamp: &str, words: bool| [(false, &vod), (true, &ser)].map(|(shows, f)| List { src: "a".into(), source: "pl".into(), shows, stamp: stamp.into(), file: Some(f.clone()), words });
        let mut k = Keeper::open(&dir, Some(&dir.join("core.db"))).unwrap();
        let mut go = |k: &mut Keeper, l: &[List]| {
            assert!(k.stale(l));
            let (changed, noted) = k.update(l).unwrap();
            m.execute("DELETE FROM touched WHERE n <= ?", [noted]).unwrap();
            assert!(!k.stale(l), "nothing is left to do");
            let kept = names(&k.db);
            k.db.execute_batch("BEGIN; DELETE FROM names;").unwrap();
            write_names(&k.db, true).unwrap();
            assert_eq!(kept, names(&k.db), "what a search reads is what there is");
            k.db.execute_batch("ROLLBACK").unwrap();
            changed
        };
        assert!(go(&mut k, &lists("one", false)));
        let ix = Index::open(&dir, vec![login("a")]).unwrap();
        assert_eq!((ix.count(false), ix.count(true)), (1, 0), "Beta isn't described yet, nor the show");
        assert_eq!(ix.film_of(0, "10"), Some(1));
        assert_eq!(ix.film_of(0, "11"), None);
        assert_eq!(ix.show_of(0, "7"), Some((None, "A Show".into(), Some("http://c".into()))));
        assert_eq!(ix.info(false, 1).unwrap().genres, ["Drama", "Sci-Fi"]);

        // Described, and matched, by whoever: only noted by the database.
        film(&m, 2, "Beta");
        m.execute("INSERT INTO canonical_shows VALUES (70, 1, 'A Show', '', 2010, 'en', NULL, NULL, NULL, NULL, 8.0, 1, 1, 'Net', 'Canceled', NULL)", []).unwrap();
        assert!(go(&mut k, &lists("one", false)));
        let ix = Index::open(&dir, vec![login("a")]).unwrap();
        assert_eq!((ix.count(false), ix.count(true)), (2, 1));
        assert_eq!(ix.info(true, 70).unwrap().status.as_deref(), Some("Cancelled"));
        // Matched to something else: the film it was is no longer to be had.
        is(&m, "10", Some(2));
        assert!(go(&mut k, &lists("one", false)));
        let ix = Index::open(&dir, vec![login("a")]).unwrap();
        assert_eq!((ix.count(false), ix.films(2).len(), ix.films(1).len()), (1, 2, 0));
        assert_eq!(ix.info(false, 1).unwrap().title, "Alpha", "still known: it may have been watched");
        // Something nobody has: nothing to show anyone.
        film(&m, 99, "Elsewhere");
        assert!(!go(&mut k, &lists("one", false)));

        // Another list: one gone, one new.
        std::fs::write(&vod, json!([row(11, "Beta"), row(13, "Beta 4K")]).to_string()).unwrap();
        is(&m, "13", Some(2));
        assert!(go(&mut k, &lists("two", false)));
        let ix = Index::open(&dir, vec![login("a")]).unwrap();
        assert_eq!(ix.films(2).iter().map(|c| c.stream.as_str()).collect::<Vec<_>>(), ["11", "13"]);
        assert_eq!(ix.best(false, 2), super::super::quality("Beta 4K"));
        // Cut short: what was there stays, and those bytes aren't tried again.
        std::fs::write(&vod, "[{\"stream_id\": 11, \"name\": \"Beta\"}, {\"str").unwrap();
        assert!(!go(&mut k, &lists("three", false)));
        // Nor does anything go because its file did.
        let mut gone = lists("", false);
        gone.iter_mut().for_each(|l| l.file = None);
        assert!(!k.stale(&gone));
        // Unless it's another playlist's by now.
        gone.iter_mut().for_each(|l| l.source = "other".into());
        assert!(k.stale(&gone));
        assert_eq!(Index::open(&dir, vec![login("a")]).unwrap().films(2).len(), 2);

        // With nobody to identify them they're what the playlist says, until somebody does.
        std::fs::write(&vod, json!([row(11, "Beta"), row(50, "EN - Own Words (1999)")]).to_string()).unwrap();
        assert!(go(&mut k, &lists("four", true)));
        let ix = Index::open(&dir, vec![login("a")]).unwrap();
        let own = ix.film_of(0, "50").unwrap();
        assert_eq!((ix.count(false), ix.info(false, own).unwrap().title.as_str()), (2, "Own Words"));
        assert!(go(&mut k, &lists("four", false)));
        let ix = Index::open(&dir, vec![login("a")]).unwrap();
        assert_eq!((ix.count(false), ix.info(false, own).is_none()), (1, true));
        // The playlist is taken off.
        assert!(go(&mut k, &[]));
        assert_eq!(Index::open(&dir, vec![]).unwrap().count(false), 0);
        drop(k);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
