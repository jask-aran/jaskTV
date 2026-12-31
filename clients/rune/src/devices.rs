//! The other devices: what they have on, Play on, Watch here and the remote, by Android's LanLink commands. view.rs draws them.
use crate::icons;
use crate::ui::{black, c, clock_text, label, tv_metrics, white, Tv};
mod view;
pub(crate) use view::{elsewhere, sheet, typing::{popup, typists_row}};
use crate::{net, Playing, State};
mod typing;
pub(crate) use typing::{answer_from, pick, type_for, typists};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use jasktv_core::CastItem;
#[cfg(target_arch = "wasm32")]
pub(crate) use crate::demo::CastItem;
use rune::{col, el, icon, row, text_input, Color, Cursor, El, Icon, Key, KeyEvent, ScrollSpec, TextStyle, Tx, WakeKey};
use serde_json::{json, Value};

/// What is to play somewhere else: a title by its key here, which a TV receiver gets from this device, and as another
/// zedTV device knows it, where it can find the same one itself.
#[derive(Clone)]
pub(crate) struct Choice {
    key: String,
    title: String,
    at: i64,
    length: i64,
    /// The sound and subtitles that are on here, by their place among those of the file. None: core chooses.
    sound: Option<usize>,
    words: Option<usize>,
    /// What it is, for a device to find its own copy of where this one can't be handed on.
    media: Option<crate::rooms::Media>,
}

impl Choice {
    pub fn new(key: &str, title: &str, at: i64, length: i64) -> Self {
        Self { key: key.into(), title: title.into(), at, length, sound: None, words: None, media: None }
    }
    /// What it is as well, so that the device it goes to knows the title and what follows, and can take a copy of its own.
    pub fn of(mut self, item: &Playing, length: f64) -> Self {
        self.media = Some(crate::rooms::sent_as(item, length)).filter(|m| m.kind != "live");
        self
    }
    pub fn item(&self) -> Option<CastItem> { CastItem::from_key(&self.key, &self.title, self.at, self.length) }
    /// Whether that device can go on with it: with this very copy, or with one of its own. An older zedTV there only knows
    /// a playlist's copies, or a title it can look up.
    fn goes_to(&self, x: &Value) -> bool {
        let p = &x["presence"];
        self.item().is_some() || self.media.as_ref().is_some_and(|m| p["copies"] == true || p["titles"] == true && crate::rooms::tmdb_of(m).is_some())
    }
    /// Live TV and replays can't go to a TV receiver yet.
    fn goes_to_a_tv(&self) -> bool { !self.key.starts_with("live|") && !self.key.starts_with("past|") }
}

#[derive(Default)]
pub(crate) struct Devices {
    pub open: bool,
    pub focused: bool,
    rows: Option<Vec<Value>>,
    refresh: f64,
    fetching: bool,
    remote: Option<String>,
    /// Until when the remote opens by itself, for the only TV that's near (`remote_for_tv`).
    for_tv: f64,
    // A title-page choice, or None to take the current player's position at send time.
    choice: Option<Choice>,
    note: Option<String>,
    /// The note is only the list failing to load, so a later answer clears it.
    read_error: bool,
    pending: bool,
    generation: u64,
    play_attempt: u64,
    handoff: Option<Handoff>,
    /// Another zedTV was given what plays here, and hasn't taken it yet: until when it has to.
    offered: Option<f64>,
    presence_at: f64,
    playing: Option<bool>,
    /// Send the next presence even if its playing/typing state did not change (Multiview panes moved).
    force_say: bool,
    said: Option<typing::Said>,
    /// Typing for a TV, on both sides of it.
    typing: typing::Typing,
    /// Next time to scan /api/devices for who can type for this TV while its keyboard is open.
    candidates_at: f64,
    /// Bumped on every keyboard/sheet scanning transition, so a late candidate scan launched
    /// for a prior keyboard session is recognised as stale and ignored.
    candidates_gen: u64,
    /// Whether the previous poll found the keyboard open with the Devices sheet closed.
    scan_active: bool,
    /// Opened from the player's own button, which it then hangs over.
    pub over_button: bool,
    /// The device whose watcher is about to be cut off: that is asked once more.
    sure: Option<String>,
    /// Someone started or stopped watching elsewhere (core says so): the list is read again though it isn't open.
    news: bool,
    /// "Watch here" was pressed: what the other device was told to let go of, for the player that opens it.
    pub(crate) taking: Option<String>,
    /// Made-up devices, for looking at this (JASKTV_START).
    sample: bool,
    /// The address for other screens was copied, since the list was opened.
    copied: bool,
    /// The address any other screen in this home can open, as core tells it: {page, short}. Null while there is none.
    screens: Value,
}

fn now() -> i64 {
    #[cfg(not(target_arch = "wasm32"))]
    { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as i64 }
    #[cfg(target_arch = "wasm32")]
    { js_sys::Date::now() as i64 }
}

/// Whether there are other devices to work with: with a core of its own, or on the website, where its screens have each other.
/// A computer with Linux has this code for its tests only.
pub(crate) fn linked() -> bool {
    #[cfg(all(engine, not(test)))]
    { net::embedded() }
    #[cfg(all(engine, test))]
    { net::embedded() || typing::testing() }
    #[cfg(target_arch = "wasm32")]
    { crate::demo::linked() }
    #[cfg(not(any(engine, target_arch = "wasm32")))]
    { typing::testing() }
}

/// Makes [`linked`] true for the test that runs.
#[cfg(test)]
pub(crate) fn pretend() { typing::pretend(); }

pub fn start(s: &mut State) {
    s.devices.news = true;
    // On the website a command goes straight to the screen it's for (demo.rs).
    #[cfg(target_arch = "wasm32")]
    let _ = s;
    #[cfg(not(target_arch = "wasm32"))]
    {
        let handle = s.handle.clone();
        jasktv_core::on_remote_command(move |command| {
            handle.update(move |s, tx| {
                // Who is signing in to the account, from the account server rather than another device.
                if command.get("asks").is_some() { 
                    s.show_asks(serde_json::from_value(command["asks"].clone()).unwrap_or_default(), tx);
                    #[cfg(windows)]
                    crate::tray::tell_of_asks(s);
                    return;
                }
                #[cfg(windows)]
                if crate::tray::asleep() {
                    // Something sent here to be played opens the window; the rest is about one.
                    if command["type"] != "cast" && command["type"] != "castTitle" { return; }
                    crate::tray::wake(s);
                }
                receive(s, tx, command)
            });
        });
        // Whoever was asking before this was here to be told.
        net::get(&s.handle, "/account/asks", |s: &mut State, r: Result<Vec<crate::Ask>, String>, tx| if let Ok(asks) = r { if s.asks.is_empty() { s.show_asks(asks, tx); } });
    }
}

fn current(s: &State) -> Option<Choice> {
    let p = s.play.as_ref()?;
    let c = Choice::new(&p.item.media_key, &p.item.title, (p.time() * 1000.0) as i64, (p.duration * 1000.0) as i64);
    #[cfg_attr(not(engine), allow(unused_mut))]
    let mut c = c.of(&p.item, p.duration);
    #[cfg(engine)]
    if let Some(v) = &p.video {
        let tracks = v.tracks();
        let place = |kind: i32, index: i32| tracks.iter().filter(|t| t.kind == kind).position(|t| t.index == index);
        (c.sound, c.words) = (place(1, v.audio_track()), place(2, v.subtitle_track()));
    }
    Some(c)
}

pub fn poll(s: &mut State, tx: &mut Tx) {
    // Closed, it is still read when there is news of who watches, and now and then while someone does: the button says so.
    let (open, started) = (s.devices.open, s.clock > 3.0);
    let watched = !open && s.play.is_none() && s.signed_in() && elsewhere(s).is_some();
    if !open && !started { tx.wake_at_key(WakeKey::new(71), 3.1); }
    if !s.devices.sample && (open || watched || (s.devices.news && started && s.play.is_none())) {
        let d = &mut s.devices;
        if !d.fetching && (s.clock >= d.refresh || d.news) {
            d.fetching = true;
            d.news = false;
            net::get(&s.handle, "/api/devices", |s, result: Result<Vec<Value>, String>, tx| {
                s.devices.fetching = false;
                s.devices.refresh = s.clock + if s.devices.open { 2.0 } else { 15.0 };
                if s.devices.open && !s.devices.screens["page"].is_string() { look_for_screens(s); }
                match result {
                    Ok(rows) => {
                        if s.devices.open && s.clock < s.devices.for_tv {
                            if s.devices.remote.is_none() { s.devices.remote = only_tv(&rows); }
                            // Once: back from it is the list.
                            if s.devices.remote.is_some() { s.devices.for_tv = 0.0; }
                        }
                        s.devices.rows = Some(rows);
                        finish_cast(s, tx);
                        typing::look_for_box(s, tx);
                        // Clear only the sticky fetch error: other notes (Text sent, Connection
                        // lost) describe the LAN command path, which a successful list poll
                        // says nothing about, and must survive it.
                        if s.devices.read_error {
                            s.devices.note = None;
                            s.devices.read_error = false;
                        }
                    }
                    Err(_) if !s.devices.open => {}
                    Err(_) => { s.devices.note = Some(crate::t!("Couldn’t read devices. Trying again…").into()); s.devices.read_error = true; }
                }
            });
        }
        if !d.fetching { tx.wake_at_key(WakeKey::new(71), d.refresh); }
    }
    if s.devices.handoff.as_ref().is_some_and(|h| s.clock >= h.until) {
        s.devices.handoff = None;
        lost(s);
    }
    if let Some(until) = s.devices.offered {
        if s.play.is_none() { s.devices.offered = None; }
        else if s.clock >= until { not_taken(s, crate::t!("devices.noAnswerThere").into()); }
        else { tx.wake_at_key(WakeKey::new(73), until); }
    }
    if open { typing::look_for_box(s, tx); }
    // While a TV keyboard is open, look for the devices that can type for this one, so the
    // keyboard can offer them. Any transition of the
    // scanning condition (keyboard opens/closes, sheet opens/closes) bumps candidates_gen,
    // drops those offered and resets the timer, so a reopen never shows a stale offer
    // and a late scan result from a prior session is ignored by generation, not just by the
    // still-open check. WakeKey 72 keeps the rescan coming while the keyboard sits idle
    // (key 71 is the sheet refresh).
    let scanning = s.tv_keys && !s.devices.open;
    if scanning != s.devices.scan_active {
        s.devices.scan_active = scanning;
        s.devices.candidates_gen += 1;
        s.devices.typing.typists.clear();
        s.devices.candidates_at = 0.0;
    }
    if scanning {
        if s.clock >= s.devices.candidates_at {
            s.devices.candidates_at = s.clock + 3.0;
            let generation = s.devices.candidates_gen;
            net::get(&s.handle, "/api/devices", move |s, result: Result<Vec<Value>, String>, _| {
                if generation == s.devices.candidates_gen && s.tv_keys && !s.devices.open {
                    s.devices.typing.typists = result.map_or_else(|_| Vec::new(), |rows| typing::who_can(&rows));
                }
            });
        }
        tx.wake_at_key(WakeKey::new(72), s.devices.candidates_at);
    }
    typing::poll(s, tx);
    say(s);
}

/// Multiview panes or their chosen one changed: send the next presence without waiting for the second beat.
#[cfg(engine)]
pub(crate) fn presence_changed(s: &mut State) { s.devices.force_say = true; }

/// Tells the other devices what this one does: when that changed, and every second while something plays.
pub(crate) fn say(s: &mut State) {
    #[cfg(engine)]
    let playing = match &s.multiview {
        Some(m) => Some(m.panes.iter().any(|p| p.video.playing() || p.state == crate::multiview::PaneState::Opening)),
        None => s.play.as_ref().map(|p| p.playing()),
    };
    #[cfg(not(engine))]
    let playing = s.play.as_ref().map(|p| p.playing());
    let said = typing::said(s);
    let force = std::mem::take(&mut s.devices.force_say);
    if !force && s.devices.said.as_ref() == Some(&said) && s.devices.playing == playing && !(playing.is_some() && s.clock >= s.devices.presence_at) { return; }
    s.devices.playing = playing;
    s.devices.presence_at = s.clock + 1.0;
    let generation = s.devices.play_attempt;
    let art = playing_art(s);
    let mut presence = s.play.as_ref().map(|p| {
        let now_on = current(s);
        let item = now_on.as_ref().and_then(|c| c.item());
        json!({"key": p.item.media_key, "media": now_on.and_then(|c| c.media), "art": art, "title":p.item.title, "detail":p.item.subtitle, "kind":item.as_ref().map(|i| &i.kind),
            "item":item, "positionMs":(p.time()*1000.0) as i64, "durationMs":(p.duration*1000.0) as i64,
            "playing":p.playing(), "at":now()})
    }).unwrap_or_else(|| json!({}));
    #[cfg(engine)]
    if let Some(m) = &s.multiview {
        if !m.panes.is_empty() {
            let panes: Vec<Value> = m.panes.iter().map(|pane| {
                let key = pane.item.media_key.as_str();
                let live = key.starts_with("live|");
                let t = pane.video.time();
                let d = pane.video.duration();
                let position = if t.is_finite() && t >= 0.0 { (t * 1000.0) as i64 } else { 0 };
                let duration = if d.is_finite() && d > 0.0 { (d * 1000.0) as i64 } else { 0 };
                let item = jasktv_core::CastItem::from_key(key, &pane.item.title, position, duration);
                let kind = item.as_ref().map(|i| i.kind.clone())
                    .unwrap_or_else(|| if live { "live".into() } else if pane.item.show { "episode".into() } else { "movie".into() });
                json!({
                    "id": pane.id, "item": item, "mediaKey": key, "generation": generation,
                    "title": pane.item.title, "detail": pane.item.subtitle.clone().unwrap_or_default(),
                    "kind": kind, "playing": pane.video.playing(), "positionMs": position, "durationMs": duration,
                })
            }).collect();
            presence["panes"] = json!(panes);
            if let Some(chosen) = m.panes.get(m.chosen) { presence["chosen"] = json!(chosen.id); }
        }
    }
    presence["generation"] = json!(generation);
    // It plays its own copy of a title that's sent here by name (`castTitle`).
    presence["titles"] = json!(true);
    // And that very copy, a file of the home server's say, when it has it too.
    presence["copies"] = json!(true);
    // What is sent here is fetched as by Watch here: the sender plays on until this one has it.
    presence["fetches"] = json!(true);
    said.put_in(&mut presence);
    s.devices.said = Some(said);
    #[cfg(all(engine, test))]
    LAST_PRESENCE.with(|p| *p.borrow_mut() = Some(presence.clone()));
    #[cfg(not(target_arch = "wasm32"))]
    jasktv_core::set_presence(presence);
    #[cfg(target_arch = "wasm32")]
    crate::demo::set_presence(presence);
}

#[cfg(all(engine, test))]
thread_local! { static LAST_PRESENCE: std::cell::RefCell<Option<Value>> = std::cell::RefCell::new(None); }

/// The presence last sent by `say` in this test thread.
#[cfg(all(engine, test))]
pub(crate) fn last_presence() -> Option<Value> { LAST_PRESENCE.with(|p| p.borrow().clone()) }

/// The app came to the front or left it. Android asks nothing more of an app that left (`poll`), so the others hear it now.
pub(crate) fn focus(s: &mut State, focused: bool) {
    s.devices.focused = focused;
    if linked() && s.clock > 0.0 { say(s); }
    // The popup is there instead.
    if focused && s.devices.asked_to_type() { crate::notices::typing_seen(); }
}

/// From the app's icon: the TV's remote, once the TV is found. Where there are several, or none is near, the list stays.
pub(crate) fn remote_for_tv(s: &mut State) {
    show(s, None);
    // An app that has only just started takes a moment to find it. Later than this, someone is reading the list.
    s.devices.for_tv = s.clock + 6.0;
}

fn only_tv(rows: &[Value]) -> Option<String> {
    let mut tvs = rows.iter().filter(|d| d["kind"] == "tv" && d["near"] == true && d["receiver"] != true);
    tvs.next().filter(|_| tvs.next().is_none())?["id"].as_str().map(str::to_owned)
}

/// The poster of what plays here, by its name in the film database: the others show it.
pub fn playing_art(s: &State) -> Option<String> {
    let p = s.play.as_ref()?;
    let open = s.open.last().map(|o| &o.card).filter(|c| p.item.tmdb.is_some() && c.tmdb == p.item.tmdb && c.show == p.item.show);
    let card = open.or_else(|| s.watching.iter().find(|w| w.play.as_ref().is_some_and(|x| x.media_key == p.item.media_key) || (p.item.tmdb.is_some() && w.card.tmdb == p.item.tmdb && w.card.show == p.item.show)).map(|w| &w.card))?;
    poster_name(card.poster.as_deref()?)
}

fn poster_name(src: &str) -> Option<String> {
    let path = src.strip_prefix("https://image.tmdb.org").unwrap_or(src);
    let name = if path.starts_with("/t/p/") { &path[path.rfind('/')?..] } else { path };
    (name.starts_with('/') && name.len() > 1 && !name[1..].contains('/')).then(|| name.to_string())
}

pub fn playback_changed(s: &mut State) {
    s.devices.play_attempt += 1;
    s.devices.presence_at = 0.0;
    close(s);
}

pub fn close(s: &mut State) {
    let d = &mut s.devices;
    d.open = false;
    d.choice = None;
    d.remote = None;
    d.for_tv = 0.0;
    (d.sure, d.over_button) = (None, false);
    d.pending = false;
    d.handoff = None;
    d.note = None;
    d.read_error = false;
    d.typing.close_box();
    d.copied = false;
    d.generation += 1;
}

/// Made-up devices with something on, to look at the list by: `cast`, with a film to send.
/// `remote`: whose remote is open, if any.
pub(crate) fn sample(s: &mut State, cast: bool, player: bool, remote: Option<&str>) {
    show(s, cast.then(|| Choice::new("movie|a|1", "Dune: Part Two", 0, 0)));
    let on = |title: &str, name: &str, colour: i64, mine: bool, art: &str, playing: bool| json!({ "title": title, "playing": playing, "mine": mine, "who": { "id": name, "name": name, "colour": colour }, "art": art,
        "positionMs": 2_400_000, "durationMs": 7_800_000, "at": now(), "remote": true, "item": { "kind": "movie", "playlist": "a", "id": "1", "title": title, "positionMs": 2_400_000, "durationMs": 7_800_000 } });
    let d = &mut s.devices;
    (d.sample, d.over_button, d.remote) = (true, player, remote.map(str::to_string));
    d.rows = Some(vec![
        json!({ "id": "tv", "name": "Living room TV", "kind": "tv", "near": true, "presence": on("Foundation", "Mankaran", 3, false, "/tg9I5pOY4M9CKj8U0cxVBTsm5eh.jpg", true) }),
        json!({ "id": "phone", "name": "Jas’s phone", "kind": "phone", "near": false, "lastSeen": now(), "presence": on("GoodFellas", "Jask", 1, true, "/9OkCLM73MIU2CrKZbqiT8Ln1wY2.jpg", false) }),
        json!({ "id": "tab", "name": "Tablet", "kind": "tablet", "near": true, "presence": { "remote": true } }),
        json!({ "id": "film", "name": "Bedroom TV", "kind": "tv", "near": true, "receiver": true, "presence": on("Dune: Part Two", "", 0, true, "", true) }),
        json!({ "id": "old", "name": "Old phone", "kind": "phone", "near": false, "lastSeen": now() - 90_000_000 }),
    ]);
}

/// The address other screens open. A device without a page of its own hears it from the computer it plays from, a moment later.
fn look_for_screens(s: &State) {
    net::get(&s.handle, "/api/screens", |s: &mut State, r: Result<Value, String>, _| if let Ok(v) = r { s.devices.screens = v; });
}

/// The number of the present play here.
pub(crate) fn attempt(s: &State) -> u64 { s.devices.play_attempt }

pub fn show(s: &mut State, choice: Option<Choice>) {
    close(s);
    s.menu = None;
    s.devices.open = true;
    s.devices.choice = choice;
    s.devices.refresh = 0.0;
    look_for_screens(s);
}

fn send(s: &State, id: &str, command: Value, done: impl FnOnce(&mut State, &mut Tx, bool) + Send + 'static) {
    #[cfg(test)]
    typing::note_sent(id, &command);
    let path = format!("/api/devices/{}/command", crate::enc(id));
    net::post_then(&s.handle, &path, command.to_string(), move |s, result, tx| {
        let sent = result.is_ok_and(|v| v["sent"] == true);
        done(s, tx, sent);
    });
}

fn tell(s: &mut State, words: String) {
    s.devices.read_error = false;
    s.devices.note = Some(words);
}

fn lost(s: &mut State) {
    s.devices.pending = false;
    tell(s, crate::t!("Connection lost. Check both devices are on the same Wi-Fi.").into());
}

struct Handoff {
    id: String,
    key: String,
    generation: String,
    attempt: u64,
    until: f64,
    needs_release: bool,
}

impl Handoff {
    fn ready(&self, p: &Value, attempt: u64, key: &str) -> bool {
        self.attempt == attempt && self.key == key
            && p["generation"].as_str() == Some(self.generation.as_str()) && p["key"].as_str() == Some(self.key.as_str())
            && if self.needs_release { p["ready"] == true } else { p["playing"] == true }
    }
}

/// The TV's own row must answer for this cast. A command receipt alone can't stop the player.
fn finish_cast(s: &mut State, tx: &mut Tx) {
    let Some(h) = &s.devices.handoff else { return };
    let Some(row) = s.devices.rows.iter().flatten().find(|r| r["id"].as_str() == Some(h.id.as_str())) else { return };
    if let Some(why) = row["problem"].as_str().map(str::to_string) {
        s.devices.handoff = None;
        s.devices.pending = false;
        tell(s, why);
        return;
    }
    let Some(play) = &s.play else { return };
    if !h.ready(&row["presence"], s.devices.play_attempt, &play.item.media_key) { return; }
    let Some(h) = s.devices.handoff.take() else { return };
    #[cfg(not(target_arch = "wasm32"))]
    crate::film::hand_over(&h.key);
    s.stop(tx);
    say(s);
    show(s, None);
    s.devices.remote = Some(h.id.clone());
    if h.needs_release {
        let command = json!({ "type": "released", "generation": h.generation, "key": h.key });
        let generation = s.devices.generation;
        send(s, &h.id, command, move |s, _, sent| {
            if !sent && s.devices.generation == generation { s.devices.remote = None; lost(s); }
        });
    }
}

/// Sends the title to a TV receiver, and leaves its controls open: the film is fetched from here for as long as it plays.
fn cast_to_tv(s: &mut State, id: &str) {
    if s.devices.pending { return; }
    let Some(c) = s.devices.choice.clone().or_else(|| current(s)).filter(Choice::goes_to_a_tv) else { return };
    let playing_here = s.devices.choice.is_none();
    let needs_release = playing_here && (c.key.starts_with("movie|") || c.key.starts_with("ep|"));
    let attempt = s.devices.play_attempt;
    let generation = s.devices.generation;
    s.devices.pending = true;
    s.devices.note = None;
    s.devices.read_error = false;
    let item = c.item().map_or_else(|| json!({ "title": c.title, "positionMs": c.at, "durationMs": c.length }), |i| json!(i));
    let key = c.key.clone();
    let command = json!({ "type": "cast", "key": key, "cast": item, "sound": c.sound, "words": c.words, "handoff": needs_release });
    let (path, id) = (format!("/api/devices/{}/command", crate::enc(id)), id.to_string());
    net::post_then(&s.handle, &path, command.to_string(), move |s, result, _| {
        if s.devices.generation != generation || s.devices.play_attempt != attempt { return; }
        let accepted = result.as_ref().ok().filter(|v| v["sent"] == true && v["starting"] == true)
            .and_then(|v| v["generation"].as_str()).filter(|g| !g.is_empty()).map(str::to_string);
        match accepted {
            Some(generation) if playing_here => {
                s.devices.handoff = Some(Handoff { id, key, generation, attempt, until: s.clock + 45.0, needs_release });
                s.devices.news = true;
            }
            Some(_) => { show(s, None); s.devices.remote = Some(id); }
            None => {
                s.devices.pending = false;
                let why = result.ok().and_then(|v| v["error"].as_str().map(str::to_string));
                tell(s, why.unwrap_or_else(|| crate::t!("The TV couldn’t be reached. Try again.").to_string()));
            }
        }
    });
}

/// Takes the film back from a TV receiver, to go on here from where it is there.
fn take_back(s: &mut State, id: &str, key: String, title: String, at: i64, play_generation: String) {
    if s.devices.pending { return; }
    let generation = s.devices.generation;
    s.devices.pending = true;
    let command = json!({"type":"release", "key": key.clone(), "generation": play_generation});
    #[cfg(not(target_arch = "wasm32"))]
    crate::film::hand_over(&key);
    send(s, id, command, move |s, tx, _| {
        if generation != s.devices.generation { return; }
        // It plays here also when the TV has let go of it already.
        if s.play.is_some() { s.stop(tx); }
        close(s);
        s.dismiss_sources();
        s.play(Playing { media_key: key, title, start: Some(at.max(0)), ..Default::default() }, vec![]);
    });
}

/// It stays here after all.
fn not_taken(s: &mut State, words: String) {
    s.devices.offered = None;
    s.devices.pending = false;
    tell(s, words);
}

/// How long a device has to find its copy and ask for what it was given.
const TAKES_WITHIN: f64 = 12.0;

fn cast(s: &mut State, id: &str) {
    if s.devices.pending { return; }
    let Some(choice) = s.devices.choice.clone().or_else(|| current(s)) else { return };
    let playing_here = s.devices.choice.is_none();
    let mut command = match (choice.item(), &choice.media) {
        (Some(item), media) => json!({ "type": "cast", "cast": item, "media": media }),
        (None, Some(media)) => json!({ "type": "castTitle", "media": media, "key": choice.key, "at": choice.at }),
        _ => return,
    };
    // It says when it can't play it.
    command["tells"] = json!(true);
    let fetches = playing_here && s.devices.rows.iter().flatten().any(|x| x["id"] == id && x["presence"]["fetches"] == true);
    if fetches {
        command["fetch"] = json!({ "key": choice.key, "generation": s.devices.play_attempt, "playing": s.play.as_ref().is_some_and(|p| p.playing()) });
    }
    let attempt = s.devices.play_attempt;
    let generation = s.devices.generation;
    s.devices.pending = true;
    send(s, id, command, move |s, tx, sent| {
        if fetches {
            // It lets go here when that one asks for it (`release`), which then says where it went.
            if !sent { if s.devices.generation == generation { lost(s); } } else if s.play.is_some() && s.devices.play_attempt == attempt { s.devices.offered = Some(s.clock + TAKES_WITHIN); }
            return;
        }
        // Dismissing the sheet cannot unsend a cast. Only release the exact play that sent it.
        if sent && playing_here && s.devices.play_attempt == attempt { s.stop(tx); return; }
        if s.devices.generation != generation { return; }
        if sent { close(s); } else { lost(s); }
    });
}

fn category_allowed(s: &State, category: Option<&str>) -> bool {
    s.prefs.hidden_unlocked || s.prefs.hidden.is_empty() ||
        category.is_some_and(|category| !s.prefs.hidden.iter().any(|hidden| hidden == category))
}

// Watch here checks the local playlist before asking the other device to release the stream.
/// Tells the device that sent something here that it can't be played, so it goes on there.
fn say_no(s: &State, to: &Option<String>, why: &str) {
    if let Some(id) = to { send(s, id, json!({ "type": "notTaken", "why": why }), |_, _, _| {}); }
}

/// `sender`: who sent it here and wants to know if that fails.
fn take_over(s: &mut State, item: CastItem, media: Option<crate::rooms::Media>, from: Option<(String, i64, u64)>, sender: Option<String>) {
    if s.devices.pending { return; }
    let Some(media_key) = item.media_key() else { return };
    let generation = s.devices.generation;
    s.devices.pending = true;
    let live = item.kind == "live";
    let taken = media_key.clone();
    let resolve = if live { "/api/devices/resolve?category=1" } else { "/api/devices/resolve" };
    net::post_then(&s.handle, resolve, json!(item).to_string(), move |s, result, tx| {
        if generation != s.devices.generation { return; }
        if !result.as_ref().is_ok_and(|v| v["ready"] == true) {
            say_no(s, &sender, "none");
            show(s, None);
            tell(s, crate::t!("This title isn’t available in your playlists here.").into());
            return;
        }
        let category = result.ok().and_then(|v| v["category"].as_str().map(str::to_owned));
        if live && !category_allowed(s, category.as_deref()) {
            say_no(s, &sender, "none");
            show(s, None);
            tell(s, crate::t!("This channel is hidden or its category is unavailable.").into());
            return;
        }
        let release_key = media_key.clone();
        let start = move |s: &mut State, tx: &mut Tx, elapsed: i64| {
            if generation != s.devices.generation { return; }
            if live && !category_allowed(s, category.as_deref()) { return; }
            let pos = if item.kind == "live" { 0 } else { item.position_ms.saturating_add(elapsed).max(0) };
            if s.play.is_some() { s.stop(tx); }
            close(s);
            s.dismiss_sources();
            if let Some(key) = media_key.strip_prefix("live|") { return s.watch_key(&item.title, key); }
            let mut playing = Playing { media_key, title:item.title, start:Some(pos), ..Default::default() };
            if let Some(m) = &media { crate::rooms::named(&mut playing, m); }
            s.play(playing, vec![]);
            s.queue_what_follows();
        };
        if let Some((id, at, play_generation)) = from {
            let command = json!({"type":"release", "key": release_key, "generation": play_generation});
            send(s, &id, command, move |s, tx, sent| {
                if generation != s.devices.generation { return; }
                if sent { s.devices.taking = Some(taken); start(s, tx, if at > 0 { now().saturating_sub(at).clamp(0, 180_000) } else { 0 }); }
                else { lost(s); }
            });
        } else { start(s, tx, 0); }
    });
}

/// The same for what isn't a playlist's: a file of the home server's, an add-on's copy. That very copy when it plays here
/// too, else this device's own best of the title. The other device goes on until one is found.
fn take_over_copy(s: &mut State, key: String, media: crate::rooms::Media, at: i64, from: (String, i64, u64), sender: Option<String>) {
    if s.devices.pending { return; }
    let generation = s.devices.generation;
    s.devices.pending = true;
    crate::rooms::copy_here(s, Some(key.clone()), media.clone(), move |s, found| {
        if generation != s.devices.generation { return; }
        let Some(here) = found else {
            say_no(s, &sender, "none");
            show(s, None);
            tell(s, crate::t!("devices.noCopyHere").into());
            return;
        };
        let (id, since, play_generation) = from;
        let command = json!({ "type": "release", "key": key, "generation": play_generation });
        send(s, &id, command, move |s, tx, sent| {
            if generation != s.devices.generation { return; }
            if !sent { return lost(s); }
            let gone = if since > 0 { now().saturating_sub(since).clamp(0, 180_000) } else { 0 };
            if s.play.is_some() { s.stop(tx); }
            close(s);
            s.dismiss_sources();
            // For the player that opens it, where both use the playlist's stream.
            s.devices.taking = Some(here.clone());
            crate::rooms::play_copy(s, &media, &here, at.saturating_add(gone));
        });
    });
}

/// Who sent something here and wants to know if it can't be played. (lanpeer names the sender on every command.)
fn sender(cmd: &Value) -> Option<String> { cmd["from"].as_str().filter(|_| cmd["tells"] == true).map(str::to_string) }

/// Where to fetch what was sent here from: that device goes on with it until it's asked to let go. The time it moves on
/// meanwhile is counted by this device's own clock.
fn fetched(cmd: &Value) -> Option<(String, i64, u64)> {
    let f = &cmd["fetch"];
    Some((cmd["from"].as_str()?.to_string(), if f["playing"] == true { now() } else { 0 }, f["generation"].as_u64()?))
}

pub(crate) fn receive(s: &mut State, tx: &mut Tx, cmd: Value) {
    if !s.signed_in() { return; }
    let ms = cmd["ms"].as_i64().unwrap_or(0);
    let kind = cmd["type"].as_str().unwrap_or("");
    match kind {
        "cast" => if let Ok(item) = serde_json::from_value(cmd["cast"].clone()) {
            close(s);
            take_over(s, item, serde_json::from_value(cmd["media"].clone()).ok(), fetched(&cmd), sender(&cmd));
        },
        "castTitle" => if let Ok(media) = serde_json::from_value(cmd["media"].clone()) {
            close(s);
            if let (Some(from), Some(key)) = (fetched(&cmd), cmd["key"].as_str()) {
                return take_over_copy(s, key.to_string(), media, cmd["at"].as_i64().unwrap_or(0), from, sender(&cmd));
            }
            crate::rooms::play_title(s, cmd["key"].as_str().map(str::to_string), media, cmd["at"].as_i64().unwrap_or(0));
        },
        "notTaken" => if s.devices.offered.is_some() || s.devices.open { not_taken(s, crate::t!("devices.noCopyThere").into()); },
        "stop" => {
            // Stop only ends playback here (and stopping closes this sheet via
            // playback_changed); with nothing playing it leaves an unrelated sheet open.
            if s.play.is_some() { s.stop(tx); }
        }
        // Another device takes the stream: whoever watched here is told who.
        "release" => {
            let matches = s.play.as_ref().is_some_and(|p| {
                cmd["key"].as_str() == Some(p.item.media_key.as_str())
                    && cmd["generation"].as_u64() == Some(s.devices.play_attempt)
            });
            if !matches { return; }
            s.devices.offered = None;
            close(s);
            if s.play.is_some() {
                let mut taken = crate::in_use::Taken::new(&cmd["by"], s.profile().map(|p| p.id.as_str()), s.clock);
                taken.title = s.play.as_ref().map(|p| p.item.title.clone()).unwrap_or_default();
                s.stop(tx);
                s.taken = Some(taken);
                tx.focus_when_shown("taken-ok", true);
            }
        }
        "watching" => { s.devices.news = true; s.others_moved_on(); }
        "text" if s.devices.focused && s.tv_keys => {
            // Reject text meant for a field that is no longer the one open here (the TV user
            // switched fields while the phone was typing). An older sender that omits "field"
            // keeps working, gated only by the keyboard still being open.
            let field_ok = cmd["field"].as_str().filter(|f| !f.is_empty()).map_or(true, |f| f == s.tv_field_key);
            if field_ok {
                let text = cmd["text"].as_str().unwrap_or("").to_string();
                s.tv_set_field_text(text);
                if cmd["submit"] == true { typing::submit(s); }
            }
        }
        "askText" => typing::asked(s, tx, &cmd),
        "askOver" => typing::over(s, cmd["from"].as_str()),
        "textAsked" => typing::answered(s, &cmd),
        // A box to type in opened or closed on another device, or one can be asked to type here.
        "box" => { (s.devices.news, s.devices.candidates_at) = (true, 0.0); }
        "openRemote" => {
            // Another device offered its TV text entry here: open our Remote pointed at it.
            // lanpeer injects the sender's device id as "from" on every routed command.
            let from = cmd["from"].as_str().filter(|id| !id.is_empty()).map(str::to_owned);
            show(s, None);
            if let Some(id) = from { s.devices.remote = Some(id); }
        }
        "key" if s.devices.focused => {
            // OK (23, and the hardware Enter 66) is a real Enter everywhere, so the TV's own
            // focused controls and player panels can be navigated and pressed; media keys
            // 85/126/127 toggle play here instead. Menu (82) becomes ContextMenu for the
            // focused card/episode, not the Devices sheet. Info (165) toggles the player's
            // stream-stats panel and is harmless while browsing. Channel up/down (166/167)
            // open On now over a live stream; browsing keeps the PageUp/PageDown scroll
            // fallthrough. Media stop (86)
            // and ±10s rewind/fast-forward (89/90) act on the player only.
            let code = cmd["key"].as_i64().unwrap_or(0);
            let key = match code {
                19 => Key::Up, 20 => Key::Down, 21 => Key::Left, 22 => Key::Right,
                23 | 66 => Key::Enter, 4 => Key::Escape,
                85 => { if s.play.is_some() { s.toggle_player(); } return; }
                126 => { if s.play.as_ref().is_some_and(|p| !p.playing()) { s.toggle_player(); } return; }
                127 => { if s.play.as_ref().is_some_and(|p| p.playing()) { s.toggle_player(); } return; }
                86 => { if s.play.is_some() { s.stop(tx); } return; }
                89 | 90 => {
                    let at = s.play.as_ref().map(|p| p.time() + if code == 90 { 10.0 } else { -10.0 });
                    if let Some(at) = at { s.seek_to(at); }
                    return;
                }
                82 => Key::ContextMenu,
                165 => { if let Some(p) = &mut s.play { p.stats_open = !p.stats_open; } return; }
                172 => {
                    // Guide matches the physical Guide/F9 key: stops any playing media,
                    // opens the Live guide, and resets its scroll — browsing or playing.
                    s.open_live_guide(tx);
                    tx.instant();
                    tx.scroll_to_y("live-grid", 0.0);
                    return;
                }
                166 | 167 if s.play.as_ref().is_some_and(|p| p.is_live()) => { s.open_on_now("pause", tx); return; }
                166 => Key::PageUp, 167 => Key::PageDown,
                _ => return,
            };
            tx.send_key(KeyEvent { key, mods: Default::default() });
        }
        // Settings changed on this account from another device: refresh only what it named.
        "settingsChanged" => crate::ext::settings_changed(s, tx.clock(), cmd["what"].as_str().unwrap_or("")),
        _ if matches!(kind, "playPause" | "pause") && s.play.is_some() => {
            if kind == "playPause" || s.play.as_ref().is_some_and(|p| p.playing()) { s.toggle_player(); }
        }
        _ => if let Some(p) = &mut s.play {
            match kind {
                "volume" => p.adjust_volume(Some(if ms < 0 { -0.05 } else { 0.05 })),
                "seek" | "seekTo" => {
                    let base = if kind == "seek" { p.time() } else { 0.0 };
                    s.seek_to(base + ms as f64 / 1000.0);
                }
                _ => {}
            }
        },
    }
}


#[cfg(all(test, engine))]
mod tests {
    use super::*;

    struct PlayingNow { surface: rune::NativeSurface }

    impl crate::backend::Backend for PlayingNow {
        fn surface(&self) -> &rune::NativeSurface { &self.surface }
        fn failed(&self) -> Option<String> { None }
        fn loading(&self) -> bool { false }
        fn ended(&self) -> bool { false }
        fn playing(&self) -> bool { true }
        fn time(&self) -> f64 { 1.0 }
        fn duration(&self) -> f64 { 600.0 }
        fn speed(&self) -> f64 { 1.0 }
        fn set_playing(&self, _: bool) {}
        fn seek(&self, _: f64) {}
        fn set_speed(&self, _: f64) {}
        fn set_volume(&self, _: f32) {}
        fn tracks(&self) -> std::sync::Arc<[crate::backend::Track]> { Vec::new().into() }
        fn audio_track(&self) -> i32 { -1 }
        fn select_audio(&self, _: i32) {}
        fn subtitle_track(&self) -> i32 { -1 }
        fn select_subtitle(&self, _: i32) {}
        fn subtitles(&self, _: f64) -> crate::subs::Subtitles { Default::default() }
        fn set_subtitles(&self, _: crate::subs::How) {}
        fn badge(&self) -> Option<String> { None }
        fn reading(&self) -> Option<crate::backend::Reading> { None }
        fn facts(&self, _: f64) -> Vec<(&'static str, String)> { Vec::new() }
    }

    fn playing(key: &str) -> State {
        let handle: rune::AppHandle<State> = rune::AppHandle { shared: std::sync::Arc::new(Default::default()) };
        let mut s = crate::first_state(handle, crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let p = s.make_play(Playing { media_key: key.into(), title: "A".into(), ..Default::default() }, Vec::new(),
            Box::new(PlayingNow { surface: rune::NativeSurface::new() }), 0.0, false);
        s.play = Some(p);
        s.devices.play_attempt = 7;
        s
    }

    #[test]
    fn a_cast_keeps_local_play_until_the_tvs_own_row_says_it_is_ready() {
        let _lock = crate::net::test_lock();
        crate::net::test_get("/api/screens", Ok("null".into()));
        let mut s = playing("movie|p|1");
        let mut tx = rune::Tx::default();
        let attempt = s.devices.play_attempt;
        s.devices.open = true;
        s.devices.handoff = Some(Handoff { id: "cast:tv".into(), key: "movie|p|1".into(), generation: "new".into(), attempt, until: 100.0, needs_release: false });
        s.devices.rows = Some(vec![json!({ "id": "cast:tv", "presence": { "key": "movie|p|1", "generation": "new", "playing": false } })]);
        finish_cast(&mut s, &mut tx);
        assert!(s.play.is_some(), "an accepted command that has not started playing keeps the film here");
        s.devices.rows = Some(vec![json!({ "id": "cast:tv", "presence": { "key": "movie|p|1", "generation": "old", "playing": true } })]);
        finish_cast(&mut s, &mut tx);
        assert!(s.play.is_some(), "another cast's row does not stop this one");
        s.devices.rows = Some(vec![json!({ "id": "cast:tv", "presence": { "key": "movie|p|1", "generation": "new", "playing": true } })]);
        finish_cast(&mut s, &mut tx);
        assert!(s.play.is_none(), "the film now playing there stops the local one");
        assert_eq!(s.devices.remote.as_deref(), Some("cast:tv"));
    }

    #[test]
    fn a_stale_release_does_not_stop_the_play_now_here() {
        let mut s = playing("live|p|1");
        let mut tx = rune::Tx::default();
        receive(&mut s, &mut tx, json!({ "type": "release", "key": "live|p|2", "generation": 7 }));
        assert!(s.play.is_some() && s.taken.is_none(), "another channel is not stopped");
        receive(&mut s, &mut tx, json!({ "type": "release", "key": "live|p|1", "generation": 6 }));
        assert!(s.play.is_some() && s.taken.is_none(), "an older play of the same channel is not stopped");
        receive(&mut s, &mut tx, json!({ "type": "release", "key": "live|p|1", "generation": 7 }));
        assert!(s.play.is_none() && s.taken.is_some(), "the exact play still lets go");
    }

    fn own_episode() -> State {
        let mut s = playing("own:abc");
        let p = s.play.as_mut().unwrap();
        (p.item.tmdb, p.item.show, p.item.season, p.item.episode, p.duration) = (Some(93740), true, Some(3), Some(4), 2915.0);
        s
    }

    /// 2026-12-31: a file of the home server's had no Play on the phone, and no Watch here on it.
    #[test]
    fn any_copy_goes_to_another_device_and_comes_from_one() {
        let mut s = own_episode();
        let c = current(&s).unwrap();
        assert!(c.item().is_none(), "it is no playlist's copy");
        let there = |p: Value| json!({ "presence": p });
        assert!(c.goes_to(&there(json!({ "copies": true, "titles": true }))) && c.goes_to(&there(json!({ "titles": true }))));
        assert!(!c.goes_to(&there(json!({}))), "an older zedTV can't be told of it");
        cast(&mut s, "phone");
        let (to, sent) = typing::take_sent().pop().expect("sent");
        assert_eq!((to.as_str(), sent["type"].as_str(), sent["key"].as_str(), sent["media"]["season"].as_i64()), ("phone", Some("castTitle"), Some("own:abc"), Some(3)));
        // The other way: what this one says of itself is enough to go on with it.
        say(&mut s);
        let p = last_presence().unwrap();
        assert_eq!(p["key"], "own:abc");
        let media: crate::rooms::Media = serde_json::from_value(p["media"].clone()).unwrap();
        assert_eq!((crate::rooms::tmdb_of(&media), media.season, media.episode), (Some(93740), Some(3), Some(4)));
    }

    /// Without the copy that was sent, a device plays its own best one, and knows what it is.
    #[test]
    fn a_title_sent_here_plays_the_copy_there_is_here() {
        let s = own_episode();
        let media = current(&s).unwrap().media.unwrap();
        let mut s = playing("movie|p|1");
        crate::rooms::clear_sent();
        crate::rooms::play_title(&mut s, None, media, 60_000);
        crate::rooms::answer_room_get(&mut s, "/api/show-sources/93740", Ok(json!({ "seasons": [{ "season": 3, "episodes": [{ "episode": 4, "default": { "key": "ep|p|9/4" } }] }] })));
        let p = &s.play.as_ref().unwrap().item;
        assert_eq!((p.media_key.as_str(), p.start, p.tmdb, p.season, p.episode), ("ep|p|9/4", Some(60_000), Some(93740), Some(3), Some(4)));
    }

    /// The provider keeps refusing: Sources opens for a person to pick, and nothing is switched by itself.
    #[test]
    fn a_copy_that_keeps_being_refused_opens_sources_and_switches_nothing() {
        let list = |keys: &[(&str, &str)]| crate::model::Sources { sources: keys.iter().map(|(k, o)| crate::model::Source { key: (*k).into(), origin: (*o).into(), ..Default::default() }).collect(), ..Default::default() };
        let mut s = own_episode();
        s.play.as_mut().unwrap().opened = true;
        s.switch_source(Playing { media_key: "ep|p|9/4".into(), ..Default::default() });
        let p = s.play.as_mut().unwrap();
        assert!(p.back_to.as_deref() == Some("own:abc") && p.tried_sources.is_empty(), "the one that played well can be gone back to");
        p.waits = Some(crate::in_use::Waiting::sample(crate::in_use::Slot::Counted, None, 0.0));
        s.fallback_for = Some("ep|p|9/4".into());
        s.fallback_pending = true;
        // Only copies of the same playlist: there is nothing to pick, so it waits.
        s.sources = Some(("x".into(), list(&[("ep|p|9/4", "playlist"), ("ep|p|8/4", "playlist")])));
        s.play.as_mut().unwrap().tried_sources.clear();
        s.try_fallback_switch(&mut rune::Tx::default());
        assert!(!s.player_sources);
        s.fallback_for = Some("ep|p|9/4".into());
        s.sources = Some(("x".into(), list(&[("ep|p|9/4", "playlist"), ("own:abc", "server")])));
        s.try_fallback_switch(&mut rune::Tx::default());
        assert!(s.player_sources && s.source_note.is_some() && s.play.as_ref().unwrap().offered);
        assert_eq!(s.play.as_ref().unwrap().item.media_key, "ep|p|9/4", "it is still the one asked for");
    }

    /// 2026-12-31: what was sent stopped here at once, also where the other device then had no copy to play.
    #[test]
    fn what_is_sent_goes_on_here_until_the_other_device_asks_for_it() {
        let mut s = own_episode();
        let mut tx = rune::Tx::default();
        s.devices.rows = Some(vec![json!({ "id": "phone", "near": true, "presence": { "fetches": true, "copies": true } })]);
        typing::take_sent();
        cast(&mut s, "phone");
        let (_, sent) = typing::take_sent().pop().unwrap();
        assert_eq!((sent["fetch"]["key"].as_str(), sent["fetch"]["generation"].as_u64(), sent["tells"].as_bool()), (Some("own:abc"), Some(7), Some(true)));
        s.devices.offered = Some(s.clock + TAKES_WITHIN);
        // It has no copy: nothing changes here but a word.
        receive(&mut s, &mut tx, json!({ "type": "notTaken", "why": "none", "from": "phone" }));
        assert!(s.play.is_some() && s.devices.offered.is_none() && !s.devices.pending && s.devices.note.is_some());
        // It has one, and asks for it.
        s.devices.offered = Some(s.clock + TAKES_WITHIN);
        receive(&mut s, &mut tx, json!({ "type": "release", "key": "own:abc", "generation": 7, "from": "phone" }));
        assert!(s.play.is_none() && s.devices.offered.is_none() && s.taken.is_some());
        // An older zedTV there only knows to be sent it, and is told nothing it would trip over.
        let mut s = own_episode();
        s.devices.rows = Some(vec![json!({ "id": "phone", "near": true, "presence": { "titles": true } })]);
        cast(&mut s, "phone");
        assert!(typing::take_sent().pop().unwrap().1["fetch"].is_null());
    }

    /// The device something is sent to asks the sender to let go, and nobody where nothing plays there.
    #[test]
    fn what_was_sent_is_fetched_from_its_sender() {
        let cmd = json!({ "type": "cast", "from": "pc", "tells": true, "fetch": { "key": "movie|p|1", "generation": 7, "playing": false } });
        assert_eq!((fetched(&cmd), sender(&cmd)), (Some(("pc".into(), 0, 7)), Some("pc".into())));
        assert!(fetched(&json!({ "type": "cast", "from": "pc", "fetch": { "playing": true, "generation": 1 } })).unwrap().1 > 0);
        assert_eq!((fetched(&json!({ "from": "pc" })), sender(&json!({ "from": "pc" }))), (None, None));
    }
}
