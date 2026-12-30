//! Downloads: everything that comes in, waits or is kept, on this device, on the media server and on the account's other
//! devices, each place with its folder and room (core's api/downloads.rs). The same panel on a computer, a phone and a TV.
//! Also where the Download buttons send one: this device or the media server.
use super::*;
use rune::ScrollSpec;
use serde_json::{json, Value};

#[derive(Default)]
pub(crate) struct Panel {
    /// What core said. This device's own rows are in `State::downloads`, which cards read too.
    pub(crate) all: AllDownloads,
    /// The row whose buttons show, as "<place>/<id>", and whether it asks before it deletes.
    open: Option<String>,
    asks: bool,
    /// The place whose folder shows, and what is being looked through for another one.
    folder: Option<String>,
    looking: Option<Value>,
    /// When to ask once more: what the server says comes a moment after it is asked for.
    again: f64,
    /// They are the ones of [`sample`], which core's answer mustn't replace.
    pub(crate) made_up: bool,
    /// The lines home is reached over, as GET /api/away says.
    pub(crate) away: std::sync::Mutex<Vec<AwayLine>>,
    away_asking: std::sync::atomic::AtomicBool,
    pub(crate) away_at: std::sync::Mutex<Option<rune::time::Instant>>,
    /// Bumped whenever a line's answer is wanted or dropped; a callback from another generation is stale.
    pub(crate) away_gen: std::sync::atomic::AtomicU64,
}

/// One line to home, from GET /api/away.
#[derive(serde::Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub(crate) struct AwayLine {
    pub device: String,
    pub straight: bool,
    pub ms: Option<f64>,
    /// Bits a second, when a sustained figure is known.
    pub bps: Option<f64>,
}

/// What can be done with one, in the order its buttons are in.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Do { Play, Pause, Resume, First, Retry, Title, Folder, Copy, Move, StopSending, Remove }

/// How a note about a save should read at a glance: a success, a failure, or neither.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tone { #[default] Plain, Good, Bad }

/// A note about a save, with its tone kept beside the words so no language's spelling has to be recognised.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Note { pub(crate) text: String, pub(crate) tone: Tone }

impl Note {
    pub(crate) fn plain(text: impl Into<String>) -> Self { Self { text: text.into(), tone: Tone::Plain } }
}

impl From<&str> for Note { fn from(text: &str) -> Self { Self::plain(text) } }
impl From<String> for Note { fn from(text: String) -> Self { Self::plain(text) } }

/// The colour a note's tone takes in the Sources dialog.
pub(crate) fn tone_color(tone: Tone) -> Color {
    match tone { Tone::Good => c(0x7BD88F), Tone::Bad => c(0xFF9A8A), Tone::Plain => c(0xA8A8A8) }
}

/// Rows drawn of one place, at most. The whole list is redrawn each second something comes in, which a TV feels.
fn most() -> usize { if on_tv() { 40 } else { 120 } }

fn done(d: &DownloadItem) -> bool { d.state == "done" }
fn gone(d: &DownloadItem) -> bool { d.missing.as_deref() == Some("gone") }
fn sending(d: &DownloadItem) -> bool { d.copying.as_ref().is_some_and(|c| matches!(c.state.as_str(), "queued" | "running" | "checking")) }

/// How soon a list is worth asking for again, in seconds. None: nothing in it moves by itself.
pub(crate) fn pace(items: &[DownloadItem]) -> Option<f64> {
    items.iter().filter_map(|d| match (d.state.as_str(), &d.copying) {
        ("running" | "incoming", _) => Some(1.0),
        ("queued", _) => Some(if d.waiting.is_some() { 5.0 } else { 1.0 }),
        (_, Some(c)) if sending(d) => Some(if c.waiting.is_some() { 5.0 } else { 1.0 }),
        _ => None,
    }).min_by(f64::total_cmp)
}

/// What went wrong with an answer, in words.
fn refused(r: &Result<Value, String>, otherwise: &str) -> Option<String> {
    match r {
        Ok(v) => v["error"].as_str().or_else(|| v["errors"][0]["error"].as_str()).map(str::to_string),
        Err(_) => Some(otherwise.to_string()),
    }
}

impl State {
    /// Takes core's answer. False: it says nothing new.
    pub(crate) fn downloads_came(&mut self, mut all: AllDownloads) -> bool {
        let here = all.places.iter_mut().find(|p| p.id == "here").map(|p| std::mem::take(&mut p.items)).unwrap_or_default();
        for p in all.places.iter_mut() { for d in p.items.iter_mut() { d.at = Some(p.name.clone()); } }
        if all == self.dl.all && here == self.downloads { return false; }
        self.downloads_free = all.places.iter().find(|p| p.id == "here").map_or(0.0, |p| p.free);
        (self.downloads, self.dl.all) = (here, all);
        true
    }

    /// Asks again while something moves: on this device always, elsewhere only while it is looked at.
    pub(crate) fn follow_downloads(&mut self, now: f64, looked_at: bool, tx: &mut Tx) {
        let mut every = pace(&self.downloads);
        if looked_at {
            let there = self.dl.all.places.iter().map(|p| if p.asking { 1.0 } else { pace(&p.items).map_or(10.0, |p| p.max(2.0)) }).min_by(f64::total_cmp).unwrap_or(10.0);
            every = Some(every.map_or(there, |e| e.min(there)));
        }
        let mut due = every.map(|e| self.downloads_at + e);
        if self.dl.again > 0.0 { due = Some(due.map_or(self.dl.again, |d| d.min(self.dl.again))); }
        let Some(due) = due else { return };
        if now >= due {
            if now >= self.dl.again { self.dl.again = 0.0; }
            self.load_downloads();
            if let Some(e) = every { tx.wake_after(std::time::Duration::from_secs_f64(e)); }
        } else {
            tx.wake_after(std::time::Duration::from_secs_f64(due - now + 0.02));
        }
    }

    /// Whether what a Download button fetches goes to the media server. A torrent always does from a device that can't
    /// fetch those.
    pub(crate) fn saves_to_server(&self, key: &str) -> bool {
        let all = &self.dl.all;
        all.server.is_some() && (all.to == "server" || key.starts_with("tor|") && !all.torrents_here)
    }

    /// The body of a save with where it goes in it, and that place's name.
    pub(crate) fn save_body(&self, mut body: Value, key: &str) -> (String, String) {
        let there = self.saves_to_server(key);
        if there { body["to"] = "server".into(); }
        // Whose it is, for core to say so when it has ended.
        let by = self.asked_by();
        match body["items"].as_array_mut() { Some(all) => for i in all { i["by"] = by.clone(); }, None => body["by"] = by }
        (body.to_string(), if there { self.dl.all.server.clone().unwrap_or_default() } else { self.here_name() })
    }

    /// What became of a save, in words and how it went. `many`: of several at once.
    pub(crate) fn saved(&mut self, r: &Result<Value, String>, place: &str, many: Option<usize>) -> Note {
        self.dl.again = self.clock + 1.5;
        let queued = r.as_ref().ok().and_then(|v| v["queued"].as_u64()).unwrap_or(0) as usize;
        if let Some(e) = refused(r, crate::t!("That download couldn't start.")) {
            let text = if queued > 0 { crate::tf!("manage.queuedSome", "queued" => queued, "place" => place, "error" => e) } else { e };
            return Note { text, tone: Tone::Bad };
        }
        if r.as_ref().is_ok_and(|v| v["sent"] == true) { return Note { text: crate::tf!("manage.queuedCopyTo", "place" => place), tone: Tone::Good }; }
        let text = match many {
            Some(n) => { let n = if queued > 0 { queued } else { n }; crate::tp!("manage.queuedEpisodes", n as u64, "place" => place) }
            None => crate::tf!("manage.queuedOn", "place" => place),
        };
        Note { text, tone: Tone::Good }
    }

    /// What is downloaded where the Download buttons send one.
    pub(crate) fn saves_at(&self, server: bool) -> &[DownloadItem] {
        if server { self.dl.all.places.iter().find(|p| p.id == "server").map_or(&[][..], |p| p.items.as_slice()) } else { &self.downloads }
    }

    fn here_name(&self) -> String {
        match self.dl.all.places.iter().find(|p| p.id == "here").map(|p| (p.kind.as_str(), p.name.as_str())) {
            Some(("tv", _)) => crate::t!("this TV").into(),
            Some(("phone", _)) => crate::t!("this phone").into(),
            Some(("tablet", _)) => crate::t!("this tablet").into(),
            // A server looked at from elsewhere has a name of its own.
            Some((kind, name)) if kind != "desktop" && !name.is_empty() => name.into(),
            _ => if on_tv() { crate::t!("this TV").into() } else if phone_layout() { crate::t!("this phone").into() } else { this_computer(false).into() },
        }
    }

    fn choose_download(&mut self, v: Value) {
        if let Some(to) = v["to"].as_str() { self.dl.all.to = to.into(); }
        if let Some(on) = v["mobile"].as_bool() { self.dl.all.mobile = on; }
        self.set_downloads("here", v);
    }

    fn set_downloads(&mut self, place: &str, v: Value) {
        let folder = v["dir"].is_string();
        net::post_then(&self.handle, &format!("/api/downloads/set{}", at(place)), v.to_string(), move |s, r, tx| {
            match refused(&r, crate::t!("That couldn’t be changed.")) { Some(e) => s.manage.note = Some(e), None if folder => s.dl.looking = None, None => {} }
            s.look_again(tx);
        });
    }

    fn look_again(&mut self, tx: &mut Tx) {
        self.load_downloads();
        self.dl.again = self.clock + 1.5;
        tx.wake_after(std::time::Duration::from_millis(1_520));
    }

    fn download_do(&mut self, place: &str, id: &str, what: &'static str, body: Value) {
        net::post_then(&self.handle, &format!("/api/downloads/{}/{what}{}", crate::enc(id), at(place)), body.to_string(), move |s, r, tx| {
            match refused(&r, crate::t!("That couldn’t be done.")) {
                Some(e) => s.manage.note = Some(e),
                None => if what == "remove" { s.load_library(); s.load_owned(); },
            }
            if let Some((path, _)) = s.sources.clone() { s.fetch_sources(&path, false); }
            s.look_again(tx);
        });
    }

    /// Looks through the folders of `place` for another one.
    fn look_through(&mut self, place: String, path: String) {
        if self.dl.looking.is_none() { self.dl.looking = Some(json!({})); }
        let server = if place == "server" { "&server=1" } else { "" };
        net::get(&self.handle, &format!("/api/manage/folders?path={}{server}", crate::enc(&path)), move |s: &mut State, r: Result<Value, String>, tx| {
            if s.dl.looking.is_none() || s.dl.folder.as_ref() != Some(&place) { return; }
            match refused(&r, crate::t!("That folder didn’t open.")) {
                Some(e) => { s.manage.note = Some(e); if s.dl.looking.as_ref().is_some_and(|v| v["folders"].is_null()) { s.dl.looking = None; } }
                None => { s.dl.looking = r.ok(); if on_tv() || tx.focus_visible() { tx.focus_when_shown("dl-look-use", true); } }
            }
        });
    }

    fn change_folder(&mut self, place: String, _tx: &mut Tx) {
        #[cfg(any(windows, target_os = "macos", feature = "mpv"))]
        if place == "here" {
            let mut o = rune::FileDialogOptions::new().add_to_recent(false).confirm_label(crate::t!("Use this folder"));
            o.title = crate::t!("Where should downloads go?").into();
            return _tx.open_folder(o, move |s: &mut State, r, _| match r {
                Ok(Some(p)) => s.set_downloads("here", json!({ "dir": p.display().to_string() })),
                Ok(None) => {}
                // There's another way to choose one.
                Err(e) => { eprintln!("jasktv: choosing a folder: {e}"); s.look_through("here".into(), String::new()); }
            });
        }
        self.look_through(place, String::new());
    }

    /// The panel closes with nothing left open in it.
    pub(crate) fn close_downloads(&mut self) {
        self.downloads_open = false;
        (self.dl.open, self.dl.asks, self.dl.folder, self.dl.looking) = (None, false, None, None);
    }

    fn press_download(&mut self, place: &str, d: &DownloadItem, what: Do, row: String, tx: &mut Tx) {
        let none = || json!({});
        match what {
            Do::Play => {
                let Some(key) = d.play.clone() else { return };
                let ep = d.season.zip(d.episode).map(|(s, e)| (s as i64, e as i64));
                // It goes on where this film or episode was left, whichever copy that was.
                let start = self.watching.iter().find(|w| d.tmdb.is_some() && w.card.tmdb == d.tmdb && w.card.show == (d.kind == "episode") && w.season.zip(w.episode) == ep).and_then(|w| w.play.as_ref()?.start);
                let show = d.kind == "episode";
                let title = if show { code(d).unwrap_or_default() } else { d.title.clone() };
                self.close_downloads();
                self.play(Playing { media_key: key, title, tmdb: d.tmdb, show, season: ep.map(|e| e.0), episode: ep.map(|e| e.1), subtitle: show.then(|| d.title.clone()), start, ..Default::default() }, vec![]);
                return;
            }
            Do::Title => { self.close_downloads(); self.open_card(card_of(d), tx); return; }
            Do::Folder => { if let Some(path) = &d.path { self.show_in_folder(path, false); } return; }
            Do::Remove if !self.dl.asks && (done(d) && !gone(d) || d.got > 0.0) => {
                (self.dl.open, self.dl.asks) = (Some(format!("{place}/{}", d.id)), true);
                // Never on Delete itself: a second press of the same button mustn't be enough.
                if on_tv() || tx.focus_visible() { tx.focus_when_shown(format!("{row}-keep"), true); }
                return;
            }
            Do::Remove => self.download_do(place, &d.id, "remove", none()),
            Do::Pause => self.download_do(place, &d.id, "pause", none()),
            Do::Resume => self.download_do(place, &d.id, "resume", none()),
            Do::First => self.download_do(place, &d.id, "first", none()),
            Do::Retry => self.download_do(place, &d.id, "retry", none()),
            Do::Copy | Do::Move => self.download_do(place, &d.id, "send", json!({ "move": what == Do::Move })),
            Do::StopSending => self.download_do(place, &d.id, "stop-sending", none()),
        }
        // Its buttons are other ones now. A remote goes back to the row, or to the panel's own button when that goes.
        (self.dl.open, self.dl.asks) = (None, false);
        if on_tv() || tx.focus_visible() { tx.focus_when_shown(if what == Do::Remove && self.downloads_open { "downloads-close".to_string() } else { row }, true); }
    }
}

fn at(place: &str) -> &'static str { if place == "server" { "?at=server" } else { "" } }

fn card_of(d: &DownloadItem) -> Card {
    Card { key: format!("dl-{}", d.id), title: d.title.clone(), poster: d.poster.clone(), tmdb: d.tmdb, show: d.kind == "episode", year: d.year.map(i64::from), ..Default::default() }
}

/// What can be done with `d`, which is at `place`. `server`: there is one to send it to. `folders`: this device can show it
/// in its folder.
fn can(place: &DownloadPlace, d: &DownloadItem, next: bool, server: bool, folders: bool) -> Vec<Do> {
    let title = d.tmdb.map(|_| Do::Title);
    if place.other { return title.into_iter().collect(); }
    let here = place.id == "here";
    let mut out = match d.state.as_str() {
        "running" => vec![Do::Pause],
        "queued" if next => vec![Do::Pause],
        "queued" => vec![Do::First, Do::Pause],
        "paused" => vec![Do::Resume],
        "failed" => vec![Do::Retry],
        "done" if gone(d) => vec![Do::Retry],
        "done" if d.missing.is_none() && d.play.is_some() => vec![Do::Play],
        _ => vec![],
    };
    out.extend(title);
    if done(d) && d.missing.is_none() && here {
        if folders { out.push(Do::Folder); }
        if sending(d) { out.push(Do::StopSending); }
        else if server && d.copying.as_ref().is_none_or(|c| c.state != "done") { out.extend([Do::Copy, Do::Move]); }
    }
    out.push(Do::Remove);
    out
}

/// "S2 E5"
fn code(d: &DownloadItem) -> Option<String> {
    (d.kind == "episode").then(|| match (d.season, d.episode) {
        (Some(se), Some(ep)) => format!("S{se} E{ep}"), (Some(se), None) => format!("S{se}"), (None, Some(ep)) => format!("E{ep}"), _ => crate::t!("Episode").to_owned(),
    })
}

/// "4 min left", or nothing while that can't be told.
fn left(size: f64, got: f64, speed: u64) -> Option<String> {
    if speed == 0 || size <= got { return None; }
    let m = ((size - got) / speed as f64 / 60.0).ceil() as i64;
    Some(match m { 0..=1 => crate::tp!("manage.minutesLeft", 1u64), 2..=59 => crate::tp!("manage.minutesLeft", m as u64), _ if m < 48 * 60 => crate::tf!("manage.hoursLeft", "hours" => m / 60, "minutes" => m % 60), _ => crate::tp!("manage.daysLeft", (m / 1440) as u64) })
}

/// A download's share of its file, 0 if its size isn't known yet. One in many pieces goes by those.
pub(crate) fn download_frac(d: &DownloadItem) -> f32 {
    let share = match d.pieces { Some((n, of)) if of > 0.0 => n / of, _ if d.size > 0.0 => d.got / d.size, _ => 0.0 };
    share.clamp(0.0, 1.0) as f32
}

/// One copy's state in words, with the reason where it waits or failed: core's `error` is the actual why, so it is kept
/// whole (callers wrap it).
pub(crate) fn download_status_text(d: &DownloadItem) -> String {
    let frac = download_frac(d);
    let known = d.size > 0.0 || d.pieces.is_some();
    let of = if d.size > 0.0 && d.got > 0.0 { Some(crate::tf!("manage.of", "got" => bytes_text(d.got), "size" => bytes_text(d.size))) } else if d.size > 0.0 { Some(bytes_text(d.size)) } else { (d.got > 0.0).then(|| bytes_text(d.got)) };
    let all = |parts: Vec<Option<String>>| parts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let speed = |v: u64| (v > 0).then(|| speed_text(v));
    match d.state.as_str() {
        "running" => all(vec![Some(if known { crate::tf!("manage.downloadingPercent", "percent" => format!("{:.0}", frac * 100.0)) } else { crate::t!("Downloading").to_string() }), speed(d.speed), left(d.size, d.got, d.speed), of]),
        "incoming" => all(vec![Some(match d.from.as_deref().filter(|f| !f.is_empty()) { Some(f) => crate::tf!("manage.comingFrom", "from" => f), None => crate::t!("Coming in").to_owned() }), known.then(|| format!("{:.0}%", frac * 100.0)), speed(d.speed), of]),
        "queued" => {
            let says = match d.waiting.as_deref() {
                Some("playing") => crate::t!("Waiting while your playlist’s stream is in use"),
                Some("refused") => crate::t!("Your provider refused it. Trying again soon"),
                Some("network") => crate::t!("Its source can’t be reached. Trying again soon"),
                Some("mobile") => crate::t!("Waiting for Wi-Fi"),
                Some("full") => crate::t!("Not enough space"),
                Some("folder") => crate::t!("Its folder can’t be found. Is its drive connected?"),
                _ => crate::t!("Waiting for its turn"),
            };
            all(vec![Some(says.to_owned()), of])
        }
        "paused" => all(vec![Some(crate::t!("Paused").to_owned()), of]),
        "failed" => all(vec![Some(crate::t!("Download failed").to_owned()), d.error.clone().filter(|e| !e.trim().is_empty()), of]),
        "done" => match (d.missing.as_deref(), &d.copying) {
            (Some("gone"), _) => crate::t!("Its file isn’t there any more").to_owned(),
            (Some(_), _) => crate::t!("Its folder can’t be found. Is its drive connected?").to_owned(),
            (_, Some(c)) => {
                let share = (d.size > 0.0).then(|| format!("{:.0}%", (c.got / d.size * 100.0).clamp(0.0, 100.0)));
                let going = if c.moves { crate::t!("Moving") } else { crate::t!("Copying") };
                match (c.state.as_str(), c.waiting.as_deref()) {
                    ("running", _) => all(vec![Some(crate::tf!("manage.movingTo", "going" => going, "to" => &c.to)), share, speed(c.speed), left(d.size, c.got, c.speed)]),
                    ("checking", _) => crate::tf!("manage.checkingCopy", "to" => &c.to),
                    ("queued", Some("network")) => all(vec![Some(crate::tf!("manage.unreachableSoon", "to" => &c.to)), share]),
                    ("queued", Some("mobile")) => crate::tf!("manage.waitingWifiTo", "to" => &c.to),
                    ("queued", Some("room")) => crate::tf!("manage.noSpaceOn", "to" => &c.to),
                    ("queued", _) => crate::tf!("manage.waitingToGo", "to" => &c.to),
                    ("failed", _) => all(vec![Some(crate::tf!("manage.didntGetTo", "to" => &c.to)), c.error.clone()]),
                    _ => all(vec![of, Some(crate::tf!("manage.alsoOn", "to" => &c.to))]),
                }
            }
            _ => of.unwrap_or_else(|| crate::t!("Downloaded").to_owned()),
        },
        state => state.to_string(),
    }
}

// ---- the line to a home server -------------------------------------------------------------------------------------

use std::sync::atomic::Ordering;

/// Whether the home server is away now: it says it is public, and a device elsewhere may have a line to it.
fn server_away(s: &State) -> bool {
    s.signed_in() && !s.keeps_library() && matches!(&s.server, crate::model::ServerState::Connected(st) if st.public == Some(true))
}

/// No server away and no line shown: nothing to ask of /api/away.
pub(crate) fn away_possible(s: &State) -> bool {
    server_away(s) || s.signed_in() && !s.keeps_library() && !s.dl.away.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
}

/// Whether the last ask is old enough to ask again. Uses the app's clock, which the browser can read.
fn away_due(at: Option<rune::time::Instant>, now: rune::time::Instant) -> bool {
    at.is_none_or(|t| now.saturating_duration_since(t) >= std::time::Duration::from_secs(5))
}

/// Asks core how home is reached while a server is away and something shows the line. False: nothing was asked.
pub(crate) fn watch_away(s: &State) -> bool {
    if !server_away(s) {
        let mut lines = s.dl.away.lock().unwrap_or_else(|e| e.into_inner());
        // Always take the ask flag first: a short-circuit on a shown line left it stuck for the next away session.
        let asking = s.dl.away_asking.swap(false, Ordering::SeqCst);
        let had = !lines.is_empty() || asking;
        let throttled = s.dl.away_at.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        if had || throttled {
            lines.clear();
            *s.dl.away_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
            s.dl.away_gen.fetch_add(1, Ordering::SeqCst);
        }
        return false;
    }
    let now = rune::time::Instant::now();
    let turn = {
        let mut at = s.dl.away_at.lock().unwrap_or_else(|e| e.into_inner());
        if !away_due(*at, now) { return false; }
        if s.dl.away_asking.swap(true, Ordering::SeqCst) { return false; }
        *at = Some(now);
        s.dl.away_gen.fetch_add(1, Ordering::SeqCst) + 1
    };
    net::get(&s.handle, "/api/away", move |s: &mut State, r: Result<Value, String>, tx| away_came(s, turn, r, tx));
    true
}

/// Core's answer to GET /api/away. Only a list is one: anything else drops the line and lets it be asked again.
fn away_came(s: &mut State, turn: u64, r: Result<Value, String>, tx: &mut Tx) {
    if s.dl.away_gen.load(Ordering::SeqCst) != turn { return; }
    s.dl.away_asking.store(false, Ordering::SeqCst);
    let lines = match &r {
        Ok(v) => v["lines"].as_array().map(|all| all.iter().filter_map(|l| serde_json::from_value::<AwayLine>(l.clone()).ok()).collect::<Vec<_>>()),
        Err(_) => None,
    };
    match lines {
        Some(lines) => *s.dl.away.lock().unwrap_or_else(|e| e.into_inner()) = lines,
        None => {
            *s.dl.away.lock().unwrap_or_else(|e| e.into_inner()) = Vec::new();
            *s.dl.away_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }
    let current = s.dl.away.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(p) = s.play.as_mut() {
        if crate::slow_line_check(p, s.sources.as_ref(), &current) { tx.wake_after(std::time::Duration::from_millis(16)); }
    }
    tx.wake_after(std::time::Duration::from_secs(5));
}

pub(crate) fn away_words(line: &AwayLine) -> &'static str {
    if line.straight { crate::t!("Straight to your home") } else { crate::t!("Through a relay") }
}

pub(crate) fn away_icon(line: &AwayLine) -> &'static rune::Icon {
    if line.straight { &icons::HOME } else { &icons::SERVER }
}

/// The line to the home server, or to `device` where it is named. Gone as soon as the server isn't away any more.
pub(crate) fn away_for(s: &State, device: Option<&str>) -> Option<AwayLine> {
    if !away_possible(s) { return None; }
    let lines = s.dl.away.lock().unwrap_or_else(|e| e.into_inner());
    match device {
        Some(d) => lines.iter().find(|l| l.device == d).cloned(),
        None => lines.first().cloned(),
    }
}

/// The one quiet line that says how home is reached, in the same words and with the same icon everywhere.
pub(crate) fn away_el(s: &State, device: Option<&str>, size: f32) -> Option<El> {
    let line = away_for(s, device)?;
    Some(row().key(format!("away-line-{}", device.unwrap_or("home"))).gap(6.0).items_center().min_w(0.0)
        .child(icon(away_icon(&line), size + 2.0).color(c(0x7BD88F)))
        .child(label(away_words(&line), size, 500.0, white(0.7)).wrap().shrink().min_w(0.0)))
}

// ---- where a download goes -----------------------------------------------------------------------------------------

/// This device or the media server, for the Download buttons beside it. Nothing where there is no server.
pub(super) fn goes_to(s: &State, pre: &str) -> Option<El> {
    let server = s.dl.all.server.clone()?;
    let there = s.dl.all.to == "server";
    let here = { let n = s.here_name(); let mut n = n.chars(); n.next().map(|f| f.to_uppercase().chain(n).collect::<String>()).unwrap_or_default() };
    let h = if on_tv() { tv_metrics::SHEET_CHIP_H } else if compact() { TOUCH } else { 32.0 };
    let chip = |to: &'static str, name: String, on: bool| {
        let ink = if on { c(0x111111) } else { c(0xE2E2E2) };
        let i = if to == "server" { &icons::SERVER } else { place_icon(s.dl.all.places.first()) };
        row().key(format!("{pre}-to-{to}")).role("button").label(name.clone()).min_h(h).px(if on_tv() { 11.0 } else { 12.0 }).py(4.0).gap(6.0).radius(h / 2.0).items_center().shrink().min_w(0.0).cursor(Cursor::Pointer)
            .fill(if on { white(0.92) } else { white(0.08) }).hover_fill(if on { Color::WHITE } else { white(0.18) })
            .focusable(true).press_on_return().tv().focus_fill(if on { black(0.10) } else { white(0.16) })
            .on_press(move |s: &mut State| s.choose_download(json!({ "to": to })))
            .child(icon(i, 15.0).color(ink)).child(label(name, if on_tv() { tv_metrics::CAPTION } else { 12.5 }, 600.0, ink).wrap().shrink().min_w(0.0))
    };
    Some(row().key(format!("{pre}-to")).gap(if on_tv() { 7.0 } else { 6.0 }).items_center().flex_wrap().shrink().min_w(0.0)
        .child(label(crate::t!("Download to"), if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 500.0, c(DIM)).wrap().shrink())
        .child(chip("here", here, !there)).child(chip("server", server, there)))
}

fn place_icon(p: Option<&DownloadPlace>) -> &'static rune::Icon {
    match p.map(|p| (p.id.as_str(), p.kind.as_str())) {
        Some(("server", _)) => &icons::SERVER, Some((_, "tv")) => &icons::TV, Some((_, "phone")) => &icons::PHONE, Some((_, "tablet")) => &icons::TABLET, _ => &icons::COMPUTER,
    }
}

// ---- the list ------------------------------------------------------------------------------------------------------

/// Text and button sizes, for the device.
struct Sizes { title: f32, text: f32, small: f32, act: f32, icon: f32 }

fn sizes() -> Sizes {
    if on_tv() { Sizes { title: 12.0, text: tv_metrics::CAPTION, small: tv_metrics::CONTROL_LABEL_SM, act: tv_metrics::DL_ACT_H, icon: 14.5 } }
    else if compact() { Sizes { title: 14.0, text: 12.0, small: 13.0, act: TOUCH, icon: 16.0 } }
    else { Sizes { title: 13.5, text: 12.0, small: 12.0, act: 28.0, icon: 14.0 } }
}

fn act(key: String, i: Option<&'static rune::Icon>, name: impl Into<String>, z: &Sizes, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let name = name.into();
    row().key(key).role("button").label(name.clone()).min_h(z.act).px(12.0).py(4.0).gap(6.0).radius(z.act / 2.0).items_center().shrink().min_w(0.0).cursor(Cursor::Pointer).fill(white(0.09)).hover_fill(white(0.18))
        .focusable(true).press_on_return().tv().focus_fill(white(0.18)).on_press(move |s: &mut State, tx: &mut Tx| press(s, tx))
        .children(i.map(|i| icon(i, z.icon).color(Color::WHITE))).child(label(name, z.small, 600.0, Color::WHITE).wrap().shrink().min_w(0.0))
}

fn named(what: Do, d: &DownloadItem, server: &str) -> (&'static rune::Icon, String) {
    match what {
        Do::Play => (&icons::PLAY, crate::t!("Play").to_owned()),
        Do::Pause => (&icons::PAUSE, crate::t!("Pause").to_owned()),
        Do::Resume => (&icons::DOWNLOAD, crate::t!("Resume").to_owned()),
        Do::First => (&icons::CHEVRON_UP, crate::t!("Move to the top").to_owned()),
        Do::Retry => (&icons::RETRY, String::from(if done(d) { crate::t!("Download again") } else { crate::t!("Try again") })),
        Do::Title => (if d.kind == "episode" { &icons::TV } else { &icons::MOVIE }, String::from(if d.kind == "episode" { crate::t!("Show page") } else { crate::t!("Movie page") })),
        Do::Folder => (&icons::FOLDER, crate::t!("Show in folder").to_owned()),
        Do::Copy => (&icons::SERVER, crate::tf!("manage.copyTo", "server" => server)),
        Do::Move => (&icons::SERVER, crate::tf!("manage.moveTo", "server" => server)),
        Do::StopSending => (&icons::CLOSE, crate::t!("Stop copying").to_owned()),
        Do::Remove if done(d) && !gone(d) => (&icons::TRASH, crate::t!("Delete").to_owned()),
        Do::Remove if d.state == "failed" || done(d) => (&icons::TRASH, crate::t!("Remove").to_owned()),
        Do::Remove => (&icons::STOP, crate::t!("Stop").to_owned()),
    }
}

/// One download: what it is, how it stands, and its buttons while it is open. `pre` sets its keys apart where the list is
/// there twice, `width` is the row's.
pub(super) fn line(s: &State, place: &DownloadPlace, d: &DownloadItem, next: bool, pre: &str, width: f32) -> El {
    let z = sizes();
    let me = format!("{}/{}", place.id, d.id);
    let key = format!("{pre}-{me}");
    let open = s.dl.open.as_deref() == Some(me.as_str());
    let failed = d.state == "failed" || gone(d) || d.copying.as_ref().is_some_and(|c| c.state == "failed");
    let code = code(d);
    // One can come before core has its title.
    let title = [&d.title, &d.label].into_iter().find(|t| !t.trim().is_empty()).cloned().or_else(|| code.clone()).unwrap_or_else(|| crate::t!("Download").to_owned());
    let row_label = title.clone();
    let episode = code.map(|c| match d.episode_title.as_deref().filter(|t| !t.trim().is_empty()) { Some(t) => format!("{c} · {t}"), None => c });
    let about = (!d.label.trim().is_empty() && d.label != title).then(|| d.label.clone());
    let words = [episode, about].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let going = d.copying.as_ref().filter(|c| matches!(c.state.as_str(), "running" | "queued") && d.size > 0.0).map(|c| (c.got / d.size) as f32);
    let bar = if done(d) { going } else { (download_frac(d) > 0.0).then(|| download_frac(d)) };
    let (pw, ph) = if on_tv() { (tv_metrics::DL_POSTER_W, tv_metrics::DL_POSTER_H) } else { (36.0, 54.0) };
    let text = col().grow(1.0).shrink().min_w(0.0).gap(2.0)
        .child(label(title, z.title, 600.0, c(INK)).wrap().min_w(0.0))
        .children((!words.is_empty()).then(|| label(words, z.text, 400.0, c(DIM)).wrap().min_w(0.0)))
        .child(label(download_status_text(d), z.text, 500.0, if failed { c(0xFF9A8A) } else { c(0xDADADA) }).wrap().min_w(0.0))
        .children(bar.map(|f| download_bar(f, (width - pw - z.act - 50.0).max(80.0), if failed { c(0xFF9A8A) } else { Color::WHITE })));
    let doable = can(place, d, next, s.dl.all.server.is_some() && place.id == "here", cfg!(any(windows, target_os = "macos", feature = "mpv")));
    let server = s.dl.all.server.clone().unwrap_or_default();
    // The button wanted most is there without opening the row.
    let quick = doable.first().copied().filter(|w| !matches!(w, Do::Title | Do::Remove | Do::First)).or_else(|| doable.contains(&Do::Pause).then_some(Do::Pause)).map(|w| {
        let (i, name) = named(w, d, &server);
        let (d, id, row_key) = (d.clone(), place.id.clone(), key.clone());
        el().key(format!("{key}-quick")).size(z.act.max(32.0), z.act.max(32.0)).radius(z.act.max(32.0) / 2.0).center().shrink().cursor(Cursor::Pointer).fill(white(0.09)).hover_fill(white(0.2))
            .label(name.clone()).help(name).focusable(true).press_on_return().tv().focus_fill(white(0.18))
            .on_press(move |s: &mut State, tx: &mut Tx| s.press_download(&id, &d, w, row_key.clone(), tx)).child(icon(i, z.icon).color(Color::WHITE))
    });
    let mut out = col().key(format!("{key}-box")).w_full().radius(12.0).fill(white(if open { 0.09 } else { 0.05 })).border(1.0, white(if open { 0.16 } else { 0.08 })).gap(0.0);
    let toggle = me.clone();
    out = out.child(row().key(key.clone()).role("button").label(row_label).w_full().px(10.0).py(8.0).gap(10.0).radius(12.0).items_center().cursor(Cursor::Pointer).hover_fill(white(0.05))
        .focusable(true).press_on_return().tv().tv_inner_ring().focus_fill(white(0.08))
        .on_press(move |s: &mut State| { s.dl.asks = false; s.dl.open = if s.dl.open.as_deref() == Some(toggle.as_str()) { None } else { Some(toggle.clone()) }; })
        .child(art(s, d.poster.as_deref(), "w92", el().w(pw).h(ph).radius(6.0).clip_rounded(6.0).fill(c(0x282522)).shrink()))
        .child(text).children(quick));
    if !open { return out; }
    let acts = row().w_full().flex_wrap().gap(if on_tv() { 8.0 } else { 7.0 }).px(10.0).pb(10.0).pt(4.0).items_center();
    if s.dl.asks {
        let name = if place.id == "here" { s.here_name() } else { place.name.clone() };
        let ask = if done(d) { crate::tf!("manage.deleteFrom", "name" => &name) } else { crate::tf!("manage.stopDeleteFrom", "name" => &name) };
        let (yes, id, row_key) = (d.clone(), place.id.clone(), key.clone());
        return out.child(acts.child(label(ask, z.small, 500.0, c(INK)).wrap().w_full())
            .child(act(format!("{key}-keep"), None, crate::t!("Cancel"), &z, |s, _| s.dl.asks = false))
            .child(act(format!("{key}-delete"), Some(&icons::TRASH), crate::t!("Delete"), &z, move |s, tx| s.press_download(&id, &yes, Do::Remove, row_key.clone(), tx))));
    }
    // Where it is, for whoever looks for the file itself.
    let path = d.path.as_ref().filter(|_| done(d) && !on_tv()).map(|p| label(p.clone(), 11.0, 400.0, white(0.45)).wrap().w_full());
    out.child(acts.children(path).children(doable.into_iter().map(|w| {
        let (i, name) = named(w, d, &server);
        let (d, id, row_key) = (d.clone(), place.id.clone(), key.clone());
        act(format!("{key}-{w:?}"), Some(i), name, &z, move |s, tx| s.press_download(&id, &d, w, row_key.clone(), tx))
    })))
}

/// The rows of a place that show, and how many don't.
fn rows(s: &State, p: &DownloadPlace, pre: &str, width: f32) -> (Vec<El>, usize) {
    let items: &[DownloadItem] = if p.id == "here" { &s.downloads } else { &p.items };
    let next = items.iter().position(|d| d.state == "queued");
    let out: Vec<El> = items.iter().enumerate().take(most()).map(|(n, d)| line(s, p, d, Some(n) == next, pre, width)).collect();
    (out, items.len().saturating_sub(most()) + p.more)
}

/// This device's that aren't finished, for the Library page.
pub(super) fn unfinished(s: &State, width: f32) -> Vec<El> {
    let Some(p) = s.dl.all.places.iter().find(|p| p.id == "here") else { return vec![] };
    let next = s.downloads.iter().position(|d| d.state == "queued");
    s.downloads.iter().enumerate().filter(|(_, d)| !done(d) || gone(d) || sending(d)).take(most()).map(|(n, d)| line(s, p, d, Some(n) == next, "lib-dl", width)).collect()
}

/// A place's folder and what can be changed about it.
fn folder(s: &State, p: &DownloadPlace, z: &Sizes) -> El {
    let mut out = col().key(format!("dl-folder-{}", p.id)).w_full().gap(8.0).px(10.0).py(10.0).radius(12.0).fill(white(0.05));
    if let Some(v) = &s.dl.looking {
        let (path, up) = (v["path"].as_str().unwrap_or("").to_string(), v["up"].as_str().map(str::to_string));
        let step = |key: String, name: String, to: String| { let id = p.id.clone(); act(key, Some(&icons::FOLDER), name, z, move |s, _| s.look_through(id.clone(), to.clone())) };
        out = out.child(label(if path.is_empty() { crate::t!("Choose a folder").to_string() } else { path.clone() }, z.small, 500.0, c(INK)).wrap());
        let (use_id, use_path) = (p.id.clone(), path.clone());
        let mut top = row().w_full().flex_wrap().gap(8.0);
        // The one a remote lands on.
        if path.is_empty() { top = top.child(act("dl-look-use".into(), None, crate::t!("Cancel"), z, |s, _| s.dl.looking = None)); }
        else {
            top = top.child(act("dl-look-use".into(), Some(&icons::CHECK), crate::t!("Use this folder"), z, move |s, _| s.set_downloads(&use_id, json!({ "dir": use_path }))))
                .child(step("dl-look-up".into(), crate::t!("Up").into(), up.unwrap_or_default()))
                .child(act("dl-look-cancel".into(), None, crate::t!("Cancel"), z, |s, _| s.dl.looking = None));
        }
        let inside = v["folders"].as_array().into_iter().flatten().enumerate().map(|(n, f)| step(format!("dl-look-{n}"), f["name"].as_str().unwrap_or("").into(), f["path"].as_str().unwrap_or("").into()));
        return out.child(top).child(row().w_full().flex_wrap().gap(7.0).children(inside));
    }
    if p.storages.is_empty() { out = out.child(label(p.folder.clone(), z.text, 400.0, c(DIM)).wrap()); }
    let mut acts = row().w_full().flex_wrap().gap(8.0);
    let here = p.id == "here";
    // A phone has its own storage and its card, and no other folders for an app.
    for (n, st) in p.storages.iter().enumerate() {
        let on = st.path == p.folder || st.path.is_empty() && p.own_folder;
        let path = st.path.clone();
        acts = acts.child(act(format!("dl-storage-{n}"), on.then_some(&icons::CHECK), st.name.clone(), z, move |s, _| s.set_downloads("here", json!({ "dir": path }))));
    }
    if here && cfg!(any(windows, target_os = "macos", feature = "mpv")) {
        let path = p.folder.clone();
        acts = acts.child(act("dl-folder-open".into(), Some(&icons::FOLDER), crate::t!("Open"), z, move |s, _| s.show_in_folder(&path, true)));
    }
    if !here || !cfg!(any(target_os = "android", target_arch = "wasm32")) {
        let id = p.id.clone();
        acts = acts.child(act(format!("dl-folder-change-{}", p.id), Some(&icons::PENCIL), crate::t!("Change"), z, move |s, tx| s.change_folder(id.clone(), tx)));
        if !p.own_folder {
            let id = p.id.clone();
            acts = acts.child(act(format!("dl-folder-own-{}", p.id), None, crate::t!("Use zedTV’s own folder"), z, move |s, _| s.set_downloads(&id, json!({ "dir": "" }))));
        }
    }
    out = out.child(acts);
    if here && matches!(p.kind.as_str(), "phone" | "tablet") {
        let on = s.dl.all.mobile;
        out = out.child(row().w_full().items_center().gap(10.0).child(label(crate::t!("Use mobile data"), z.small, 500.0, c(INK)).wrap().grow(1.0).shrink().min_w(0.0))
            .child(toggle("dl-mobile", crate::t!("Use mobile data"), on, |s, _| { let on = !s.dl.all.mobile; s.choose_download(json!({ "mobile": on })); })));
    }
    out
}

fn head(s: &State, p: &DownloadPlace, z: &Sizes) -> El {
    let room = [(p.used > 0.0).then(|| crate::tf!("manage.used", "used" => bytes_text(p.used))), (p.free > 0.0).then(|| crate::tf!("manage.free", "free" => bytes_text(p.free)))].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let mut sub = if p.away { crate::t!("Can’t be reached").to_string() } else if p.asking { crate::t!("Asking…").to_string() } else { room };
    if p.id == "server" { if let Some(l) = away_for(s, None) { if !sub.is_empty() { sub.push_str(" · "); } sub.push_str(away_words(&l)); } }
    let mut out = row().w_full().items_center().gap(9.0).pt(4.0)
        .child(icon(place_icon(Some(p)), if on_tv() { 16.0 } else { 17.0 }).color(c(INK)))
        .child(col().grow(1.0).shrink().min_w(0.0).gap(1.0).child(label(p.name.clone(), z.title, 650.0, c(INK)).wrap().min_w(0.0)).children((!sub.is_empty()).then(|| label(sub, z.text, 400.0, c(DIM)).wrap().min_w(0.0))));
    if !p.other && !p.folder.is_empty() {
        let id = p.id.clone();
        out = out.child(act(format!("dl-folder-of-{}", p.id), Some(&icons::FOLDER), crate::t!("Folder"), z, move |s, _| { s.dl.looking = None; s.dl.folder = if s.dl.folder.as_ref() == Some(&id) { None } else { Some(id.clone()) }; }));
    }
    out
}

/// The panel under the header's Downloads button, on every device.
pub(super) fn panel(s: &State, width: f32, height: f32) -> El {
    watch_away(s);
    let z = sizes();
    let phone = compact() && !on_tv();
    let wide = width - if phone { 28.0 } else { 24.0 };
    // Under the header and over the bottom edge, whatever the window's height.
    let tall = (height - if on_tv() { 215.0 } else { 260.0 }).clamp(120.0, if on_tv() { tv_metrics::DL_LIST_MAX_H } else { 640.0 });
    let mut list = col().key("downloads-list").w_full().min_h(0.0).shrink().max_h(tall).gap(if on_tv() { 7.0 } else { 8.0 }).px(if on_tv() { 4.0 } else { 0.0 }).py(if on_tv() { 4.0 } else { 0.0 }).scroll(ScrollSpec::default()).scroll_edge_fade(12.0);
    for p in &s.dl.all.places {
        list = list.child(head(s, p, &z));
        if s.dl.folder.as_ref() == Some(&p.id) { list = list.child(folder(s, p, &z)); }
        let (rows, more) = rows(s, p, "dl", wide);
        if rows.is_empty() && !p.away && !p.asking { list = list.child(label(crate::t!("Nothing downloaded"), z.text, 400.0, c(DIM)).wrap().pl(26.0)); }
        list = list.children(rows).children((more > 0).then(|| label(crate::tp!("manage.moreItems", more as u64), z.text, 400.0, c(DIM)).pl(26.0)));
    }
    let close = if on_tv() { tv_metrics::DL_CLOSE } else if phone { TOUCH } else { 32.0 };
    glass_menu(col().key("downloads-popover").anchored_fit("nav-downloads", Side::Bottom, Align::End, 10.0).anchored_margin(12.0).w(width)
        .min_h(0.0).shrink().padding(if phone { 14.0 } else { 12.0 }).gap(10.0).radius(if phone { 22.0 } else { 18.0 }), 32.0, 0.55)
        .role("dialog").label(crate::t!("Downloads")).modal(true, State::close_downloads)
        // Without this a press on the panel's own ground would fall through to what closes it.
        .on_background_press(|_: &mut State| {}).directional_focus()
        .child(row().key("downloads-head").w_full().items_center().gap(10.0)
            .child(label(crate::t!("Downloads"), if on_tv() { 13.5 } else { 16.0 }, 700.0, Color::WHITE).wrap().grow(1.0).shrink().min_w(0.0))
            .child(el().key("downloads-close").role("button").size(close, close).radius(close / 2.0).center().fill(white(0.07)).hover_fill(white(0.16)).label(crate::t!("Close Downloads")).help(crate::t!("Close")).cursor(Cursor::Pointer)
                .focusable(true).press_on_return().tv().focus_fill(white(0.18)).autofocus().on_press(State::close_downloads).child(icon(&icons::CLOSE, 15.0).color(Color::WHITE))))
        .children(goes_to(s, "dl")).child(list)
}

/// Made-up downloads, for tests and to look at the panel (`JASKTV_START=downloads`).
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) fn sample(s: &mut State) {
    let of = |id: &str, title: &str, state: &str, more: Value| {
        let mut v = json!({ "id": id, "title": title, "state": state, "kind": "movie", "tmdb": 1, "size": 8.0e9, "label": "1080p" });
        for (k, x) in more.as_object().into_iter().flatten() { v[k] = x.clone(); }
        v
    };
    let all = json!({ "to": "here", "server": "DESKTOP", "torrents_here": false, "mobile": false, "places": [
        { "id": "here", "name": "Phone", "kind": "phone", "folder": "/library", "own_folder": true, "used": 9.0e9, "free": 4.0e10, "items": [
            of("a1", "Dune: Part Two", "running", json!({ "got": 2.0e9, "speed": 12_000_000, "label": "My playlist · 4K" })),
            of("a2", "Foundation", "queued", json!({ "kind": "episode", "season": 1, "episode": 2, "waiting": "playing" })),
            of("a3", "Foundation", "queued", json!({ "kind": "episode", "season": 1, "episode": 3 })),
            of("a4", "Heat", "failed", json!({ "error": "The link has expired." })),
            of("a5", "Alien", "done", json!({ "got": 8.0e9, "play": "own:1", "path": "/library/Movies/Alien (1979)/Alien (1979).mkv" })),
        ] },
        { "id": "server", "name": "DESKTOP", "kind": "desktop", "folder": "D:\\Films", "own_folder": false, "used": 9.0e11, "free": 2.0e11, "items": [of("b1", "Ronin", "incoming", json!({ "got": 1.0e9, "from": "Phone" }))] },
        { "id": "tv1", "name": "Living room TV", "kind": "tv", "other": true, "items": [of("c1", "Tenet", "done", json!({}))] },
    ] });
    if let Ok(all) = serde_json::from_value(all) { s.downloads_came(all); }
    s.downloads_open = true;
}

#[cfg(test)]
pub(crate) mod testkit {
    use super::*;
    use rune::{App, AppSpec, Runtime};

    pub(crate) const LOCALES: [crate::i18n::LanguagePref; 5] = [
        crate::i18n::LanguagePref::En, crate::i18n::LanguagePref::Es, crate::i18n::LanguagePref::Fr,
        crate::i18n::LanguagePref::De, crate::i18n::LanguagePref::PtBr,
    ];

    pub(crate) fn sized() -> (f32, f32) {
        if on_tv() { (960.0, 540.0) } else if forced_phone() { (412.0, 915.0) } else { (1440.0, 900.0) }
    }

    /// Runs `f` once for each of the five languages, holding the shared locale lock and restoring English after.
    pub(crate) fn each_locale(mut f: impl FnMut(crate::i18n::LanguagePref)) {
        let _locale = crate::i18n::lock_locale();
        let _labels = rune::labels::test_lock();
        struct English;
        impl Drop for English { fn drop(&mut self) { crate::i18n::install(crate::i18n::LanguagePref::En); } }
        let _english = English;
        for pref in LOCALES {
            crate::i18n::install(pref);
            f(pref);
        }
    }

    fn layout() {
        let compact = forced_phone();
        let tv = on_tv();
        let start = if tv || compact { 0.0 } else { 232.0 };
        crate::ui::set_chrome(crate::ui::Chrome {
            start,
            header: if tv { 60.0 } else if compact { 64.0 } else { 86.0 },
            page_top: if tv || compact { 60.0 } else { 0.0 },
            foot: if compact { 80.0 } else { 0.0 },
            compact, tv, unit: 1.0, bars: [0.0; 2], edge: 12.0,
        });
    }

    pub(crate) fn view_of(size: (f32, f32), fill: impl FnOnce(&mut State), view: fn(&State, &mut rune::Cx<State>) -> El) -> Runtime<State> {
        layout();
        let app = App::new(AppSpec::without_init("t", size, view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        fill(&mut s);
        let mut rt = Runtime::new(s, view, size, rune::Env::new(true, 1.0));
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        rt
    }

    pub(crate) fn view(fill: impl FnOnce(&mut State), view: fn(&State, &mut rune::Cx<State>) -> El) -> Runtime<State> {
        view_of(sized(), fill, view)
    }

    pub(crate) fn unnamed(rt: &Runtime<State>) -> Vec<String> {
        rt.a11y_audit().into_iter().filter(|i| i.rule == rune::A11yAuditRule::UnnamedControl).map(|i| format!("{:?} {}: {}", i.key, i.role, i.detail)).collect()
    }

    pub(crate) fn overflow(rt: &Runtime<State>) -> Vec<String> {
        rt.overflow_warnings().into_iter().map(|w| w.message).collect()
    }

    /// Wrapped text cut off by its own stretched box or by a non-scrolling parent: a fixed-height row clipping it.
    pub(crate) fn clipped(rt: &Runtime<State>) -> Vec<String> {
        let all = rt.elements();
        let mut out = Vec::new();
        for e in &all {
            if e.text.is_none() || e.truncate { continue; }
            if let Some([w, h]) = e.text_size {
                if w > e.rect[2] + 1.0 || h > e.rect[3] + 1.0 {
                    out.push(format!("{} text {w:.1}x{h:.1} in {:.1}x{:.1}", e.path, e.rect[2], e.rect[3]));
                    continue;
                }
            }
            let Some(p) = e.parent.and_then(|i| all.get(i)) else { continue };
            if p.scroll_axes[0] || p.scroll_axes[1] { continue; }
            if e.rect[0] < p.rect[0] - 1.0 || e.rect[1] < p.rect[1] - 1.0
                || e.rect[0] + e.rect[2] > p.rect[0] + p.rect[2] + 1.0 || e.rect[1] + e.rect[3] > p.rect[1] + p.rect[3] + 1.0 {
                out.push(format!("{} cut by {}", e.path, p.path));
            }
        }
        out
    }

    pub(crate) fn says(rt: &Runtime<State>, needle: &str) -> bool {
        rt.elements().iter().any(|e| [e.text.as_deref(), e.label.as_deref(), e.accessible_name.as_deref(), Some(e.path.as_str())].into_iter().flatten().any(|t| t.contains(needle)))
    }

    /// The catalogue's word for `pref`, where `forms` is English, Spanish, French, German, Portuguese.
    pub(crate) fn in_language(pref: crate::i18n::LanguagePref, forms: &[&'static str; 5]) -> &'static str {
        forms[LOCALES.iter().position(|p| *p == pref).expect("a known locale")]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec};

    fn runtime(fill: impl FnOnce(&mut State)) -> rune::Runtime<State> {
        // The Devices sheet hangs off the Devices button, drawn only when linked; without it the anchored panel is suppressed.
        #[cfg(linked)]
        crate::devices::pretend();
        let size = if on_tv() { (960.0, 540.0) } else if forced_phone() { (412.0, 900.0) } else { (1440.0, 900.0) };
        let app = App::new(AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.account = Some(crate::Account { account: "signed_in".into(), ..Default::default() });
        fill(&mut s);
        let mut rt = rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        rt
    }

    fn item(state: &str, more: impl FnOnce(&mut DownloadItem)) -> DownloadItem {
        let mut d = DownloadItem { id: "x".into(), state: state.into(), kind: "movie".into(), tmdb: Some(1), size: 1000.0, ..Default::default() };
        more(&mut d);
        d
    }

    #[test]
    fn each_state_has_its_buttons() {
        let here = DownloadPlace { id: "here".into(), ..Default::default() };
        let server = DownloadPlace { id: "server".into(), ..Default::default() };
        let other = DownloadPlace { id: "tv".into(), other: true, ..Default::default() };
        let kept = item("done", |d| d.play = Some("own:1".into()));
        assert_eq!(can(&here, &item("running", |_| {}), false, true, true), [Do::Pause, Do::Title, Do::Remove]);
        assert_eq!(can(&here, &item("queued", |_| {}), false, true, true), [Do::First, Do::Pause, Do::Title, Do::Remove]);
        assert!(!can(&here, &item("queued", |_| {}), true, true, true).contains(&Do::First), "it is the next already");
        assert_eq!(can(&here, &kept, false, true, true), [Do::Play, Do::Title, Do::Folder, Do::Copy, Do::Move, Do::Remove]);
        assert_eq!(can(&here, &kept, false, false, false), [Do::Play, Do::Title, Do::Remove], "no server: nowhere to send it");
        assert_eq!(can(&server, &kept, false, true, false), [Do::Play, Do::Title, Do::Remove]);
        assert_eq!(can(&other, &kept, false, true, true), [Do::Title], "another device's are only looked at");
        let lost = item("done", |d| d.missing = Some("gone".into()));
        assert_eq!(can(&here, &lost, false, true, true), [Do::Retry, Do::Title, Do::Remove]);
        let going = item("done", |d| d.copying = Some(Copying { state: "running".into(), ..Default::default() }));
        assert!(can(&here, &going, false, true, false).contains(&Do::StopSending) && !can(&here, &going, false, true, false).contains(&Do::Move));
    }

    #[test]
    fn a_row_says_how_it_stands() {
        let _locale = crate::i18n::lock_locale();
        assert_eq!(download_status_text(&item("running", |d| (d.size, d.got, d.speed) = (4.0e9, 1.0e9, 10_000_000))), "Downloading 25% · 10.0 MB/s · 5 min left · 1.0 GB of 4.0 GB");
        assert_eq!(download_status_text(&item("running", |d| (d.size, d.pieces) = (0.0, Some((3.0, 4.0))))), "Downloading 75%");
        assert_eq!(download_status_text(&item("queued", |d| (d.size, d.waiting) = (0.0, Some("mobile".into())))), "Waiting for Wi-Fi");
        assert_eq!(download_status_text(&item("done", |d| (d.size, d.got, d.copying) = (4.0e9, 4.0e9, Some(Copying { state: "running".into(), to: "DESKTOP".into(), moves: true, got: 1.0e9, ..Default::default() })))), "Moving to DESKTOP · 25%");
        assert!(download_status_text(&item("done", |d| d.missing = Some("gone".into()))).contains("any more"));
        assert_eq!([left(1.0, 1.0, 5), left(9.0, 1.0, 0)], [None, None]);
    }

    #[test]
    fn a_list_is_asked_for_only_while_something_in_it_moves() {
        assert_eq!(pace(&[item("done", |_| {}), item("failed", |_| {}), item("paused", |_| {})]), None);
        assert_eq!(pace(&[item("queued", |d| d.waiting = Some("mobile".into()))]), Some(5.0));
        assert_eq!(pace(&[item("queued", |d| d.waiting = Some("mobile".into())), item("running", |_| {})]), Some(1.0));
        assert_eq!(pace(&[item("done", |d| d.copying = Some(Copying { state: "running".into(), ..Default::default() }))]), Some(1.0));
    }

    /// Where a download goes: as chosen, but a torrent only where one can be fetched, and only here without a server.
    #[test]
    fn a_download_goes_where_it_was_chosen_to() {
        let _locale = crate::i18n::lock_locale();
        let mut rt = runtime(sample);
        let s = &mut rt.state;
        assert!(!s.saves_to_server("movie|p|1") && s.saves_to_server("tor|abc"));
        assert_eq!(s.save_body(json!({ "key": "movie|p|1" }), "movie|p|1").1, "this phone");
        s.dl.all.to = "server".into();
        let (body, place) = s.save_body(json!({ "key": "movie|p|1" }), "movie|p|1");
        assert!(body.contains(r#""to":"server""#) && place == "DESKTOP");
        s.dl.all.server = None;
        assert!(!s.saves_to_server("movie|p|1") && !s.saves_to_server("tor|abc"));
        let failed = s.saved(&Ok(json!({ "error": "No room." })), "DESKTOP", None);
        assert_eq!((failed.text.as_str(), failed.tone), ("No room.", Tone::Bad));
        let queued = s.saved(&Ok(json!({ "ok": true, "queued": 3 })), "DESKTOP", Some(4));
        assert_eq!((queued.text.as_str(), queued.tone), ("Queued 3 episodes on DESKTOP", Tone::Good));
    }

    #[test]
    fn the_same_answer_again_changes_nothing() {
        let mut rt = runtime(sample);
        let mut again = rt.state.dl.all.clone();
        again.places[0].items = rt.state.downloads.clone();
        assert!(!rt.state.downloads_came(again.clone()));
        again.places[0].items[0].got += 1.0;
        assert!(rt.state.downloads_came(again));
    }

    /// The panel has every place, a row opens to its buttons, and deleting asks first.
    #[test]
    fn the_panel_lists_every_place_and_asks_before_it_deletes() {
        let mut rt = runtime(sample);
        for k in ["downloads-popover", "dl-to-here", "dl-to-server", "dl-folder-of-here", "dl-here/a1", "dl-here/a1-quick"] { assert!(rt.presented(k).is_some(), "{k}"); }
        let panel = rt.presented("downloads-popover").unwrap().0;
        let row = rt.presented("dl-here/a1").unwrap().0;
        assert!(row[0] >= panel[0] && row[0] + row[2] <= panel[0] + panel[2] + 0.5, "{row:?} in {panel:?}");
        assert!(rt.presented("dl-here/a1-Pause").is_none());
        rt.update(|s, _| s.dl.open = Some("here/a1".into()));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert!(["dl-here/a1-Pause", "dl-here/a1-Remove"].iter().all(|k| rt.presented(k).is_some()));
        rt.update(|s, tx| { let d = s.downloads[0].clone(); s.press_download("here", &d, Do::Remove, "dl-here/a1".into(), tx); });
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("dl-here/a1-delete").is_some() && rt.presented("dl-here/a1-Pause").is_none());
        rt.update(|s, _| s.close_downloads());
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("downloads-popover").is_none() && rt.state.dl.open.is_none());
    }
    fn away_state(s: &mut State, straight: bool) {
        s.prefs.server_base = "http://home.invalid".into();
        s.server = crate::model::ServerState::Connected(crate::model::ServerStatus { name: "DESKTOP".into(), reachable: true, public: Some(true), ..Default::default() });
        *s.dl.away.lock().unwrap_or_else(|e| e.into_inner()) = vec![AwayLine { device: "home".into(), straight, ms: Some(42.0), bps: Some(2_000_000.0) }];
        if let Ok(mut at) = s.dl.away_at.lock() { *at = Some(rune::time::Instant::now()); }
    }

    fn says(rt: &rune::Runtime<State>, words: &str) -> bool { rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains(words))) }

    /// The line is drawn on the home server's Devices row and in the Downloads panel's subtitle, on every layout.
    #[test]
    fn the_line_to_home_is_shown_the_same_way() {
        let _locale = crate::i18n::lock_locale();
        let mut rt = runtime(|s| { away_state(s, false); s.devices.open = true; });
        assert!(rt.presented("away-line-home").is_some(), "the home server's row carries the line");
        assert_eq!(rt.elements().iter().filter(|e| e.text.as_deref() == Some("Through a relay")).count(), 1, "said once on the row");
        rt.update(|s, _| s.dl.away.lock().unwrap_or_else(|e| e.into_inner())[0].straight = true);
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("away-line-home").is_some() && says(&rt, "Straight to your home"));
        assert!(!says(&rt, "Through a relay"));

        let rt = runtime(|s| { sample(s); away_state(s, false); });
        assert!(rt.presented("downloads-popover").is_some());
        assert!(says(&rt, "Through a relay"), "the Downloads panel's home-server place says how home is reached");
    }

    /// With no home server away, /api/away is not asked for, and a line from before is no longer shown.
    #[test]
    fn no_home_server_away_asks_nothing_of_the_line() {
        let _locale = crate::i18n::lock_locale();
        let mut rt = runtime(sample);
        assert!(!away_possible(&rt.state));
        assert!(!watch_away(&rt.state));
        rt.update(|s, _| {
            away_state(s, false);
            s.server = crate::model::ServerState::Connected(crate::model::ServerStatus { name: "DESKTOP".into(), reachable: true, public: Some(false), ..Default::default() });
        });
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        assert!(away_for(&rt.state, None).is_none(), "coming home hides the line");
        assert!(!says(&rt, "Through a relay"));
        // A server that refuses this device at home is not away: nothing is asked of the line.
        rt.update(|s, _| {
            s.server = crate::model::ServerState::Refused("DESKTOP".into());
            if let Ok(mut at) = s.dl.away_at.lock() { *at = None; }
        });
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        assert!(!away_possible(&rt.state) && !watch_away(&rt.state), "Refused at home asks nothing");
        assert!(rt.state.dl.away_at.lock().unwrap_or_else(|e| e.into_inner()).is_none());
    }

    /// A failed or non-list answer drops the line, and an older generation's answer cannot bring it back.
    #[test]
    fn a_failed_away_answer_hides_the_line_and_a_stale_one_cannot_return() {
        let _locale = crate::i18n::lock_locale();
        let cases: [Result<Value, String>; 2] = [Err("no answer".to_string()), Ok(json!({ "error": "no" }))];
        for bad in cases {
            let mut rt = runtime(sample);
            rt.update(|s, _| away_state(s, false));
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            assert!(says(&rt, "Through a relay"), "the line was shown");
            let turn = rt.state.dl.away_gen.load(std::sync::atomic::Ordering::SeqCst);
            let answer = bad.clone();
            rt.update(move |s, tx| away_came(s, turn, answer, tx));
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            assert!(away_for(&rt.state, None).is_none(), "a failed answer clears the line: {bad:?}");
            assert!(!says(&rt, "Through a relay"));
            // A late answer from the old generation is ignored while a newer ask is in flight.
            let now_gen = rt.state.dl.away_gen.load(std::sync::atomic::Ordering::SeqCst);
            assert!(now_gen > turn, "a new ask makes the old generation stale");
            rt.update(move |s, tx| away_came(s, turn, Ok(json!({ "lines": [{ "device": "home", "straight": false, "ms": 42.0 }] })), tx));
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            assert!(away_for(&rt.state, None).is_none(), "a stale answer writes nothing");
        }
    }

    /// Coming home while a line refresh is in flight clears the ask, so the next away session can ask again.
    #[test]
    fn a_line_refresh_in_flight_when_coming_home_does_not_block_the_next_ask() {
        let mut rt = runtime(sample);
        rt.update(|s, _| {
            away_state(s, false);
            s.server = crate::model::ServerState::Connected(crate::model::ServerStatus { name: "DESKTOP".into(), reachable: true, public: Some(false), ..Default::default() });
            s.dl.away_asking.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let before = rt.state.dl.away_gen.load(std::sync::atomic::Ordering::SeqCst);
        rt.update(|s, _| assert!(!watch_away(s)));
        assert!(away_for(&rt.state, None).is_none(), "coming home hides the old line");
        assert!(!rt.state.dl.away_asking.load(std::sync::atomic::Ordering::SeqCst), "the in-flight ask flag is cleared even while a line was shown");
        assert!(rt.state.dl.away_gen.load(std::sync::atomic::Ordering::SeqCst) > before, "the old answer is stale");
        rt.update(|s, _| {
            s.server = crate::model::ServerState::Connected(crate::model::ServerStatus { name: "DESKTOP".into(), reachable: true, public: Some(true), ..Default::default() });
            *s.dl.away_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
        });
        rt.update(|s, _| assert!(watch_away(s), "the next away session asks /api/away again"));
    }

    /// The line is asked for again after five seconds, timed by the app's clock that the browser can also read.
    #[test]
    fn the_line_is_asked_again_after_five_seconds_on_the_apps_clock() {
        let now = rune::time::Instant::now();
        assert!(away_due(None, now), "never asked");
        assert!(!away_due(Some(now), now), "just asked");
        assert!(!away_due(Some(now - std::time::Duration::from_secs(4)), now), "four seconds on");
        assert!(away_due(Some(now - std::time::Duration::from_secs(5)), now), "five seconds on");
        let rt = runtime(|s| away_state(s, false));
        let at: rune::time::Instant = (*rt.state.dl.away_at.lock().unwrap()).expect("away_state stamped the line's clock");
        assert!(!away_due(Some(at), rune::time::Instant::now()), "the stamp keeps the next drawing from asking");
    }

}

#[cfg(test)]
mod i18n_tests {
    use super::*;
    use crate::ui::downloads::testkit;

    fn panel_view(s: &State, _: &mut rune::Cx<State>) -> El {
        let (w, h) = testkit::sized();
        let width = if on_tv() { tv_metrics::DOWNLOADS_W } else if forced_phone() { (w - 24.0).clamp(260.0, 460.0) } else { 460.0 };
        el().w_full().h_full().fill(c(CANVAS)).child(el().key("nav-downloads").absolute(20.0, 20.0).size(44.0, 44.0))
            .child(panel(s, width, h))
    }

    fn show_sources_view(s: &State, _: &mut rune::Cx<State>) -> El {
        let open = s.open.last().expect("an open show");
        let (w, h) = testkit::sized();
        el().w_full().h_full().fill(c(CANVAS)).child(crate::ui::show_sources_dialog(s, open, w, h, 0.0))
    }

    fn open_show(s: &mut State, season_note: Option<Note>, quick_note: Option<Note>) {
        let card = crate::model::Card { key: "show:1".into(), title: "Show".into(), show: true, tmdb: Some(1), ..Default::default() };
        s.open = vec![crate::Open { card, page: None, season: 1, downloaded_only: false, guide: Vec::new(), late: false, sources: None, person: None }];
        s.show_sources_open = true;
        s.show_season_download_open = season_note.is_some();
        s.show_season_note = season_note;
        s.show_quick_note = quick_note;
    }

    fn note_color(rt: &rune::Runtime<State>, words: &str) -> Option<Color> {
        rt.elements().into_iter().find(|e| e.text.as_deref() == Some(words)).and_then(|e| e.text_color)
    }

    /// A save's success or failure colours its note in every language, without recognising any English words.
    #[test]
    fn a_save_note_carries_its_tone_into_every_language() {
        let queued = ["Queued 3 episodes on DESKTOP", "3 episodios en cola en DESKTOP", "3 épisodes en file sur DESKTOP", "3 Folgen in Warteschlange auf DESKTOP", "3 episódios na fila em DESKTOP"];
        let failed = ["That download couldn't start.", "No se pudo iniciar esa descarga.", "Ce téléchargement n’a pas pu démarrer.",
            "Dieser Download konnte nicht gestartet werden.", "Não foi possível iniciar esse download."];
        let one = ["Queued on DESKTOP", "En cola en DESKTOP", "En file sur DESKTOP", "In Warteschlange auf DESKTOP", "Na fila em DESKTOP"];
        testkit::each_locale(|pref| {
            let good = testkit::view(|s| {
                let note = s.saved(&Ok(json!({ "ok": true, "queued": 3 })), "DESKTOP", Some(4));
                assert_eq!(note.tone, Tone::Good);
                open_show(s, Some(note), None);
            }, show_sources_view);
            let words = testkit::in_language(pref, &queued);
            assert_eq!(note_color(&good, words), Some(c(0x7BD88F)), "{pref:?}: queued season note {words:?} should be green");
            let bad = testkit::view(|s| {
                let note = s.saved(&Err("boom".to_string()), "DESKTOP", Some(4));
                assert_eq!(note.tone, Tone::Bad);
                open_show(s, Some(note), None);
            }, show_sources_view);
            let words = testkit::in_language(pref, &failed);
            assert_eq!(note_color(&bad, words), Some(c(0xFF9A8A)), "{pref:?}: failed season note {words:?} should be red");
            let quick = testkit::view(|s| {
                let note = s.saved(&Ok(json!({ "ok": true, "queued": 1 })), "DESKTOP", None);
                assert_eq!(note.tone, Tone::Good);
                open_show(s, None, Some(note));
            }, show_sources_view);
            let words = testkit::in_language(pref, &one);
            assert_eq!(note_color(&quick, words), Some(c(0x7BD88F)), "{pref:?}: queued quick note {words:?} should be green");
        });
    }

    /// Every language's Downloads panel lays out without overflow or a nameless control, and shows translated words.
    #[test]
    fn the_downloads_panel_is_translated_without_overflow_or_unnamed_controls() {
        let words = ["Downloading", "Descargando", "Téléchargement", "Wird heruntergeladen", "Baixando"];
        testkit::each_locale(|pref| {
            let rt = testkit::view(sample, panel_view);
            assert_eq!(testkit::unnamed(&rt), Vec::<String>::new(), "{pref:?}: unnamed controls");
            assert_eq!(testkit::overflow(&rt), Vec::<String>::new(), "{pref:?}: overflow");
            let word = testkit::in_language(pref, &words);
            assert!(testkit::says(&rt, word), "{pref:?}: no {word:?} in the panel");
        });
    }
}
