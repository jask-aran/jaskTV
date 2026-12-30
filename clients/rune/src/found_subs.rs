//! Subtitles from OpenSubtitles.com, which core finds, fetches and keeps (rust/core/src/api/subtitles.rs): what a player has
//! of them, and what there is up at a moment. No engine knows of them: they're lines of text like those it reads from a film,
//! and go the same way from there (`subs::lines`, `ui/subs.rs`). While they're on, the engine's own are off.
#![cfg_attr(not(engine), allow(dead_code))]

use crate::subs::{Cue, Subtitles};
use rune::TextEdit;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// One there is, or one that's here.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Meta {
    pub file: i64,
    pub language: String,
    /// The release it was made for, as its maker wrote it.
    pub name: String,
    /// Made for this very file.
    pub exact: bool,
    pub hearing: bool,
    pub forced: bool,
    /// "ai" or "machine" when no person translated it.
    pub made: String,
    /// On this device already, so it costs none of the day's downloads.
    pub here: bool,
}

impl Meta {
    /// What there is to know before choosing it, the most telling first.
    pub fn marks(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.exact { out.push(crate::t!("Made for this file")); }
        match self.made.as_str() { "ai" => out.push(crate::t!("Translated by AI")), "machine" => out.push(crate::t!("Machine translated")), _ => {} }
        if self.hearing { out.push(crate::t!("For the hard of hearing")); }
        if self.forced { out.push(crate::t!("Foreign speech only")); }
        if self.here { out.push(crate::t!("On this device")); }
        out
    }
}

/// How core stands with OpenSubtitles.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Status {
    /// This build has the app's key.
    pub available: bool,
    pub on: bool,
    pub username: String,
    /// The login was refused since.
    pub refused: bool,
    pub languages: Vec<String>,
    /// The person's own language code, looked for before `languages`; absent from older cores.
    pub prefer: String,
    /// Downloads left today, once known.
    pub left: Option<i64>,
}

/// Settings' part of it.
#[derive(Default)]
pub struct Service {
    pub status: Option<Status>,
    pub user: TextEdit,
    pub password: TextEdit,
    pub note: Option<String>,
    pub busy: bool,
}

impl Service {
    pub fn new() -> Service { Service { password: TextEdit::new("").secure(), ..Default::default() } }
}

/// One that's on: its lines, by when they begin.
#[derive(Debug, PartialEq)]
pub struct Track {
    pub meta: Meta,
    cues: Vec<Cue>,
    /// The longest any of them is up.
    longest: f64,
}

impl Track {
    pub fn of(v: &serde_json::Value) -> Option<Track> {
        let meta = Meta::deserialize(&v["meta"]).ok()?;
        let cues: Vec<Cue> = Vec::<(f64, f64, String)>::deserialize(&v["cues"]).ok()?.into_iter().map(|(from, to, event)| Cue { from, to, event }).collect();
        let longest = cues.iter().map(|c| c.to - c.from).fold(0.0, f64::max);
        (!cues.is_empty()).then_some(Track { meta, cues, longest })
    }

    /// Those up at `at`, and where in the list what comes next begins.
    fn near(&self, at: f64) -> (impl Iterator<Item = &Cue> + '_, usize) {
        let next = self.cues.partition_point(|c| c.from <= at);
        let first = self.cues.partition_point(|c| c.from < at - self.longest);
        (self.cues[first.min(next)..next].iter().filter(move |c| c.to > at), next)
    }

    /// What is up at `at`, in the subtitles' own time.
    pub fn at(&self, at: f64) -> Subtitles {
        Subtitles { language: self.meta.language.clone(), cues: self.near(at).0.cloned().collect(), ..Default::default() }
    }

    /// In how many seconds that changes.
    pub fn change(&self, at: f64) -> Option<f64> {
        let (up, next) = self.near(at);
        up.map(|c| c.to).chain(self.cues.get(next).map(|c| c.from)).reduce(f64::min).map(|t| t - at)
    }

    pub fn label(&self) -> String { language(&self.meta.language) }
}

/// Of one player: what is on, what is here for the copy it plays, and the list that's open.
#[derive(Default)]
pub struct Found {
    /// The copy this is about.
    pub of: String,
    pub on: Option<Arc<Track>>,
    /// The one that was on last, to turn on again.
    pub last: Option<Arc<Track>>,
    pub have: Vec<Meta>,
    /// What was found. None until it was looked for.
    pub rows: Option<Vec<Meta>>,
    /// Found by its name alone, so it may be another film's.
    pub by_name: bool,
    pub looking: bool,
    /// Which asking it is: with other languages chosen meanwhile, an earlier answer is for the wrong ones.
    pub asked: u32,
    /// Which one is on its way.
    pub getting: Option<i64>,
    /// What went wrong: core's short word for it, and what to say.
    pub trouble: Option<(String, String)>,
    /// The languages being chosen, while they are.
    pub choosing: Option<Vec<String>>,
}

impl Found {
    /// What is up at `at` seconds of the film, with them `later_ms` later. None: none of these are on.
    pub fn up(&self, at: f64, later_ms: i32) -> Option<Subtitles> { self.on.as_ref().map(|t| t.at(crate::subs::asked(at, later_ms))) }
    pub fn change(&self, at: f64, later_ms: i32) -> Option<f64> { self.on.as_ref()?.change(crate::subs::asked(at, later_ms)) }
}

/// How many languages are looked for at most, as core has it.
pub const MOST: usize = 5;

/// The languages to choose from: OpenSubtitles' codes, by their names.
pub const LANGUAGES: &[&str] = &[
    "af", "sq", "ar", "eu", "bn", "bs", "bg", "ca", "zh-cn", "zh-tw", "hr", "cs", "da", "nl", "en", "et", "fi", "fr", "gl", "de", "el", "he", "hi", "hu", "is", "id", "it", "ja", "ko", "lv", "lt",
    "mk", "ms", "ml", "no", "fa", "pl", "pt-br", "pt-pt", "ro", "ru", "sr", "sk", "sl", "es", "sv", "tl", "ta", "te", "th", "tr", "uk", "ur", "vi",
];

/// The OpenSubtitles code for an app tag (`pt-BR` -> `pt-br`), as `/api/subtitles/set` takes its `prefer`.
#[allow(dead_code)]
pub fn prefer_code(tag: &str) -> String { tag.trim().to_ascii_lowercase() }

pub fn language(code: &str) -> String {
    let code = code.to_ascii_lowercase();
    let name = match code.as_str() {
        "pt-br" => "Portuguese (Brazil)",
        "pt-pt" => "Portuguese (Portugal)",
        "zh-cn" => "Chinese (simplified)",
        "zh-tw" => "Chinese (traditional)",
        other => crate::subs::language_name(other).unwrap_or(""),
    };
    if name.is_empty() { code } else { name.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(cues: &[(f64, f64, &str)]) -> Track {
        Track::of(&serde_json::json!({ "meta": { "file": 4, "language": "pt-br" }, "cues": cues.iter().enumerate().map(|(n, (a, b, w))| (a, b, format!("{n},0,Default,,0,0,0,,{w}"))).collect::<Vec<_>>() })).unwrap()
    }
    fn words(s: Subtitles) -> Vec<String> { crate::subs::lines(&s, true).into_iter().map(|l| l.words).collect() }

    #[test]
    fn what_is_up_goes_by_the_time() {
        // One stays up over several others.
        let t = track(&[(1.0, 60.0, "{\\an8}A sign"), (2.0, 3.0, "One"), (3.0, 4.0, "{\\i1}Two{\\i0}"), (70.0, 71.0, "Last")]);
        let at = |x: f64| words(t.at(x));
        assert_eq!((at(0.5).len(), at(2.0), at(3.0), at(50.0), at(65.0).len()), (0, vec!["A sign".to_string(), "One".into()], vec!["A sign".to_string(), "Two".into()], vec!["A sign".to_string()], 0));
        let next = |x: f64| t.change(x).map(|d| (d * 10.0).round() / 10.0);
        assert_eq!((next(0.5), next(2.5), next(50.0), next(65.0), next(70.5), next(80.0)), (Some(0.5), Some(0.5), Some(10.0), Some(5.0), Some(0.5), None));
        // Two seconds later, it says what the file has two seconds before.
        let found = Found { on: Some(Arc::new(t)), ..Default::default() };
        assert_eq!(words(found.up(5.0, 2000).unwrap()), ["A sign", "Two"]);
        assert_eq!(found.change(4.5, 2000), Some(0.5));
        assert!(Found::default().up(5.0, 0).is_none());
        assert!(Track::of(&serde_json::json!({ "meta": {}, "cues": [] })).is_none());
    }

    #[test]
    fn every_language_has_a_name() {
        for code in LANGUAGES { assert_ne!(language(code), *code, "no name for {code}"); }
        let names: std::collections::HashSet<_> = LANGUAGES.iter().map(|c| language(c)).collect();
        assert_eq!(names.len(), LANGUAGES.len());
        assert_eq!(language("xx"), "xx");
    }

    #[test]
    fn a_row_says_what_it_is() {
        let _lock = crate::i18n::lock_locale();
        assert_eq!(Meta { exact: true, hearing: true, made: "machine".into(), ..Default::default() }.marks(), ["Made for this file", "Machine translated", "For the hard of hearing"]);
        assert!(Meta::default().marks().is_empty());
    }

    #[test]
    fn a_preferred_language_is_carried_the_way_opensubtitles_names_it() {
        assert_eq!((prefer_code("en"), prefer_code("pt-BR"), prefer_code("es")), ("en".to_string(), "pt-br".to_string(), "es".to_string()));
        let newer: Status = serde_json::from_value(serde_json::json!({ "on": true, "languages": ["en"], "prefer": "de" })).unwrap();
        assert_eq!((newer.on, newer.languages, newer.prefer.as_str()), (true, vec!["en".to_string()], "de"));
        let older: Status = serde_json::from_value(serde_json::json!({ "on": true, "languages": ["en"] })).unwrap();
        assert!(older.prefer.is_empty(), "an older core sends no preferred language");
    }
}
