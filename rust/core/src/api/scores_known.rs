//! The IMDb score of every title one was read for, by "movie:<tmdb>" and "show:<tmdb>", empty for one without: a card shows its
//! own as it is first drawn, where asking for each as it came on screen had them all arrive late.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

const FILE: &str = "scores-known.json";
/// About 20 bytes each. Past this it starts again: what is on screen is soon read once more.
const MOST: usize = 20_000;

#[derive(Default)]
struct Held { from: PathBuf, scores: HashMap<String, String>, writing: bool }
static HELD: Mutex<Option<Held>> = Mutex::new(None);

fn held(dir: &Path) -> MutexGuard<'static, Option<Held>> {
    let mut held = HELD.lock().unwrap();
    let from = dir.join(FILE);
    if held.as_ref().is_none_or(|h| h.from != from) {
        let scores = std::fs::read(&from).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        *held = Some(Held { from, scores, writing: false });
    }
    held
}

pub(super) fn all(dir: &Path) -> Box<HashMap<String, String>> {
    Box::new(held(dir).as_ref().map(|h| h.scores.clone()).unwrap_or_default())
}

pub(super) fn keep(dir: &Path, show: bool, tmdb: i64, score: &str) {
    let mut lock = held(dir);
    let Some(h) = lock.as_mut() else { return };
    let title = format!("{}:{tmdb}", if show { "show" } else { "movie" });
    if h.scores.get(&title).is_some_and(|s| s == score) { return; }
    if h.scores.len() >= MOST { h.scores.clear(); }
    h.scores.insert(title, score.to_string());
    // A page of them comes at once: written once for all.
    if std::mem::replace(&mut h.writing, true) { return; }
    let from = h.from.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(2));
        let text = match HELD.lock().unwrap().as_mut() {
            Some(h) if h.from == from => { h.writing = false; serde_json::to_vec(&h.scores).unwrap_or_default() }
            _ => return,
        };
        let new = from.with_extension("new");
        if std::fs::write(&new, text).and_then(|_| std::fs::rename(&new, &from)).is_err() { eprintln!("scores: they can't be kept in {}", from.display()); }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_score_read_once_is_there_the_next_time() {
        let dir = std::env::temp_dir().join(format!("scores-known-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        keep(&dir, false, 7, "8.1");
        keep(&dir, true, 7, "");
        assert_eq!((all(&dir).get("movie:7").cloned(), all(&dir).get("show:7").cloned()), (Some("8.1".into()), Some(String::new())));
        for _ in 0..60 { if dir.join(FILE).is_file() { break; } std::thread::sleep(std::time::Duration::from_millis(100)); }
        *HELD.lock().unwrap() = None;
        assert_eq!(all(&dir).len(), 2, "read from the file again");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
