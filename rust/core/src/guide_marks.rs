//! The marks the guide's trimming would throw away: which programmes are new episodes, new, or repeats.
//!
//! Beside each trimmed guide (`{source}.xml.gz`) is a small line-per-marked-programme file (`{source}.marks`):
//! `{"c":"channel","s":start ms,"e":"S2 E5","n":true,"r":true}` with absent fields left out. Only programmes with
//! an episode number, a new/premiere mark or a previously-shown mark are listed, so a line is roughly 50–90
//! bytes and the file is only opened when recording asks for it. The trimmed guide itself is untouched.

use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// What a guide says of one programme, beyond its title and times.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mark {
    pub episode: Option<String>,
    pub new: Option<bool>,
    pub repeat: Option<bool>,
}

impl Mark {
    fn any(&self) -> bool {
        self.episode.is_some() || self.new.is_some() || self.repeat.is_some()
    }
}

/// The marks of one source's guide, by channel and start, read from its side file on request.
#[derive(Clone, Debug, Default)]
pub struct Marks {
    by: HashMap<String, HashMap<i64, Mark>>,
}

/// The side file for a source, beside its trimmed guide.
fn path(dir: &Path, source: &str) -> PathBuf {
    dir.join(format!("{source}.marks"))
}

/// Reads a source's marks, or nothing when the side file is missing or broken.
pub fn read(dir: &Path, source: &str) -> Marks {
    let Ok(file) = File::open(path(dir, source)) else {
        return Marks::default();
    };
    let mut out = Marks::default();
    let mut line = String::new();
    let mut reader = BufReader::new(file);
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return out,
            Ok(_) => {}
            Err(_) => return Marks::default(),
        }
        let Ok(row) = serde_json::from_str::<In>(&line) else {
            return Marks::default();
        };
        let mark = Mark { episode: row.e, new: row.n, repeat: row.r };
        if mark.any() {
            out.by.entry(row.c).or_default().insert(row.s, mark);
        }
    }
}

impl Marks {
    /// The mark of the programme on `channel` starting at `start_ms` (epoch milliseconds).
    pub fn of(&self, channel: &str, start_ms: i64) -> Option<Mark> {
        self.by.get(channel)?.get(&start_ms).cloned()
    }
}

/// Writes a source's marks while its trimmed guide is being built, streaming one line per marked programme.
pub(crate) struct Writer {
    path: PathBuf,
    part: PathBuf,
    out: Option<BufWriter<File>>,
    committed: bool,
}

impl Writer {
    pub(crate) fn new(dir: &Path, source: &str) -> Writer {
        let path = path(dir, source);
        let part = dir.join(format!("{source}.marks.part"));
        Writer { path, part, out: None, committed: false }
    }

    /// Adds one programme if it has any mark; nothing is created for programmes with none.
    pub(crate) fn add(&mut self, channel: &str, start_ms: i64, mark: &Mark) -> Result<(), String> {
        if !mark.any() {
            return Ok(());
        }
        if self.out.is_none() {
            let file = File::create(&self.part).map_err(|e| e.to_string())?;
            self.out = Some(BufWriter::new(file));
        }
        let row = Out {
            c: channel,
            s: start_ms,
            e: mark.episode.as_deref(),
            n: mark.new,
            r: mark.repeat,
        };
        let out = self.out.as_mut().expect("opened above");
        serde_json::to_writer(&mut *out, &row).map_err(|e| e.to_string())?;
        out.write_all(b"\n").map_err(|e| e.to_string())
    }

    /// Puts the side file beside the finished guide, replacing any old one; with no marks, removes the old one.
    pub(crate) fn commit(mut self) -> Result<(), String> {
        if let Some(mut out) = self.out.take() {
            out.flush().map_err(|e| e.to_string())?;
            drop(out);
            std::fs::rename(&self.part, &self.path).map_err(|e| e.to_string())?;
        } else {
            remove_path(&self.part)?;
            remove_path(&self.path)?;
        }
        self.committed = true;
        Ok(())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_file(&self.part);
        }
    }
}

/// Drops a source's marks, as when its guide is replaced by one copied from the account.
pub(crate) fn remove(dir: &Path, source: &str) -> Result<(), String> {
    remove_path(&path(dir, source))
}

fn remove_path(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

#[derive(Serialize)]
struct Out<'a> {
    c: &'a str,
    s: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    e: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    n: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    r: Option<bool>,
}

#[derive(Deserialize)]
struct In {
    c: String,
    s: i64,
    #[serde(default)]
    e: Option<String>,
    #[serde(default)]
    n: Option<bool>,
    #[serde(default)]
    r: Option<bool>,
}

/// An `<episode-num>` as "S2 E5": `onscreen` in its usual spellings, or `xmltv_ns`'s zero-based season.episode.part.
pub(crate) fn episode_num(system: &str, text: &str) -> Option<String> {
    let system = system.trim();
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if system.eq_ignore_ascii_case("xmltv_ns") {
        let mut parts = text.split('.');
        let one = |s: &str| -> Option<u32> {
            let n = s.split('/').next()?.trim().parse::<u32>().ok()?;
            n.checked_add(1)
        };
        let season = one(parts.next()?)?;
        let episode = one(parts.next()?)?;
        return Some(format!("S{season} E{episode}"));
    }
    if system.is_empty() || system.eq_ignore_ascii_case("onscreen") {
        return onscreen(text);
    }
    None
}

fn onscreen(text: &str) -> Option<String> {
    static SE: OnceLock<Regex> = OnceLock::new();
    static CROSS: OnceLock<Regex> = OnceLock::new();
    static DOTTED: OnceLock<Regex> = OnceLock::new();
    let se = SE.get_or_init(|| {
        Regex::new(r"(?i)\bS(?:eason|eries)?\s*(\d{1,3})\s*[ .,_:-]*\s*E(?:pisode|p)?\s*(\d{1,4})\b")
            .expect("pattern")
    });
    let cross = CROSS.get_or_init(|| Regex::new(r"(?i)\b(\d{1,2})\s*x\s*(\d{1,3})\b").expect("pattern"));
    let dotted = DOTTED.get_or_init(|| Regex::new(r"^\s*(\d{1,2})\s*\.\s*(\d{1,3})\s*$").expect("pattern"));
    for re in [se, cross, dotted] {
        if let Some(c) = re.captures(text) {
            let (s, e) = (c.get(1)?.as_str().parse::<u32>().ok()?, c.get(2)?.as_str().parse::<u32>().ok()?);
            return Some(format!("S{s} E{e}"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn folder(tag: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "jasktv-guide-marks-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn each_episode_number_form_becomes_season_and_episode() {
        for (system, text) in [
            ("xmltv_ns", "1.4."),
            ("xmltv_ns", "1.4.0/1"),
            ("onscreen", "S2 E5"),
            ("onscreen", "s02e05"),
            ("onscreen", "Season 2, Episode 5"),
            ("onscreen", "2x05"),
            ("onscreen", "2.05"),
            ("", "S2 E5"),
        ] {
            assert_eq!(episode_num(system, text).as_deref(), Some("S2 E5"), "{system}: {text}");
        }
        assert_eq!(episode_num("xmltv_ns", "0.0.").as_deref(), Some("S1 E1"));
        assert_eq!(episode_num("onscreen", ""), None);
        assert_eq!(episode_num("xmltv_ns", ".4."), None);
        assert_eq!(episode_num("imdb", "tt123"), None);
    }

    #[test]
    fn writing_marks_again_replaces_the_old_file_and_no_marks_writes_none() {
        let dir = folder("replace");
        let empty = Writer::new(&dir, "s");
        empty.commit().unwrap();
        assert!(!dir.join("s.marks").exists(), "nothing marked: no file at all");

        let mut first = Writer::new(&dir, "s");
        first.add("a", 1, &Mark { episode: Some("S1 E1".into()), new: Some(true), repeat: None }).unwrap();
        first.add("a", 2, &Mark::default()).unwrap();
        first.commit().unwrap();
        let marks = read(&dir, "s");
        assert_eq!(marks.of("a", 1), Some(Mark { episode: Some("S1 E1".into()), new: Some(true), repeat: None }));
        assert_eq!(marks.of("a", 2), None);

        let mut second = Writer::new(&dir, "s");
        second.add("b", 3, &Mark { episode: None, new: None, repeat: Some(true) }).unwrap();
        second.commit().unwrap();
        let marks = read(&dir, "s");
        assert_eq!(marks.of("a", 1), None, "the old guide's mark is gone");
        assert_eq!(marks.of("b", 3), Some(Mark { episode: None, new: None, repeat: Some(true) }));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_broken_side_file_reads_as_empty() {
        let dir = folder("broken");
        std::fs::write(dir.join("s.marks"), b"{\"c\":\"a\",\"s\":1,\"e\":\"S1 E1\"}\nnot json\n").unwrap();
        assert_eq!(read(&dir, "s").of("a", 1), None);
        std::fs::write(dir.join("s.marks"), b"{\"c\":\"a\",\"s\":1,\"n\":true}\n").unwrap();
        assert_eq!(read(&dir, "s").of("a", 1).and_then(|m| m.new), Some(true));
        let _ = std::fs::remove_dir_all(dir);
    }
}
