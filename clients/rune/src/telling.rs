//! What a Windows PC tells its owner of, with the window open, behind others or closed: the games, programmes and new
//! episodes in core's plan (rust/core/src/notices.rs, the same one a phone goes by), and downloads that ended. Here is who is
//! told, when, and once only; tray.rs looks at the clock and shows what comes out as Windows' notifications.
//!
//! - A start is told by the window's own banner while the window is in front, and by Windows otherwise. Both go by one list
//!   of what was told, which outlives the app, so it's never both.
//! - Nothing but a start comes up while a film fills the screen, or while Windows says it isn't the moment (a game in full
//!   screen, a presentation, a locked PC). The rest waits.
//! - A phone on the same profile tells of a start as well: it rings from its own alarm with the app closed, and neither can
//!   know that the other did. So the PC makes no sound where there is an account, and each has its own switches.
use crate::ui::live::{clock, zone};
use crate::State;
use jasktv_core::notices::{Entry, Plan};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;
/// How long the window has to show its banner before Windows tells instead. It looks every 20 seconds (`poll_reminders`).
const WINDOW: i64 = MIN;
/// When something that has to wait is looked at again.
const LATER: i64 = MIN / 2;

/// One notification.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Say {
    pub id: String,
    pub title: String,
    pub text: String,
    /// The page a click opens (`State::open_notice`).
    pub open: String,
    /// When there's nothing left to be told, and it goes by itself.
    pub until: Option<i64>,
    /// A start that was asked for, rather than news.
    pub start: bool,
}

/// How things are on this PC.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Here {
    /// The window is the one being used.
    pub front: bool,
    /// A film fills the screen, or Windows says it isn't the moment.
    pub quiet: bool,
}

/// What is kept from one start of the app to the next, in `telling.json` in the app's folder.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    /// Whose all this is.
    profile: String,
    /// "<profile>|<id>", and when it was told or was to start.
    told: BTreeMap<String, i64>,
    /// Downloads that ended when it wasn't the moment.
    saved: Vec<Say>,
    /// A click comes back as a link, which any program or web page could make. Ours have this in them.
    key: String,
}

#[derive(Debug, Default)]
pub(crate) struct Telling {
    kept: Kept,
    file: Option<PathBuf>,
    entries: Vec<Entry>,
    /// Windows wouldn't show the last one: until it does again, the window tells of everything.
    refused: bool,
    /// The window has the keys (lib.rs `on_focus`).
    pub front: bool,
}

/// What core calls a reminder in its plan. A programme's name has its channel in it; a game's never does.
fn planned(id: &str) -> String { format!("{}|{id}", if id.contains('|') { "programme" } else { "game" }) }

/// When it's told: an air date that evening, and never an episode at night (as Notices.kt `entry`).
fn when(e: &Entry) -> i64 {
    // `minute` of the local day `day`, counted from 1970.
    let local = |day: i64, minute: i64| { let t = (day * 1440 + minute) * MIN; t - zone(t) * MIN };
    let mut at = e.at;
    if let Some(day) = e.day.as_deref().and_then(day_number) { at = at.max(local(day, 18 * 60)); }
    if e.kind == "episode" {
        let m = at.div_euclid(MIN) + zone(at);
        let (day, hour) = (m.div_euclid(1440), m.rem_euclid(1440) / 60);
        if hour < 8 { at = local(day, 8 * 60); }
        if hour >= 22 { at = local(day + 1, 8 * 60); }
    }
    at
}

/// "2026-12-31" as days from 1970.
fn day_number(day: &str) -> Option<i64> {
    let mut p = day.splitn(3, '-').map(|x| x.parse::<i64>().ok());
    let (y, m, d) = (p.next()??, p.next()??, p.next()??);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) { return None; }
    let y = if m <= 2 { y - 1 } else { y };
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    Some(era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468)
}

impl Telling {
    /// Takes up where the last start left off. `key`: a new secret, for the first time ever.
    pub fn load(&mut self, file: PathBuf, key: impl FnOnce() -> String) {
        if self.file.is_some() { return; }
        self.kept = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        self.file = Some(file);
        if self.kept.key.is_empty() { self.kept.key = key(); self.keep(); }
    }

    pub fn key(&self) -> &str { &self.kept.key }

    fn keep(&self) {
        let Some(file) = &self.file else { return };
        let new = file.with_extension("json.new");
        let done = serde_json::to_vec(&self.kept).map_err(std::io::Error::from).and_then(|b| std::fs::write(&new, b)).and_then(|()| std::fs::rename(&new, file));
        if let Err(e) = done { eprintln!("jasktv: what was told isn't kept: {e}"); }
    }

    /// The plan as it is now. True when it's another profile's than before: what is up is no longer theirs.
    pub fn take(&mut self, plan: Plan) -> bool {
        self.entries = plan.entries;
        if self.kept.profile == plan.profile { return false; }
        let left = !std::mem::replace(&mut self.kept.profile, plan.profile).is_empty();
        self.kept.saved.clear();
        self.keep();
        left
    }

    /// Another profile, or nobody: nothing more is told until core's plan is the new one's.
    pub fn forget(&mut self) {
        self.entries.clear();
        if !self.kept.saved.is_empty() { self.kept.saved.clear(); self.keep(); }
    }

    fn name(&self, id: &str) -> String { format!("{}|{id}", self.kept.profile) }

    /// `at`: when it starts. A game put off after it was told is told again.
    fn told(&self, id: &str, at: i64) -> bool {
        self.kept.told.get(&self.name(id)).is_some_and(|t| !id.starts_with("game|") || at < t + HOUR / 2)
    }

    fn mark(&mut self, id: &str, at: i64, now: i64) {
        self.kept.told.retain(|_, t| *t > now - 4 * DAY);
        self.kept.told.insert(self.name(id), at.max(now));
    }

    /// Whether the window is to show its banner for this reminder. If so it counts as told.
    pub fn window_tells(&mut self, id: &str, at: i64, now: i64) -> bool {
        let id = planned(id);
        if self.told(&id, at) || (!self.front && !self.refused && self.entries.iter().any(|e| e.id == id)) { return false; }
        self.mark(&id, at, now);
        self.keep();
        true
    }

    /// Windows didn't show it.
    pub fn refused(&mut self, id: &str) {
        self.refused = true;
        if self.kept.told.remove(&self.name(id)).is_some() { self.keep(); }
    }

    pub fn shown(&mut self) { self.refused = false; }

    /// A download has ended. The window shows that itself while it's in front.
    pub fn saved(&mut self, id: &str, title: &str, done: bool) {
        if self.front { return; }
        self.kept.saved.push(Say { id: format!("saved|{id}"), title: title.into(), text: if done { "Downloaded" } else { "Couldn’t be downloaded" }.into(), open: "downloads".into(), ..Default::default() });
        self.keep();
    }

    /// What is to be told now, which counts as told from here on, and when to look again.
    pub fn due(&mut self, now: i64, here: Here) -> (Vec<Say>, i64) {
        let (mut out, mut news, mut next) = (Vec::new(), Vec::new(), i64::MAX);
        for e in std::mem::take(&mut self.entries) {
            let at = when(&e);
            if e.until > now && !self.told(&e.id, at) {
                let news_item = e.kind == "episode";
                if at > now {
                    next = next.min(at);
                } else if news_item && here.quiet {
                    next = next.min(now + LATER);
                } else if !news_item && here.front && now - at < WINDOW {
                    // The window's to tell, unless it doesn't.
                    next = next.min(now + MIN / 12);
                } else if news_item {
                    self.mark(&e.id, at, now);
                    news.push(e.clone());
                } else {
                    self.mark(&e.id, at, now);
                    let text = if now - at > 10 * MIN { format!("Started at {}", clock(at)) } else { e.text.clone() };
                    out.push(Say { id: e.id.clone(), title: e.title.clone(), text, open: e.open.clone(), until: Some(e.until), start: true });
                }
            }
            self.entries.push(e);
        }
        // One, however many there are.
        if let [e] = &news[..] {
            out.push(Say { id: e.id.clone(), title: e.title.clone(), text: e.text.clone(), open: e.open.clone(), until: Some(e.until), start: false });
        } else if let Some(first) = news.first() {
            let mut names: Vec<&str> = news.iter().map(|e| e.title.as_str()).collect();
            names.dedup();
            out.push(Say { id: format!("episodes|{}", first.id), title: format!("{} new episodes", news.len()), text: names.join(", "), open: "home".into(), until: news.iter().map(|e| e.until).max(), start: false });
        }
        if !self.kept.saved.is_empty() {
            if here.quiet { next = next.min(now + LATER); } else { out.append(&mut self.kept.saved); }
        }
        if !out.is_empty() { self.keep(); }
        (out, next)
    }
}

impl State {
    /// What Windows is to tell of now, and when to look again. `quiet`: Windows says it isn't the moment.
    pub(crate) fn tell(&mut self, now: i64, quiet: bool) -> (Vec<Say>, i64) {
        let here = Here { front: self.telling.front, quiet: quiet || (self.play.is_some() && self.fullscreen) };
        self.telling.due(now, here)
    }

    /// Windows didn't show this one: the window does, if there is one.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn not_shown(&mut self, id: &str) {
        self.telling.refused(id);
        if let Some((_, own)) = id.split_once('|') { self.live.reminded.remove(own); }
    }

    /// A download this app's core made has ended. Only who asked for it is told, and only while they're on this PC.
    #[cfg(windows)]
    pub(crate) fn download_ended(&mut self, e: &jasktv_core::Saved) {
        if self.prefs.notify.downloads && jasktv_core::notices::on_profile().is_some_and(|p| p == e.by) { self.telling.saved(&e.id, &e.title, e.done); }
    }
}

#[cfg(test)]
#[path = "telling_tests.rs"]
mod tests;
