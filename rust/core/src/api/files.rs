//! What a playlist's files turned out to be (picture, codecs, sound, length), kept on disk: learning it takes the
//! provider's one connection for a second or so per file. Only what is asked for is brought into memory.

use rusqlite::{params, Connection};
use serde_json::Value;
use std::{
    path::Path,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

/// How long it is believed (days): a provider can put another file at the same address.
const BELIEVED: i64 = 120;

pub(super) struct Files(Option<Mutex<Connection>>);

/// A file of a playlist: ones of this device are read again in no time, and an add-on's address doesn't last.
fn kept(key: &str) -> bool {
    key.starts_with("movie|") || key.starts_with("ep|")
}

fn today() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64 / 86_400)
}

impl Files {
    pub fn open(dir: &Path) -> Self {
        let open = || -> rusqlite::Result<Connection> {
            let db = Connection::open(dir.join("files.db"))?;
            db.execute_batch(
                "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA cache_size = -64;
                 CREATE TABLE IF NOT EXISTS files (key TEXT PRIMARY KEY, day INTEGER NOT NULL, said TEXT NOT NULL) WITHOUT ROWID;",
            )?;
            db.execute("DELETE FROM files WHERE day < ?", params![today() - BELIEVED])?;
            Ok(db)
        };
        Files(open().map_err(|e| eprintln!("api: what files are can't be kept: {e}")).ok().map(Mutex::new))
    }

    pub fn keep(&self, key: &str, said: &Value) {
        let Some(db) = self.0.as_ref().filter(|_| kept(key)) else { return };
        let done = db.lock().unwrap().execute("INSERT OR REPLACE INTO files VALUES (?, ?, ?)", params![key, today(), said.to_string()]);
        if let Err(e) = done {
            eprintln!("api: what a file is wasn't kept: {e}");
        }
    }

    pub fn of(&self, key: &str) -> Option<Value> {
        let db = self.0.as_ref().filter(|_| kept(key))?.lock().unwrap();
        let said: String = db.prepare_cached("SELECT said FROM files WHERE key = ?").ok()?.query_row(params![key], |r| r.get(0)).ok()?;
        serde_json::from_str(&said).ok()
    }

    /// Every file whose key begins with `start`: a show's episodes.
    pub fn below(&self, start: &str) -> Vec<(String, Value)> {
        let Some(db) = self.0.as_ref().filter(|_| kept(start)) else { return vec![] };
        let db = db.lock().unwrap();
        let read = || {
            let mut st = db.prepare_cached("SELECT key, said FROM files WHERE key >= ?1 AND key < ?1 || char(1114111)")?;
            let rows = st.query_map(params![start], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        };
        read().unwrap_or_default().into_iter().filter_map(|(k, v)| Some((k, serde_json::from_str(&v).ok()?))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_a_file_is_outlives_a_restart() {
        let dir = std::env::temp_dir().join(format!("jasktv-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let hd = json!({ "width": 1920, "height": 1040 });
        {
            let f = Files::open(&dir);
            for key in ["movie|a|1", "ep|a|7/1", "ep|a|7/2", "ep|a|70/1", "own:x", "add|y"] {
                f.keep(key, &hd);
            }
            f.0.as_ref().unwrap().lock().unwrap().execute("INSERT INTO files VALUES ('movie|a|old', ?, '{}')", params![today() - BELIEVED - 1]).unwrap();
        }
        let f = Files::open(&dir);
        assert_eq!(f.of("movie|a|1"), Some(hd));
        assert_eq!((f.of("movie|a|2"), f.of("movie|a|old"), f.of("own:x"), f.of("add|y")), (None, None, None, None));
        let keys: Vec<String> = f.below("ep|a|7/").into_iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["ep|a|7/1", "ep|a|7/2"], "another show's stay out");
        drop(f);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
