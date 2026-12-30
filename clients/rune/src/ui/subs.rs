//! Subtitles as they are drawn, the same in the player ([`overlay`]) and in Settings ([`settings`], over a sample), and
//! what they are set with: the player's Subtitles panel ([`panel`]) and Settings, Playback. What they say is subs.rs's.
use super::*;
use super::shortcuts::video;
use crate::subs::{self, Column, How, Line, Row, Screen, Style};

/// Where they go: a window of `w` by `h`, the picture in it, and what the controls have at its top and foot.
pub(super) struct Frame { pub w: f32, pub h: f32, pub picture: [f32; 4], pub head: f32, pub foot: f32 }

impl Frame {
    /// The picture of a window of `w` by `h`, whose shape is `aspect` when it doesn't fill it.
    pub(super) fn of(w: f32, h: f32, aspect: Option<f32>, head: f32, foot: f32) -> Frame {
        let (pw, ph) = aspect.filter(|a| a.is_finite() && *a > 0.0).map_or((w, h), |a| aspect_box(w, h, a, false));
        Frame { w, h, picture: [(w - pw) / 2.0, (h - ph) / 2.0, pw, ph], head, foot }
    }

    /// How far a line's foot is from the window's: at the height chosen, `margin` of the picture above its edge, and never
    /// on the controls.
    fn bottom(&self, height: u8, margin: f32) -> f32 {
        let [_, y, _, ph] = self.picture;
        let under = (self.h - y - ph).max(0.0);
        let at = match height { 0 => self.h * 0.035, 1 => under + ph * margin, _ => under + ph * (margin + LIFT) };
        at.max(self.foot)
    }
}

/// How far "Higher" is, as a part of the picture's height.
const LIFT: f32 = 0.10;
const MARGIN: f32 = 0.05;
/// ASS counts a letter's height from the top of its line to the foot; Inter's own size is this much of that.
const ASS_LETTERS: f32 = 0.82;

pub(super) fn screen() -> Screen { if on_tv() { Screen::Couch } else if phone_layout() { Screen::Hand } else { Screen::Desk } }

/// `lines` in `style`, letters `size` high, at `height` (`subs::HEIGHTS`).
pub(super) fn draw(lines: &[Line], style: &Style, size: f32, height: u8, f: &Frame) -> El {
    let [x, y, pw, ph] = f.picture;
    let mut all = el().key("subtitles").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).inert();
    let placed = |l: &Line| l.look.and_then(|k| k.pos);
    for row in [Row::Top, Row::Middle, Row::Bottom] {
        for column in [Column::Left, Column::Centre, Column::Right] {
            let here: Vec<&Line> = lines.iter().filter(|l| l.row == row && l.column == column && placed(l).is_none()).collect();
            let Some(first) = here.first() else { continue };
            let margins = first.look.map_or([0.08, 0.08, MARGIN], |k| k.margins);
            let (left, right) = (x.max(0.0) + pw * margins[0], (f.w - x - pw).max(0.0) + pw * margins[1]);
            let room = (f.w - left - right).max(40.0);
            let stack = across(col().gap(size * 0.12), column).children(here.iter().map(|l| words(l, style, size, ph, room, column)));
            all = all.child(match row {
                Row::Top => stack.pin(Some(left), Some((y + ph * margins[2]).max(f.head)), Some(right), None),
                Row::Middle => stack.pin(Some(left), Some(y), Some(right), Some(f.h - y - ph)).justify_center(),
                Row::Bottom => stack.pin(Some(left), None, Some(right), Some(f.bottom(height, margins[2]))),
            });
        }
    }
    for line in lines {
        let Some((px, py)) = placed(line) else { continue };
        let (px, py) = (x + px * pw, y + py * ph);
        // A box about the spot, wide and high enough for anything, with the line against the spot's side of it.
        let left = match line.column { Column::Left => px, Column::Centre => px - f.w / 2.0, Column::Right => px - f.w };
        let at = across(col().w(f.w), line.column).child(words(line, style, size, ph, f.w, line.column));
        all = all.child(match line.row {
            Row::Top => at.pin(Some(left), Some(py), None, None),
            Row::Middle => at.h(f.h).justify_center().pin(Some(left), Some(py - f.h / 2.0), None, None),
            Row::Bottom => at.pin(Some(left), None, None, Some(f.h - py)),
        });
    }
    all
}

fn across(e: El, column: Column) -> El {
    match column { Column::Left => e.items_start(), Column::Centre => e.items_center(), Column::Right => e.items_end() }
}

/// One line, and its second language under it.
fn words(line: &Line, style: &Style, size: f32, tall: f32, room: f32, column: Column) -> El {
    let (size, ink, weight) = match &line.look {
        Some(k) => ((k.size * tall * ASS_LETTERS).max(9.0), c(k.ink), 500.0),
        None => (size, c(subs::INKS[style.ink as usize].1), style.font_weight()),
    };
    let align = match column { Column::Left => Align::Start, Column::Centre => Align::Center, Column::Right => Align::End };
    let dressed = |words: String, spans: Vec<rune::Span>, size: f32, weight: f32| {
        let e = rune::rich(words, spans).font(TextStyle::new(size, weight)).color(ink).align(align).wrap().max_w(room);
        let strong = style.strength.min(2) as usize;
        match &line.look {
            Some(k) => {
                let e = if k.outline > 0.0 { e.text_stroke(k.outline * tall, c(k.edge)) } else { e };
                if k.shadow > 0.0 { e.text_shadow(k.shadow * tall, k.shadow * tall, 0.0, black(0.6)) } else { e }
            }
            None => match style.back {
                subs::SHADOW => e.text_shadow(0.0, size * 0.05, size * 0.12, black([0.65, 0.85, 1.0][strong])).text_shadow(0.0, 0.0, size * 0.4, black([0.4, 0.65, 0.9][strong])),
                subs::OUTLINE => e.text_stroke(size * [0.03, 0.045, 0.075][strong], black(0.9)).text_shadow(0.0, size * 0.07, size * 0.18, black([0.6, 0.85, 0.95][strong])),
                _ => e,
            },
        }
    };
    let spans = line.marks.iter().map(|m| {
        let mut s = rune::Span::new(m.from, m.to);
        if m.italic { s = s.italic(); }
        if m.bold { s = s.weight(700.0); }
        if m.underline { s = s.underline(m.ink.map_or(ink, c)); }
        if let Some(ink) = m.ink { s = s.color(c(ink)); }
        s
    }).collect();
    let mut e = across(col().gap(size * 0.1), column).child(dressed(line.words.clone(), spans, size, weight));
    if let Some(second) = &line.second { e = e.child(dressed(second.clone(), vec![], size * 0.8, 500.0)); }
    let ground = match &line.look {
        Some(k) => k.ground.map(|(rgb, cover)| c(rgb).alpha(cover)),
        None => (style.back == subs::BOX).then(|| black([0.4, 0.65, 0.9][style.strength.min(2) as usize])),
    };
    match ground { Some(fill) => e.px(size * 0.4).py(size * 0.16).radius(size * 0.22).fill(fill), None => e }
}

/// The lines of a cue set, parsed once while its cues, language, saved look and ASS script stay the same:
/// the player draws them every frame.
fn held_lines(now: &crate::subs::Subtitles, own: bool) -> std::rc::Rc<Vec<Line>> {
    struct Key { cues: Vec<crate::subs::Cue>, language: String, own: bool, script: Option<std::sync::Arc<crate::subs::Script>> }
    impl Key {
        fn matches(&self, now: &crate::subs::Subtitles, own: bool) -> bool {
            self.own == own && self.language == now.language && self.cues == now.cues
                && match (&self.script, &now.script) {
                    (None, None) => true,
                    (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                    _ => false,
                }
        }
    }
    thread_local! { static LAST: std::cell::RefCell<Option<(Key, std::rc::Rc<Vec<Line>>)>> = const { std::cell::RefCell::new(None) }; }
    if let Some(rows) = LAST.with(|c| c.borrow().as_ref().filter(|(k, _)| k.matches(now, own)).map(|(_, rows)| rows.clone())) { return rows; }
    let rows = std::rc::Rc::new(subs::lines(now, own));
    let key = Key { cues: now.cues.clone(), language: now.language.clone(), own, script: now.script.clone() };
    LAST.with(|c| *c.borrow_mut() = Some((key, rows.clone())));
    rows
}

fn plain(words: &str) -> Line {
    Line { from: 0.0, to: f64::INFINITY, language: "en".into(), words: words.into(), marks: vec![], row: Row::Bottom, column: Column::Centre, look: None, second: None }
}

/// The film's subtitles at `t`. None when there are none on, or none up. `setting`: the panel for them is open, which shows
/// a sample when nobody speaks.
pub(super) fn overlay(s: &State, p: &Play, t: f64, w: f32, h: f32, head: f32, foot: f32, setting: bool) -> Option<El> {
    p.subtitle_clear.set(foot / h.max(1.0));
    let v = video(p)?;
    let track = v.subtitle_track();
    // Off, with none from outside: nothing a timing lookup could bring up.
    if track < 0 && p.found.on.is_none() { return None; }
    let found = p.found.up(t, s.subtitle_timing(p));
    if track < 0 && found.is_none() { return None; }
    let now = found.unwrap_or_else(|| v.subtitles(t));
    let f = Frame::of(w, h, v.frame_aspect().filter(|_| !p.filled(w, h)), head, foot);
    if let Some(picture) = &now.picture {
        let [x, y, pw, ph] = f.picture;
        let how = How { clear: ((foot - (h - y - ph)) / ph).max(0.0), ..s.subtitle_how(p) };
        return Some(el().key("subtitles").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).inert().children(picture.parts.iter().map(|(at, pixels)| {
            let [px, py, w, h] = subs::fitted(*at, &how);
            el().pin(Some(x + px * pw), Some(y + py * ph), None, None).size(w * pw, h * ph).pixels(pixels).image_filter(ImageFilter::Linear)
        })));
    }
    let style = s.subtitle_style();
    let size = subs::text_size(screen(), s.prefs.subtitle_size, w, h);
    let lines = held_lines(&now, style.own);
    if lines.is_empty() {
        if setting && !v.tracks().iter().any(|t| t.index == track && t.picture) {
            return Some(draw(&[plain(crate::t!("Subtitles look like this"))], &style, size, s.prefs.subtitle_height, &f));
        }
        return None;
    }
    Some(draw(lines.as_ref().as_slice(), &style, size, s.prefs.subtitle_height, &f))
}

// ---- what they're set with ------------------------------------------------------------------------------------------

/// Whether this engine is the mpv player (Mac, or Linux built with it), which can only draw bold or not, and has no
/// box-strength control.
fn mpv_engine() -> bool { !cfg!(windows) && cfg!(any(target_os = "macos", feature = "mpv")) }

/// Which text-style choices the mpv engine can apply: its `sub-bold` cannot tell the three weights apart, and its
/// opaque box colour cannot encode the three strengths, so those rows are left out there.
fn mpv_style_choices(mpv: bool, back: u8) -> (bool, bool) {
    (!mpv, back != subs::NO_BACK && !(mpv && back == subs::BOX))
}

/// What a timing is kept by: the copy, and which of OpenSubtitles' when one is on. Each has its own time.
fn timed(p: &Play) -> String {
    #[cfg(test)]
    TIMED_KEYS.with(|c| c.set(c.get() + 1));
    match &p.found.on { Some(t) => format!("{}#{}", p.item.media_key, t.meta.file), None => p.item.media_key.clone() }
}

#[cfg(test)]
thread_local! { static TIMED_KEYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
thread_local! { static TIMING_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

impl State {
    /// The profile's, or while core hasn't said, what this device had last.
    pub(crate) fn subtitle_style(&self) -> Style { self.prefs.subtitle_style.sane() }

    /// How much later than the file says they are, in ms, of the copy that plays. Reads the timing's key without
    /// making one, since poll asks it every tick while a film plays.
    pub(crate) fn subtitle_timing(&self, p: &Play) -> i32 {
        #[cfg(test)]
        TIMING_READS.with(|c| c.set(c.get() + 1));
        if let Some(t) = &p.found.on {
            let all = &self.prefs.subtitle_timing;
            all.iter().rev().find(|x| x.key.strip_prefix(p.item.media_key.as_str())
                .and_then(|rest| rest.strip_prefix('#'))
                .is_some_and(|file| file.parse::<i64>().ok() == Some(t.meta.file))).map_or(0, |x| x.ms)
        } else {
            subs::timing(&self.prefs.subtitle_timing, &p.item.media_key)
        }
    }

    pub(crate) fn subtitle_how(&self, p: &Play) -> How {
        let style = self.subtitle_style();
        How { later_ms: self.subtitle_timing(p), scale: subs::scale(self.prefs.subtitle_size), lift: if self.prefs.subtitle_height >= 2 { LIFT } else { 0.0 }, clear: p.subtitle_clear.get(),
            own: style.own, ink: style.ink, back: style.back, strength: style.strength, weight: style.weight, height: self.prefs.subtitle_height.min(2) }
    }

    /// Whether any subtitles are on for `p`: the engine's own track or one from outside.
    pub(crate) fn subtitles_on(&self, p: &Play) -> bool {
        p.found.on.is_some() || video(p).is_some_and(|v| v.subtitle_track() >= 0)
    }

    /// Hands the engine the current look and timing whether or not a track is showing yet: a film's
    /// embedded subtitles must use them from their first line as it opens.
    pub(crate) fn prime_subtitles(&self) {
        let Some(p) = &self.play else { return };
        if let Some(v) = video(p) { v.set_subtitles(self.subtitle_how(p)); }
    }

    /// The engine hears of it at every poll while subtitles are on, and here at once.
    pub(crate) fn tell_subtitles(&self) {
        let Some(p) = &self.play else { return };
        if !self.subtitles_on(p) { return; }
        self.prime_subtitles();
    }

    /// `by` ms later, or earlier below 0; None: as in the file.
    pub(crate) fn time_subtitles(&mut self, by: Option<i32>, tx: &mut Tx) {
        let Some((key, now)) = self.play.as_ref().map(|p| (timed(p), self.subtitle_timing(p))) else { return };
        let to = by.map_or(0, |by| now + by);
        self.set_prefs(|p| subs::set_timing(&mut p.subtitle_timing, &key, to), tx);
        self.tell_subtitles();
    }

    pub(crate) fn size_subtitles(&mut self, by: i8, tx: &mut Tx) {
        let to = self.prefs.subtitle_size.saturating_add_signed(by).min(subs::SIZES.len() as u8 - 1);
        self.set_prefs(|p| p.subtitle_size = to, tx);
        self.tell_subtitles();
    }

    fn raise_subtitles(&mut self, to: u8, tx: &mut Tx) {
        self.set_prefs(|p| p.subtitle_height = to, tx);
        self.tell_subtitles();
    }

    /// Changes the look, here at once and for the profile everywhere.
    pub(crate) fn style_subtitles(&mut self, change: impl FnOnce(&mut Style), tx: &mut Tx) {
        let mut style = self.subtitle_style();
        change(&mut style);
        self.set_prefs(|p| p.subtitle_style = style.sane(), tx);
        self.send_subtitle_style();
        self.tell_subtitles();
    }

    /// One at a time, and the last one last: two on their way at once could land either way round.
    fn send_subtitle_style(&mut self) {
        if self.subtitle_style_sent.is_some() { return; }
        let (style, id) = (self.subtitle_style(), self.profile().map_or("main".to_string(), |p| p.id.clone()));
        self.subtitle_style_sent = Some(style);
        let body = serde_json::json!({ "id": id, "subtitles": style });
        net::post_then(&self.handle, "/api/profiles", body.to_string(), move |s: &mut State, r, tx| {
            s.subtitle_style_sent = None;
            // Someone else watches now: what was chosen since is theirs, and came from core.
            if let Some(p) = s.profile().filter(|p| p.id != id) {
                if p.subtitles.unwrap_or_default().sane() != s.subtitle_style() { s.send_subtitle_style(); }
                return;
            }
            let Ok(v) = r else { return };
            if s.subtitle_style() != style { s.send_subtitle_style(); } else if v["error"].is_null() { s.take_profiles(v, tx); }
        });
    }

    /// Core's word on the profile's look. `moved`: this device is on another profile than before.
    pub(crate) fn take_subtitle_style(&mut self, moved: bool) {
        let theirs = self.profile().and_then(|p| p.subtitles);
        let to = match theirs {
            _ if moved => theirs.unwrap_or_default(),
            // What was just chosen here is still on its way there.
            Some(style) if self.subtitle_style_sent.is_none() => style,
            _ => return,
        }.sane();
        if to != self.prefs.subtitle_style { self.prefs.subtitle_style = to; self.save_prefs_checked(); self.tell_subtitles(); }
    }
}

fn preset(s: &mut State, i: usize, tx: &mut Tx) { s.style_subtitles(|st| *st = Style { own: st.own, ..subs::PRESETS[i] }, tx); }
/// No preset is lit once something of it was changed.
fn preset_on(style: &Style) -> usize { style.preset().unwrap_or(usize::MAX) }
fn size_on(s: &State) -> usize { (s.prefs.subtitle_size as usize).min(subs::SIZES.len() - 1) }
fn size_word(s: &State) -> &'static str { subs::size_names()[size_on(s)] }

/// The player's Subtitles panel. At the top, so what it changes can be seen at the foot. `picture`: the subtitles are
/// pictures, which have a time, a size and a height, and no look to change.
pub(super) fn panel(s: &State, p: &Play, w: f32, h: f32, pad_t: f32, pad_l: f32, pad_r: f32) -> Option<El> {
    let v = video(p)?;
    let picture = v.tracks().iter().any(|t| t.index == v.subtitle_track() && t.picture);
    let tv = on_tv();
    let later = s.subtitle_timing(p);
    let small = |words: &str| label(words.to_string(), if tv { tv_metrics::CAPTION } else { 12.0 }, 600.0, white(0.6));
    let value = |words: String| label(words, if tv { tv_metrics::PLAYER_TIME } else { 14.0 }, 600.0, Color::WHITE);
    let part = |name: &str, said: Option<String>, control: El| col().w_full().gap(if tv { 6.0 } else { 7.0 })
        .child(row().w_full().items_center().child(small(name).grow(1.0)).children(said.map(value))).child(control);
    let buttons = || row().w_full().gap(if tv { 8.0 } else { 6.0 }).flex_wrap();
    let by = |key: &'static str, words: &'static str, help: String, ms: i32| {
        let label_help = help.clone();
        button(key, words, move |s: &mut State, tx: &mut Tx| {
            s.time_subtitles(Some(ms), tx);
            let when = s.play.as_ref().map(|p| subs::timing_words(s.subtitle_timing(p))).unwrap_or_default();
            tx.announce(crate::tf!("sub.said.with", "what" => when), rune::LiveRegion::Polite);
        }).label(help).help(label_help).grow(1.0)
    };
    let timing = buttons()
        .child(by("subtitles-earlier-more", "−1 s", crate::t!("1 second earlier").to_string(), -1000))
        .child(by("subtitles-earlier", "−0.1 s", crate::t!("0.1 seconds earlier").to_string(), -100))
        .child(by("subtitles-later", "+0.1 s", crate::t!("0.1 seconds later").to_string(), 100).autofocus())
        .child(by("subtitles-later-more", "+1 s", crate::t!("1 second later").to_string(), 1000))
        // It stays when there's nothing to put back, or a remote on it would be left nowhere.
        .child(button("subtitles-in-time", crate::t!("Reset"), |s, tx| {
            s.time_subtitles(None, tx);
            tx.announce(crate::tf!("sub.said.with", "what" => crate::t!("sub.timing.file")), rune::LiveRegion::Polite);
        }).opacity(if later == 0 { 0.5 } else { 1.0 }).grow(1.0));
    let resize = |key: &'static str, words: &'static str, by: i8| button(key, words, move |s: &mut State, tx: &mut Tx| {
        s.size_subtitles(by, tx);
        tx.announce(crate::tf!("sub.said.with", "what" => size_word(s).to_lowercase()), rune::LiveRegion::Polite);
    });
    let size = buttons().child(resize("subtitles-smaller", crate::t!("Smaller"), -1).grow(1.0)).child(resize("subtitles-larger", crate::t!("Larger"), 1).grow(1.0));
    let height = if picture {
        segmented("subtitle-height", subs::picture_height_names(), usize::from(s.prefs.subtitle_height >= 2), |s, i, tx| s.raise_subtitles(i as u8 + 1, tx))
    } else {
        segmented("subtitle-height", subs::height_names(), s.prefs.subtitle_height.min(2) as usize, |s, i, tx| s.raise_subtitles(i as u8, tx))
    };
    let mut body = col().w_full().gap(if tv { 13.0 } else { 16.0 })
        .child(part(crate::t!("Timing"), Some(subs::timing_words(later)), timing))
        .child(part(crate::t!("Size"), Some(size_word(s).to_string()), size))
        .child(part(crate::t!("Height"), None, height));
    if !picture {
        let style = s.subtitle_style();
        body = body.child(part(crate::t!("Style"), None, segmented("subtitle-preset", subs::preset_names(), preset_on(&style), preset)))
            .child(row().w_full().gap(12.0).items_center().child(value(crate::t!("Keep the file’s own look").into()).wrap().grow(1.0).shrink()).child(toggle("subtitle-own", crate::t!("Keep the file’s own look"), style.own, |s, tx| s.style_subtitles(|st| st.own = !st.own, tx))));
    }
    let wide = (w - pad_l - pad_r).min(if tv { 330.0 } else { 372.0 });
    let top = pad_t + if tv { 20.0 } else { 14.0 };
    Some(player_panel(col().key("subtitles-panel").w(wide).radius(if tv { 15.0 } else { 18.0 }))
        .pin(None, Some(top), Some(pad_r), None)
        .role("dialog").label(crate::t!("Subtitles")).lang(crate::i18n::tag())
        .modal(true, |s: &mut State| if let Some(p) = &mut s.play { p.close_panels(); p.shown_until = s.clock + 3.0; })
        .directional_focus()
        .child(col().key("subtitles-panel-list").w_full().min_h(0.0).max_h((h - top - 24.0).max(120.0)).scroll(ScrollSpec::default()).scroll_margin(12.0).px(16.0).py(14.0).child(body)))
}

/// Opens [`panel`] in place of the list of tracks.
pub(super) fn open_panel(s: &mut State, tx: &mut Tx) {
    let clock = s.clock;
    let Some(p) = &mut s.play else { return };
    p.close_panels();
    p.player_menu = Some(PlayerMenu::Subtitles);
    p.shown_until = clock + 3.0;
    if on_tv() || tx.focus_visible() { tx.focus_when_shown("subtitles-later", true); }
}

/// Settings, Playback: the look is the profile's, the size and the height this screen's.
pub(super) fn settings(s: &State) -> El { settings_with(s, mpv_engine()) }

fn settings_with(s: &State, mpv: bool) -> El {
    let style = s.subtitle_style();
    let (show_weight, show_strength) = mpv_style_choices(mpv, style.back);
    let mut rows = vec![
        sample(s, &style),
        setting_choice(crate::t!("Style"), None, segmented("subtitle-preset", subs::preset_names(), preset_on(&style), preset)),
        setting_choice(crate::t!("Size"), Some(crate::t!("On this device")), segmented("subtitle-size", subs::size_names(), size_on(s), |s, i, tx| { let by = i as i8 - size_on(s) as i8; s.size_subtitles(by, tx); })),
        setting_choice(crate::t!("Height"), Some(crate::t!("On this device. Lowest is in the black bar, where a film leaves one")), segmented("subtitle-height", subs::height_names(), s.prefs.subtitle_height.min(2) as usize, |s, i, tx| s.raise_subtitles(i as u8, tx))),
        setting_choice(crate::t!("Colour"), None, segmented("subtitle-ink", subs::ink_names(), style.ink as usize, |s, i, tx| s.style_subtitles(|st| st.ink = i as u8, tx))),
        setting_choice(crate::t!("Background"), None, segmented("subtitle-back", subs::back_names(), style.back as usize, |s, i, tx| s.style_subtitles(|st| st.back = i as u8, tx))),
    ];
    if show_weight {
        rows.push(setting_choice(crate::t!("Weight"), None, segmented("subtitle-weight", subs::weight_names(), style.weight as usize, |s, i, tx| s.style_subtitles(|st| st.weight = i as u8, tx))));
    }
    if show_strength {
        rows.push(setting_choice(crate::t!("Background strength"), None, segmented("subtitle-strength", subs::strength_names(), style.strength as usize, |s, i, tx| s.style_subtitles(|st| st.strength = i as u8, tx))));
    }
    rows.push(setting(crate::t!("Keep the file’s own look"), Some(crate::t!("Colours, letters and places that some subtitles bring, as anime does")), toggle("subtitle-own", crate::t!("Keep the file’s own look"), style.own, |s, tx| s.style_subtitles(|st| st.own = !st.own, tx))));
    section(crate::t!("Subtitle style"), rows)
}

/// A wide film with bars above and under it, and a line as it will be drawn. Its size goes by the step alone: the true
/// letters of a whole screen would fill it.
fn sample(s: &State, style: &Style) -> El {
    const TALL: f32 = 176.0;
    const BAR: f32 = 26.0;
    let f = Frame { w: 340.0, h: TALL, picture: [0.0, BAR, 340.0, TALL - 2.0 * BAR], head: 0.0, foot: 0.0 };
    let mut line = plain(crate::t!("sub.sample"));
    line.marks = vec![subs::Mark { from: line.words.find('\n').map_or(0, |n| n + 1), to: line.words.len(), italic: true, ..Default::default() }];
    el().key("subtitle-sample").w_full().h(TALL).clip_rounded(16.0).fill(Color::BLACK)
        .child(el().pin(Some(0.0), Some(BAR), Some(0.0), Some(BAR)).gradient(c(0x9FB6C8), c(0x4A3F38)))
        .child(draw(&[line], style, (if on_tv() { 14.0 } else { 16.0 }) * subs::scale(s.prefs.subtitle_size), s.prefs.subtitle_height, &f))
}

#[cfg(all(test, not(engine)))]
#[path = "subs_tests.rs"]
mod tests;
