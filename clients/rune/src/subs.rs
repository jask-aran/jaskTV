//! Subtitles: what the engine read, made into lines ([`lines`]) that `ui/subs.rs` draws the same on every device.
//!
//! Every engine hands its text over as ASS events, FFmpeg's own form for all of them (`jp.c`, `Subtitles.kt`). [`lines`] is the
//! one place all of it passes, with its times and its language; a translation goes into [`Line::second`] there. Pictures
//! (PGS, DVB, VobSub) have no text: they're only moved and scaled ([`fitted`]).
#![cfg_attr(not(engine), allow(dead_code))]

use crate::i18n::{self, Key};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, OnceLock};

/// One subtitle as the engine read it: "ReadOrder,Layer,Style,Name,MarginL,MarginR,MarginV,Effect,Text".
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub from: f64,
    /// Infinity while the engine doesn't know.
    pub to: f64,
    pub event: String,
}

/// A picture subtitle, placed on the picture it was made for (fractions of its width and height).
#[derive(Clone, Debug)]
pub struct Picture {
    pub id: i32,
    pub parts: Vec<([f32; 4], rune::Pixels)>,
}
impl PartialEq for Picture { fn eq(&self, other: &Picture) -> bool { self.id == other.id } }

/// What is up at one moment.
#[derive(Clone, Debug, Default)]
pub struct Subtitles {
    /// As the file has it ("eng"), or nothing.
    pub language: String,
    /// The styles and the size of an ASS file, which has a look of its own.
    pub script: Option<Arc<Script>>,
    pub cues: Vec<Cue>,
    pub picture: Option<Picture>,
}
impl PartialEq for Subtitles {
    fn eq(&self, other: &Subtitles) -> bool {
        self.language == other.language
            && match (&self.script, &other.script) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
                _ => false,
            }
            && self.cues == other.cues
            && self.picture == other.picture
    }
}
impl Subtitles {
    pub fn is_empty(&self) -> bool { self.cues.is_empty() && self.picture.is_none() }
}

// ---- the look, and what is kept where -----------------------------------------------------------------------------

/// How someone wants subtitles to look: their profile's, on every device. Each number is a place in the list of its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Style {
    pub ink: u8,
    pub back: u8,
    pub strength: u8,
    pub weight: u8,
    /// Colours, letters and places the subtitles bring themselves are kept.
    pub own: bool,
}

pub const INKS: [(&str, u32); 4] = [("White", 0xFFFFFF), ("Yellow", 0xFFE45C), ("Grey", 0xC8C8C8), ("Blue", 0x9ED8FF)];
pub const INK_NAMES: [&str; 4] = ["White", "Yellow", "Grey", "Blue"];
pub const BACKS: [&str; 4] = ["None", "Shadow", "Outline", "Box"];
pub const STRENGTHS: [&str; 3] = ["Light", "Medium", "Strong"];
pub const WEIGHTS: [&str; 3] = ["Regular", "Medium", "Semibold"];
pub const SIZES: [&str; 5] = ["Small", "Medium", "Large", "Larger", "Largest"];
pub const HEIGHTS: [&str; 3] = ["Lowest", "On the picture", "Higher"];
/// Pictures stay where they were made to be, or go up.
pub const PICTURE_HEIGHTS: [&str; 2] = ["As made", "Higher"];
/// Symbolic keys for the subtitle choices: the same English word ("Medium", "Box") means different things in the
/// different lists, and translators may need different words for each.
const INK_KEYS: [&str; 4] = ["sub.ink.white", "sub.ink.yellow", "sub.ink.grey", "sub.ink.blue"];
const BACK_KEYS: [&str; 4] = ["sub.back.none", "sub.back.shadow", "sub.back.outline", "sub.back.box"];
const STRENGTH_KEYS: [&str; 3] = ["sub.strength.light", "sub.strength.medium", "sub.strength.strong"];
const WEIGHT_KEYS: [&str; 3] = ["sub.weight.regular", "sub.weight.medium", "sub.weight.semibold"];
const SIZE_KEYS: [&str; 5] = ["sub.size.small", "sub.size.medium", "sub.size.large", "sub.size.larger", "sub.size.largest"];
const HEIGHT_KEYS: [&str; 3] = ["sub.height.lowest", "sub.height.on_picture", "sub.height.higher"];
const PICTURE_HEIGHT_KEYS: [&str; 2] = ["sub.picture_height.as_made", "sub.picture_height.higher"];
const PRESET_KEYS: [&str; 3] = ["sub.preset.outline", "sub.preset.cinema", "sub.preset.box"];

/// The words of a list of choices in the active language. `segmented` wants a slice that outlives the view; there
/// are only five languages and eight lists, so each translated list is kept and handed out again.
fn choice_words(name: &'static str, keys: &'static [&'static str], english: &'static [&'static str]) -> &'static [&'static str] {
    static KEPT: OnceLock<Mutex<Vec<(&'static str, &'static str, &'static [&'static str])>>> = OnceLock::new();
    let tag = i18n::tag();
    let kept = KEPT.get_or_init(|| Mutex::new(Vec::new()));
    let mut all = kept.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, _, words)) = all.iter().find(|(n, t, _)| *n == name && *t == tag) { return words; }
    let words: &'static [&'static str] = Box::leak(keys.iter().copied().map(|k| i18n::text(Key::named(i18n::KEYS, k))).collect::<Vec<_>>().into_boxed_slice());
    debug_assert_eq!(words.len(), english.len(), "a translated choice list keeps the length of its English one");
    all.push((name, tag, words));
    words
}

pub fn ink_names() -> &'static [&'static str] { choice_words("ink", &INK_KEYS, &INK_NAMES) }
pub fn back_names() -> &'static [&'static str] { choice_words("back", &BACK_KEYS, &BACKS) }
pub fn strength_names() -> &'static [&'static str] { choice_words("strength", &STRENGTH_KEYS, &STRENGTHS) }
pub fn weight_names() -> &'static [&'static str] { choice_words("weight", &WEIGHT_KEYS, &WEIGHTS) }
pub fn size_names() -> &'static [&'static str] { choice_words("size", &SIZE_KEYS, &SIZES) }
pub fn height_names() -> &'static [&'static str] { choice_words("height", &HEIGHT_KEYS, &HEIGHTS) }
pub fn picture_height_names() -> &'static [&'static str] { choice_words("picture_height", &PICTURE_HEIGHT_KEYS, &PICTURE_HEIGHTS) }
pub fn preset_names() -> &'static [&'static str] { choice_words("preset", &PRESET_KEYS, &PRESET_NAMES) }

pub const NO_BACK: u8 = 0;
pub const SHADOW: u8 = 1;
pub const OUTLINE: u8 = 2;
pub const BOX: u8 = 3;

const OUTLINED: Style = Style { ink: 0, back: OUTLINE, strength: 1, weight: 2, own: true };
/// The looks to begin from.
pub const PRESETS: [Style; 3] = [OUTLINED, Style { ink: 1, back: SHADOW, strength: 2, weight: 1, own: true }, Style { ink: 0, back: BOX, strength: 1, weight: 1, own: true }];
pub const PRESET_NAMES: [&str; 3] = ["Outline", "Cinema", "Box"];

impl Default for Style { fn default() -> Self { OUTLINED } }

impl Style {
    /// What another version of the app may have written, kept to what there is here.
    pub fn sane(mut self) -> Style {
        self.ink = self.ink.min(INKS.len() as u8 - 1);
        self.back = self.back.min(BACKS.len() as u8 - 1);
        self.strength = self.strength.min(2);
        self.weight = self.weight.min(2);
        self
    }

    /// Which preset it is, or none when something of it was changed. Keeping the subtitles' own look is no part of one.
    pub fn preset(&self) -> Option<usize> { PRESETS.iter().position(|p| Style { own: self.own, ..*p } == *self) }

    pub fn font_weight(&self) -> f32 { [400.0, 500.0, 600.0][self.weight.min(2) as usize] }
}

/// The screen subtitles are read from: across a room, at a desk, in the hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen { Couch, Desk, Hand }

const STEPS: [f32; 5] = [0.78, 1.0, 1.25, 1.55, 1.9];

/// How large the letters are on a window of `w` by `h`. It goes by the height a 16:9 picture has there, so a phone held
/// upright doesn't get letters for a picture it hasn't room for.
pub fn text_size(screen: Screen, step: u8, w: f32, h: f32) -> f32 {
    let tall = h.min(w * 9.0 / 16.0).max(1.0);
    let part = match screen { Screen::Couch => 0.050, Screen::Desk => 0.036, Screen::Hand => 0.052 };
    let least = match screen { Screen::Couch => 20.0, _ => 15.0 };
    ((tall * part).max(least) * scale(step)).min(w * 0.12)
}

/// What a step does to a picture's size.
pub fn scale(step: u8) -> f32 { STEPS[step.min(4) as usize] }

/// How much later than the file says (below 0, earlier), of the copies it was set for. The newest is last.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Timing { pub key: String, pub ms: i32 }

const TIMINGS: usize = 200;
/// Further out than this is another film's subtitles.
pub const FURTHEST: i32 = 60_000;

pub fn timing(all: &[Timing], key: &str) -> i32 { all.iter().rev().find(|t| t.key == key).map_or(0, |t| t.ms) }

pub fn set_timing(all: &mut Vec<Timing>, key: &str, ms: i32) {
    all.retain(|t| t.key != key);
    let ms = ms.clamp(-FURTHEST, FURTHEST);
    if ms != 0 { all.push(Timing { key: key.to_string(), ms }); }
    if all.len() > TIMINGS { let over = all.len() - TIMINGS; all.drain(..over); }
}

pub fn timing_words(ms: i32) -> String {
    if ms == 0 { return crate::t!("sub.timing.file").into(); }
    let secs = format!("{:.1}", ms.abs() as f64 / 1000.0);
    if ms > 0 { crate::tf!("sub.timing.later", "secs" => secs) } else { crate::tf!("sub.timing.earlier", "secs" => secs) }
}

/// Where in the subtitles to look at `at` seconds of the film: with them 2 s later, what the file has 2 s before it.
pub fn asked(at: f64, later_ms: i32) -> f64 { at - f64::from(later_ms) / 1000.0 }

/// What an engine that draws or times subtitles itself is told of them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct How {
    pub later_ms: i32,
    /// Of a picture: how much larger.
    pub scale: f32,
    /// Of a picture: how far up, and how much of the foot of the screen the controls have, as parts of its height.
    pub lift: f32,
    pub clear: f32,
    /// The profile's text subtitle look and this screen's height choice, for an engine that draws them itself.
    pub own: bool,
    pub ink: u8,
    pub back: u8,
    pub strength: u8,
    pub weight: u8,
    pub height: u8,
}

/// A picture's place `[x, y, w, h]` when it is `how` much larger and higher. It grows about its middle, away from the edge
/// it's at, and never leaves the picture.
pub fn fitted(at: [f32; 4], how: &How) -> [f32; 4] {
    let [x, y, w, h] = at;
    let by = how.scale.max(0.1).min(1.0 / w.max(0.001)).min(1.0 / h.max(0.001));
    let (nw, nh) = (w * by, h * by);
    let low = y + h / 2.0 > 0.5;
    let foot = if low { (y + h - how.lift).min(1.0 - how.clear) } else { y + nh };
    [(x + w / 2.0 - nw / 2.0).clamp(0.0, (1.0 - nw).max(0.0)), (foot - nh).clamp(0.0, (1.0 - nh).max(0.0)), nw, nh]
}

// ---- lines ----------------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Row { Top, Middle, #[default] Bottom }
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Column { Left, #[default] Centre, Right }

/// Bytes `from..to` of a line's words that aren't like the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mark { pub from: usize, pub to: usize, pub italic: bool, pub bold: bool, pub underline: bool, pub ink: Option<u32> }

/// How an ASS file wants a line, in parts of the picture's height (`pos`: of its width and height).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub size: f32,
    pub ink: u32,
    pub edge: u32,
    pub outline: f32,
    pub shadow: f32,
    /// A box behind it, and how much it covers.
    pub ground: Option<(u32, f32)>,
    /// Left, right (parts of the width) and from the edge it's at.
    pub margins: [f32; 3],
    pub pos: Option<(f32, f32)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub from: f64,
    pub to: f64,
    pub language: String,
    pub words: String,
    pub marks: Vec<Mark>,
    pub row: Row,
    pub column: Column,
    /// None: in the person's own style.
    pub look: Option<Look>,
    /// The same in another language, drawn under it.
    pub second: Option<String>,
}

/// The lines of `now`, top to bottom as they're to stack. `own`: they keep the look they came with. Signs an ASS file
/// puts on a spot of the picture keep it either way: anywhere else they'd say nothing.
#[cfg(test)]
thread_local! { static LINES_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// How many times [`lines`] parsed a cue set since the last call.
#[cfg(test)]
pub(crate) fn take_lines_built() -> usize { LINES_BUILT.with(|c| c.replace(0)) }

pub fn lines(now: &Subtitles, own: bool) -> Vec<Line> {
    #[cfg(test)]
    LINES_BUILT.with(|c| c.set(c.get() + 1));
    let mut events: Vec<(i64, i64, &Cue, Event)> = now.cues.iter().enumerate().filter_map(|(i, c)| {
        // Read twice, as after going back a little.
        if now.cues[..i].iter().any(|x| x.event == c.event) { return None; }
        let e = Event::of(&c.event)?;
        Some((e.layer, e.order, c, e))
    }).collect();
    events.sort_by_key(|e| (e.0, e.1));
    let mut out: Vec<Line> = Vec::new();
    for (_, _, cue, event) in events {
        let script = now.script.as_deref();
        let style = script.map(|s| s.style(event.style)).unwrap_or_default();
        let read = read(event.text, script, &style);
        if read.words.trim().is_empty() { continue; }
        let look = script.filter(|_| own || read.pos.is_some()).map(|s| look(s, &event, &read));
        let (row, column) = (read.row, if look.is_none() && !own { Column::Centre } else { read.column });
        let mut marks = read.marks;
        if look.is_none() {
            // The person's weight and colour, but what is said off screen or in another voice still shows.
            if !own { for m in &mut marks { (m.ink, m.bold) = (None, false); } }
            marks.retain(|m| m.italic || m.bold || m.underline || m.ink.is_some());
            // The same words twice are one line, drawn over itself for a glow or a shadow.
            if out.iter().any(|l| l.look.is_none() && l.row == row && l.words == read.words) { continue; }
        }
        out.push(Line { from: cue.from, to: cue.to, language: now.language.clone(), words: read.words, marks, row, column, look, second: None });
    }
    out
}

fn look(s: &Script, event: &Event, read: &Read) -> Look {
    let st = &read.style;
    let or = |own: f32, usual: f32| if own > 0.0 { own } else { usual };
    Look {
        size: st.size / s.tall,
        ink: st.ink,
        edge: st.edge,
        outline: if st.boxed { 0.0 } else { st.outline / s.tall },
        shadow: st.shadow / s.tall,
        ground: st.boxed.then_some((st.edge, st.edge_cover)),
        margins: [or(event.margins[0], st.margins[0]) / s.wide, or(event.margins[1], st.margins[1]) / s.wide, or(event.margins[2], st.margins[2]) / s.tall],
        pos: read.pos.map(|(x, y)| (x / s.wide, y / s.tall)),
    }
}

struct Event<'a> { order: i64, layer: i64, style: &'a str, margins: [f32; 3], text: &'a str }
impl Event<'_> {
    fn of(line: &str) -> Option<Event<'_>> {
        let f: Vec<&str> = line.splitn(9, ',').collect();
        if f.len() < 9 { return None; }
        let n = |i: usize| f[i].trim().parse::<f32>().unwrap_or(0.0);
        Some(Event { order: n(0) as i64, layer: n(1) as i64, style: f[2].trim(), margins: [n(4), n(5), n(6)], text: f[8] })
    }
}

// ---- ASS ------------------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct AssStyle {
    name: String, size: f32, ink: u32, edge: u32, edge_cover: f32, bold: bool, italic: bool, underline: bool, boxed: bool,
    outline: f32, shadow: f32, row: Row, column: Column, margins: [f32; 3],
}
impl Default for AssStyle {
    fn default() -> Self {
        AssStyle { name: "Default".into(), size: 18.0, ink: 0xFFFFFF, edge: 0, edge_cover: 1.0, bold: false, italic: false, underline: false, boxed: false,
            outline: 1.0, shadow: 0.0, row: Row::Bottom, column: Column::Centre, margins: [10.0, 10.0, 10.0] }
    }
}

/// The head of an ASS file: the size its numbers are for, and its styles.
#[derive(Clone, Debug)]
pub struct Script { wide: f32, tall: f32, styles: Vec<AssStyle> }

#[cfg(test)]
thread_local! { static SCRIPT_COMPARES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// How many times two ASS scripts were compared by content since the last call.
#[cfg(test)]
pub(crate) fn take_script_compares() -> usize { SCRIPT_COMPARES.with(|c| c.replace(0)) }

impl PartialEq for Script {
    fn eq(&self, other: &Script) -> bool {
        #[cfg(test)]
        SCRIPT_COMPARES.with(|c| c.set(c.get() + 1));
        self.wide == other.wide && self.tall == other.tall && self.styles == other.styles
    }
}

impl Script {
    pub fn of(head: &str) -> Script {
        let (mut wide, mut tall, mut section) = (0.0f32, 0.0f32, String::new());
        let (mut fields, mut styles): (Vec<String>, Vec<AssStyle>) = (Vec::new(), Vec::new());
        for line in head.lines() {
            let line = line.trim().trim_start_matches('\u{feff}');
            if line.starts_with('[') { section = line.to_ascii_lowercase(); fields.clear(); continue; }
            let Some((name, value)) = line.split_once(':') else { continue };
            let value = value.trim();
            match name.trim().to_ascii_lowercase().as_str() {
                "playresx" => wide = value.parse().unwrap_or(0.0),
                "playresy" => tall = value.parse().unwrap_or(0.0),
                "format" if section.contains("styles") => fields = value.split(',').map(|f| f.trim().to_ascii_lowercase()).collect(),
                "style" => {
                    let old = section.contains("v4 styles");
                    let values: Vec<&str> = value.split(',').map(str::trim).collect();
                    let get = |k: &str| fields.iter().position(|f| f == k).and_then(|i| values.get(i)).copied();
                    let n = |k: &str, usual: f32| get(k).and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(usual);
                    let usual = AssStyle::default();
                    let boxed = n("borderstyle", 1.0) as i32 == 3;
                    let ink = get("primarycolour").and_then(colour);
                    // The first ASS had no colour of its own for the outline.
                    let edge = get(if old { "backcolour" } else { "outlinecolour" }).and_then(colour);
                    let (row, column) = place(n("alignment", 2.0) as i32, old);
                    styles.push(AssStyle {
                        name: get("name").unwrap_or("").trim_start_matches('*').to_string(),
                        size: n("fontsize", usual.size).max(1.0), ink: ink.map_or(usual.ink, |c| c.0), edge: edge.map_or(usual.edge, |c| c.0), edge_cover: edge.map_or(1.0, |c| c.1),
                        bold: n("bold", 0.0) != 0.0, italic: n("italic", 0.0) != 0.0, underline: n("underline", 0.0) != 0.0, boxed,
                        outline: n("outline", usual.outline).max(0.0), shadow: n("shadow", usual.shadow).max(0.0), row, column,
                        margins: [n("marginl", 10.0), n("marginr", 10.0), n("marginv", 10.0)],
                    });
                }
                _ => {}
            }
        }
        // What the format takes where a file doesn't say.
        let ok = |v: f32| v.is_finite() && v > 0.0;
        let (wide, tall) = match (ok(wide), ok(tall)) { (true, true) => (wide, tall), (true, false) => (wide, wide * 0.75), (false, true) => (tall / 0.75, tall), _ => (384.0, 288.0) };
        Script { wide, tall, styles }
    }

    fn style(&self, name: &str) -> AssStyle {
        let name = name.trim_start_matches('*');
        self.styles.iter().rev().find(|s| s.name == name).or_else(|| self.styles.iter().find(|s| s.name == "Default")).or(self.styles.first()).cloned().unwrap_or_default()
    }
}

/// "&HAABBGGRR" (or decimal) as 0xRRGGBB, and how much of it covers.
fn colour(text: &str) -> Option<(u32, f32)> {
    let t = text.trim().trim_matches('&').trim();
    let v = match t.strip_prefix(['H', 'h']) {
        Some(hex) => u32::from_str_radix(hex.trim(), 16).ok()?,
        None => t.parse::<i64>().ok()? as u32,
    };
    let rgb = (v & 0xFF) << 16 | v & 0xFF00 | v >> 16 & 0xFF;
    Some((rgb, 1.0 - (v >> 24) as f32 / 255.0))
}

/// An alignment: as on a number pad, or `old` as the first ASS counted them.
fn place(n: i32, old: bool) -> (Row, Column) {
    let column = |i: i32| match i { 0 => Column::Left, 1 => Column::Centre, _ => Column::Right };
    if old {
        let row = if n & 4 != 0 { Row::Top } else if n & 8 != 0 { Row::Middle } else { Row::Bottom };
        return (row, column(((n & 3) - 1).max(0)));
    }
    if !(1..=9).contains(&n) { return Default::default(); }
    ([Row::Bottom, Row::Middle, Row::Top][(n as usize - 1) / 3], column((n - 1) % 3))
}

struct Read { words: String, marks: Vec<Mark>, row: Row, column: Column, pos: Option<(f32, f32)>, style: AssStyle }

/// The words of an event and what its `{\…}` say of them. Moving, turning, fading and singing along aren't done: the line
/// is just there. Drawings are left out.
fn read(text: &str, script: Option<&Script>, base: &AssStyle) -> Read {
    let mut out = Read { words: String::new(), marks: Vec::new(), row: base.row, column: base.column, pos: None, style: base.clone() };
    let (mut now, mut drawing, mut sized) = (base.clone(), false, false);
    let mut placed = false;
    let mut at = 0;
    let mut mark = |words: &str, from: usize, now: &AssStyle| {
        if words.len() == from { return; }
        let ink = (now.ink != base.ink).then_some(now.ink);
        let m = Mark { from, to: words.len(), italic: now.italic, bold: now.bold, underline: now.underline, ink };
        if !(m.italic || m.bold || m.underline || ink.is_some()) { return; }
        out.marks.push(m);
    };
    let mut from = 0;
    while at < text.len() {
        let rest = &text[at..];
        if rest.starts_with('{') {
            // Braces with no tag in them are a remark in ASS. In a plain text file they're part of what is said.
            if let Some(end) = rest.find('}').filter(|end| script.is_some() || *end == 1 || rest[..*end].contains('\\')) {
                mark(&out.words, from, &now);
                from = out.words.len();
                for (name, value) in tags(&rest[1..end]) {
                    let on = |was: bool, usual: bool| match value.trim() { "" => usual, v => v.parse::<i32>().map_or(was, |n| n != 0) };
                    let number = value.trim().parse::<f32>().ok().filter(|n| n.is_finite());
                    match name {
                        "i" => now.italic = on(now.italic, base.italic),
                        "b" => now.bold = on(now.bold, base.bold),
                        "u" => now.underline = on(now.underline, base.underline),
                        "c" | "1c" => now.ink = colour(value).map_or(base.ink, |c| c.0),
                        "3c" => out.style.edge = colour(value).map_or(base.edge, |c| c.0),
                        "bord" => out.style.outline = number.unwrap_or(base.outline).max(0.0),
                        "shad" => out.style.shadow = number.unwrap_or(base.shadow).max(0.0),
                        // One size a line: the first one said.
                        "fs" if !sized && out.words.is_empty() && !value.starts_with(['+', '-']) => if let Some(n) = number.filter(|n| *n > 0.0) { (out.style.size, sized) = (n, true); },
                        "an" | "a" if !placed => if let Some(n) = number { (out.row, out.column) = place(n as i32, name == "a"); placed = true; },
                        "pos" | "move" if out.pos.is_none() => {
                            let n: Vec<f32> = value.trim_matches(['(', ')']).split(',').filter_map(|v| v.trim().parse().ok()).collect();
                            if let [x, y, ..] = n[..] { if x.is_finite() && y.is_finite() { out.pos = Some((x, y)); } }
                        }
                        "p" => drawing = number.is_some_and(|n| n > 0.0),
                        "r" => { let to = if value.is_empty() { base.clone() } else { script.map_or_else(|| base.clone(), |s| s.style(value)) }; now = to; }
                        _ => {}
                    }
                }
                at += end + 1;
                continue;
            }
        }
        let c = rest.chars().next().unwrap_or(' ');
        let mut took = c.len_utf8();
        let mut put = Some(c);
        if c == '\\' {
            match rest[1..].chars().next() {
                Some('N') => (put, took) = (Some('\n'), 2),
                Some('n') => (put, took) = (Some(' '), 2),
                Some('h') => (put, took) = (Some('\u{a0}'), 2),
                Some(x @ ('{' | '}')) => (put, took) = (Some(x), 2),
                _ => {}
            }
        } else if matches!(c, '\u{2060}' | '\r' | '\u{feff}') { put = None; }
        if let Some(c) = put.filter(|_| !drawing) { out.words.push(c); }
        at += took;
    }
    mark(&out.words, from, &now);
    drop(mark);
    // Line breaks at its ends would lift it off its place.
    let keep = out.words.trim_end().len();
    out.words.truncate(keep);
    let lead = out.words.len() - out.words.trim_start().len();
    out.words.drain(..lead);
    for m in &mut out.marks { (m.from, m.to) = (m.from.saturating_sub(lead), m.to.saturating_sub(lead).min(out.words.len())); }
    out.marks.retain(|m| m.from < m.to);
    if script.is_none() { out.pos = None; }
    out
}

/// The tags of a `{…}`: `\i1\an8` as ("i", "1"), ("an", "8"). What is inside brackets belongs to the tag before them.
fn tags(block: &str) -> Vec<(&str, &str)> {
    let (mut out, mut depth, mut from): (Vec<&str>, i32, Option<usize>) = (Vec::new(), 0, None);
    for (i, c) in block.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            '\\' if depth <= 0 => { if let Some(f) = from { out.push(&block[f..i]); } from = Some(i + 1); }
            _ => {}
        }
    }
    if let Some(f) = from { out.push(&block[f..]); }
    out.into_iter().map(|tag| {
        let digits = tag.len() - tag.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let word = tag[digits..].find(|c: char| !c.is_ascii_alphabetic()).map_or(tag.len(), |n| digits + n);
        // These take a name, with nothing between.
        if tag.starts_with('r') { ("r", &tag[1..]) } else if tag.starts_with("fn") { ("fn", &tag[2..]) } else { (&tag[..word], tag[word..].trim()) }
    }).collect()
}

/// A string as Java hands it over: each half of a character outside the first 65,536 (an emoji) is written by itself, which
/// isn't UTF-8.
#[cfg(any(target_os = "android", test))]
pub fn from_java(bytes: &[u8]) -> String {
    let mut units = Vec::with_capacity(bytes.len());
    let mut at = 0;
    let next = |i: usize| u16::from(bytes.get(i).copied().unwrap_or(0) & 0x3F);
    while at < bytes.len() {
        let b = u16::from(bytes[at]);
        let (unit, took) = match b { 0..0x80 => (b, 1), 0..0xE0 => ((b & 0x1F) << 6 | next(at + 1), 2), _ => ((b & 0x0F) << 12 | next(at + 1) << 6 | next(at + 2), 3) };
        units.push(unit);
        at += took;
    }
    String::from_utf16_lossy(&units)
}

// ---- tracks ---------------------------------------------------------------------------------------------------------

/// A language by its code in a file (two letters or three, with or without a country).
pub fn language_name(code: &str) -> Option<&'static str> {
    let code = code.trim().to_ascii_lowercase();
    Some(match code.split(['-', '_']).next().unwrap_or("") {
        "en" | "eng" => "English", "fr" | "fre" | "fra" => "French", "de" | "ger" | "deu" => "German", "es" | "spa" => "Spanish", "it" | "ita" => "Italian",
        "ja" | "jpn" => "Japanese", "ko" | "kor" => "Korean", "zh" | "chi" | "zho" => "Chinese", "yue" => "Cantonese", "pt" | "por" => "Portuguese",
        "ru" | "rus" => "Russian", "hi" | "hin" => "Hindi", "ar" | "ara" => "Arabic", "nl" | "dut" | "nld" => "Dutch", "sv" | "swe" => "Swedish",
        "no" | "nor" | "nb" | "nob" | "nn" | "nno" => "Norwegian", "da" | "dan" => "Danish", "fi" | "fin" => "Finnish", "is" | "ice" | "isl" => "Icelandic",
        "pl" | "pol" => "Polish", "tr" | "tur" => "Turkish", "cs" | "cze" | "ces" => "Czech", "sk" | "slo" | "slk" => "Slovak", "hu" | "hun" => "Hungarian",
        "ro" | "rum" | "ron" => "Romanian", "bg" | "bul" => "Bulgarian", "el" | "gre" | "ell" => "Greek", "uk" | "ukr" => "Ukrainian", "hr" | "hrv" => "Croatian",
        "sr" | "srp" | "scc" => "Serbian", "sl" | "slv" => "Slovenian", "et" | "est" => "Estonian", "lv" | "lav" => "Latvian", "lt" | "lit" => "Lithuanian",
        "he" | "heb" | "iw" => "Hebrew", "fa" | "per" | "fas" => "Persian", "ur" | "urd" => "Urdu", "bn" | "ben" => "Bengali", "ta" | "tam" => "Tamil",
        "te" | "tel" => "Telugu", "ml" | "mal" => "Malayalam", "kn" | "kan" => "Kannada", "mr" | "mar" => "Marathi", "pa" | "pan" => "Punjabi", "gu" | "guj" => "Gujarati",
        "th" | "tha" => "Thai", "vi" | "vie" => "Vietnamese", "id" | "ind" | "in" => "Indonesian", "ms" | "may" | "msa" => "Malay", "fil" | "tl" | "tgl" => "Filipino",
        "ca" | "cat" => "Catalan", "eu" | "baq" | "eus" => "Basque", "gl" | "glg" => "Galician", "sq" | "alb" | "sqi" => "Albanian", "mk" | "mac" | "mkd" => "Macedonian",
        "bs" | "bos" => "Bosnian", "af" | "afr" => "Afrikaans", "sw" | "swa" => "Swahili", "la" | "lat" => "Latin", "ga" | "gle" => "Irish", "cy" | "wel" | "cym" => "Welsh",
        _ => return None,
    })
}

/// What a track is called: its language, then what its title adds ("English · SDH"). A file's title alone may not say the
/// language, and its language alone doesn't tell two of the same apart.
pub fn track_name(code: &str, title: &str, forced: bool) -> String {
    let title = title.trim();
    let mut name = match (language_name(code), title) {
        (Some(l), "") => l.to_string(),
        (Some(l), t) if t.to_lowercase().contains(&l.to_lowercase()) => t.to_string(),
        (Some(l), t) => format!("{l} · {t}"),
        (None, "") if code.is_empty() || code.eq_ignore_ascii_case("und") => crate::t!("sub.track.unknown").to_string(),
        (None, "") => code.to_string(),
        (None, t) => t.to_string(),
    };
    if forced && !name.to_lowercase().contains("forced") { name = crate::tf!("sub.track.forced", "name" => name); }
    name
}

/// An audio track's name with its channel word once, whatever the file's own title says and whichever language it is in.
pub fn with_channels(label: String, channels: i64) -> String {
    let word = match channels { 1 => crate::t!("Mono").to_string(), 2 => crate::t!("Stereo").to_string(), 6 => "5.1".into(), 8 => "7.1".into(), n if n > 0 => crate::tf!("os.channels", "n" => n), _ => return label };
    let lower = label.to_lowercase();
    let english = match channels { 1 => Some("mono"), 2 => Some("stereo"), _ => None };
    if word.is_empty() || lower.contains(&word.to_lowercase()) || english.is_some_and(|e| lower.contains(e)) { label } else { format!("{label} · {word}") }
}

/// What a track is called, from what its file says and the player read: subtitles by language and what sets them
/// apart; audio by its name, its channel word once, its codec and whether it's the default. One rule for every engine.
pub fn track_label(kind: i32, index: i32, lang: &str, title: &str, codec: &str, channels: Option<i64>, is_default: bool, forced: bool) -> String {
    if kind == 2 { return track_name(lang, title, forced); }
    let mut label = if !title.is_empty() { title.to_string() } else if !lang.is_empty() { language_name(lang).map_or_else(|| lang.to_string(), str::to_string) } else { crate::tf!("os.trackNumber", "index" => index) };
    if kind == 1 {
        if let Some(ch) = channels { label = with_channels(label, ch); }
        if !codec.is_empty() { label = format!("{label} · {}", codec.to_uppercase()); }
    }
    if is_default { label.push_str(" · "); label.push_str(crate::t!("Default")); }
    label
}

/// Whether a track's name says it's for those who can't hear: it has the noises too.
pub fn for_the_deaf(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("sdh") || n.contains("hearing") || n.split(|c: char| !c.is_alphanumeric()).any(|w| w == "cc" || w == "hoh")
}

/// The subtitles to begin with, of (index, English, forced, name): whole English ones when they're wanted, plain before
/// those with the noises. With "When the audio isn't English" and English spoken, only the forced ones, which say what
/// isn't English in it.
pub fn to_begin_with(all: &[(i32, bool, bool, &str)], mode: u8, english_spoken: bool) -> i32 {
    let english = all.iter().filter(|t| t.1);
    let best = match mode {
        1 => english.min_by_key(|t| (t.2, for_the_deaf(t.3))),
        2 if english_spoken => english.filter(|t| t.2).min_by_key(|t| for_the_deaf(t.3)),
        2 => english.min_by_key(|t| (t.2, for_the_deaf(t.3))),
        _ => None,
    };
    best.map_or(-1, |t| t.0)
}

#[cfg(test)]
#[path = "subs_tests.rs"]
mod tests;
