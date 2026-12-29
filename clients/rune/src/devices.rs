//! The Devices sheet, Play on and Watch here use Android's LanLink commands.
use crate::icons;
use crate::ui::{black, c, clock_text, label, tv_metrics, white, Tv};
use crate::{net, Playing, State};
#[cfg(engine)]
pub(crate) use jasktv_core::CastItem;
#[cfg(not(engine))]
pub(crate) use crate::demo::CastItem;
use rune::{col, el, icon, row, text_input, Color, Cursor, El, Icon, Key, KeyEvent, ScrollSpec, TextStyle, Tx, WakeKey};
use serde_json::{json, Value};

/// What is to play somewhere else: a title by its key here, which a TV receiver gets from this device, and as another
/// jaskTV device knows it, where it can find the same one itself.
#[derive(Clone)]
pub(crate) struct Choice {
    key: String,
    title: String,
    at: i64,
    length: i64,
    /// The sound and subtitles that are on here, by their place among those of the file. None: core chooses.
    sound: Option<usize>,
    words: Option<usize>,
}

impl Choice {
    pub fn new(key: &str, title: &str, at: i64, length: i64) -> Self {
        Self { key: key.into(), title: title.into(), at, length, sound: None, words: None }
    }
    pub fn item(&self) -> Option<CastItem> { CastItem::from_key(&self.key, &self.title, self.at, self.length) }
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
    // A title-page choice, or None to take the current player's position at send time.
    choice: Option<Choice>,
    note: Option<String>,
    pending: bool,
    generation: u64,
    play_attempt: u64,
    presence_at: f64,
    playing: Option<bool>,
    reported_focus: Option<bool>,
    /// Text typed in the remote sheet's text-entry box before Send (phone controlling TV).
    pub(crate) text_draft: rune::TextEdit,
    /// Last text-entry presence signature sent to LAN peers (so opening/closing the TV keyboard
    /// updates presence immediately even when nothing is playing).
    reported_text: Option<String>,
    /// Next time to scan /api/devices for a nearby remote-capable client while a TV keyboard is open.
    candidates_at: f64,
    /// (device id, display name) of the nearby client offered as the TV text-entry remote.
    text_remote: Option<(String, String)>,
    /// Bumped on every keyboard/sheet scanning transition, so a late candidate scan launched
    /// for a prior keyboard session is recognised as stale and ignored.
    candidates_gen: u64,
    /// Whether the previous poll found the keyboard open with the Devices sheet closed.
    scan_active: bool,
    /// A remote-text Send is in flight; further Send presses are ignored until it answers
    /// (or the sheet closes, which resets this in `close`).
    text_sending: bool,
    /// The address for other screens was copied, since the list was opened.
    copied: bool,
    /// The short address that leads any screen in this home to this PC's page, once the account server has given it.
    short: Option<String>,
}

fn now() -> i64 {
    #[cfg(engine)]
    { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as i64 }
    #[cfg(not(engine))]
    { js_sys::Date::now() as i64 }
}

/// Whether there are other devices to work with: with a core of its own, or on the website, where its screens have each other.
pub(crate) fn linked() -> bool {
    #[cfg(engine)]
    { net::embedded() }
    #[cfg(not(engine))]
    { crate::demo::linked() }
}

pub fn start(s: &State) {
    // On the website a command goes straight to the screen it's for (demo.rs).
    #[cfg(not(engine))]
    let _ = s;
    #[cfg(engine)]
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
                    if command["type"] != "cast" { return; }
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
    #[cfg_attr(not(engine), allow(unused_mut))]
    let mut c = Choice::new(&p.item.media_key, &p.item.title, (p.time() * 1000.0) as i64, (p.duration * 1000.0) as i64);
    #[cfg(engine)]
    if let Some(v) = &p.video {
        let tracks = v.tracks();
        let place = |kind: i32, index: i32| tracks.iter().filter(|t| t.kind == kind).position(|t| t.index == index);
        (c.sound, c.words) = (place(1, v.audio_track()), place(2, v.subtitle_track()));
    }
    Some(c)
}

pub fn poll(s: &mut State, tx: &mut Tx) {
    if s.devices.open {
        let d = &mut s.devices;
        if !d.fetching && s.clock >= d.refresh {
            d.fetching = true;
            net::get(&s.handle, "/api/devices", |s, result: Result<Vec<Value>, String>, _| {
                s.devices.fetching = false;
                s.devices.refresh = s.clock + 2.0;
                if !s.devices.open { return; }
                match result {
                    Ok(rows) => {
                        s.devices.rows = Some(rows);
                        // Clear only the sticky fetch error: other notes (Text sent, Connection
                        // lost) describe the LAN command path, which a successful list poll
                        // says nothing about, and must survive it.
                        if s.devices.note.as_deref() == Some("Couldn’t read devices. Trying again…") {
                            s.devices.note = None;
                        }
                    }
                    Err(_) => s.devices.note = Some("Couldn’t read devices. Trying again…".into()),
                }
            });
        }
        if !d.fetching { tx.wake_at_key(WakeKey::new(71), d.refresh); }
    }
    // While a TV keyboard is open, look for a nearby trusted client that can type for this
    // device, so the keyboard can offer to open the remote there. Any transition of the
    // scanning condition (keyboard opens/closes, sheet opens/closes) bumps candidates_gen,
    // drops the offered client and resets the timer, so a reopen never shows a stale offer
    // and a late scan result from a prior session is ignored by generation, not just by the
    // still-open check. WakeKey 72 keeps the rescan coming while the keyboard sits idle
    // (key 71 is the sheet refresh).
    let scanning = s.tv_keys && !s.devices.open;
    if scanning != s.devices.scan_active {
        s.devices.scan_active = scanning;
        s.devices.candidates_gen += 1;
        s.devices.text_remote = None;
        s.devices.candidates_at = 0.0;
    }
    if scanning {
        if s.clock >= s.devices.candidates_at {
            s.devices.candidates_at = s.clock + 3.0;
            let generation = s.devices.candidates_gen;
            net::get(&s.handle, "/api/devices", move |s, result: Result<Vec<Value>, String>, _| {
                let pick = result.ok().and_then(|rows| rows.into_iter().find_map(|d| {
                    let near = d["near"] == true;
                    let capable = d["presence"]["textRemote"] == true;
                    if !near || !capable { return None; }
                    let id = d["id"].as_str()?.to_string();
                    let name = d["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("device").to_string();
                    Some((id, name))
                }));
                if generation == s.devices.candidates_gen && s.tv_keys && !s.devices.open {
                    s.devices.text_remote = pick;
                }
            });
        }
        tx.wake_at_key(WakeKey::new(72), s.devices.candidates_at);
    }
    let playing = s.play.as_ref().map(|p| p.playing());
    let text_entry = crate::ui::tv_text_entry_presence(s);
    // The field key rides along so a phone only sends text for the field still open here;
    // including it in the signature also re-broadcasts promptly on a field switch.
    let text_field = if text_entry.is_some() { s.tv_field_key } else { "" };
    let text_sig = text_entry.as_ref().map(|(title, label, secure, text)| format!("{title}\u{1f}{label}\u{1f}{secure}\u{1f}{text_field}\u{1f}{text}"));
    let text_changed = s.devices.reported_text != text_sig;
    if s.devices.reported_focus != Some(s.devices.focused) || s.devices.playing != playing || text_changed || (playing.is_some() && s.clock >= s.devices.presence_at) {
        s.devices.reported_focus = Some(s.devices.focused);
        s.devices.playing = playing;
        s.devices.presence_at = s.clock + 1.0;
        s.devices.reported_text = text_sig;
        let mut presence = s.play.as_ref().map(|p| {
            let item = current(s).and_then(|c| c.item());
            json!({"title":p.item.title, "detail":p.item.subtitle, "kind":item.as_ref().map(|i| &i.kind),
                "item":item, "positionMs":(p.time()*1000.0) as i64, "durationMs":(p.duration*1000.0) as i64,
                "playing":playing, "at":now()})
        }).unwrap_or_else(|| json!({}));
        presence["remote"] = json!(s.devices.focused);
        // Advertise this client as able to receive typed text from another device's remote.
        presence["textRemote"] = json!(true);
        if let Some((title, label, secure, text)) = &text_entry {
            // "field" is only the field's key name (no content), so it is safe for secure
            // fields too; the text itself is still never sent for those.
            presence["textEntry"] = if *secure {
                json!({"title": title, "label": label, "secure": true, "field": text_field})
            } else {
                json!({"title": title, "label": label, "secure": false, "field": text_field, "text": text})
            };
        }
        #[cfg(engine)]
        jasktv_core::set_presence(presence);
        #[cfg(not(engine))]
        crate::demo::set_presence(presence);
    }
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
    d.rows = None;
    d.pending = false;
    d.note = None;
    d.text_draft = rune::TextEdit::new("");
    d.text_sending = false;
    d.copied = false;
    d.generation += 1;
}

/// The nearby remote-capable client offered by the TV keyboard, if one is connected.
pub(crate) fn text_remote_target(s: &State) -> Option<(String, String)> { s.devices.text_remote.clone() }

/// Asks a nearby client to open its remote pointed at this device (best effort; it needs the app open).
pub(crate) fn open_text_remote(s: &State, id: &str) {
    let path = format!("/api/devices/{}/command", crate::enc(id));
    net::post_then(&s.handle, &path, json!({"type":"openRemote"}).to_string(), |_, _, _| {});
}

pub fn show(s: &mut State, choice: Option<Choice>) {
    close(s);
    s.menu = None;
    s.devices.open = true;
    s.devices.choice = choice;
    s.devices.refresh = 0.0;
    #[cfg(windows)]
    if s.signed_in() && jasktv_core::screen_page().is_some() {
        // Said again each time: the computer may be in another home by now, and is forgotten after two hours.
        net::get(&s.handle, "/account/screen", |s: &mut State, r: Result<Value, String>, _| s.devices.short = r.ok().filter(|v| v["open"].is_string()).map(|_| format!("{}/tv", crate::net::SITE)));
    }
}

fn send(s: &State, id: &str, command: Value, done: impl FnOnce(&mut State, &mut Tx, bool) + Send + 'static) {
    let path = format!("/api/devices/{}/command", crate::enc(id));
    net::post_then(&s.handle, &path, command.to_string(), move |s, result, tx| {
        let sent = result.is_ok_and(|v| v["sent"] == true);
        done(s, tx, sent);
    });
}

fn lost(s: &mut State) {
    s.devices.pending = false;
    s.devices.note = Some("Connection lost. Check both devices are on the same Wi-Fi.".into());
}

/// Sends the title to a TV receiver, and leaves its controls open: the film is fetched from here for as long as it plays.
fn cast_to_tv(s: &mut State, id: &str) {
    if s.devices.pending { return; }
    let Some(c) = s.devices.choice.clone().or_else(|| current(s)).filter(Choice::goes_to_a_tv) else { return };
    let playing_here = s.devices.choice.is_none();
    let attempt = s.devices.play_attempt;
    let generation = s.devices.generation;
    s.devices.pending = true;
    s.devices.note = None;
    let item = c.item().map_or_else(|| json!({ "title": c.title, "positionMs": c.at, "durationMs": c.length }), |i| json!(i));
    let command = json!({ "type": "cast", "key": c.key, "cast": item, "sound": c.sound, "words": c.words });
    let (path, id) = (format!("/api/devices/{}/command", crate::enc(id)), id.to_string());
    net::post_then(&s.handle, &path, command.to_string(), move |s, result, tx| {
        let sent = result.as_ref().is_ok_and(|v| v["sent"] == true);
        // The playlist may allow one stream, and the TV's comes from here.
        if sent && playing_here && s.devices.play_attempt == attempt { s.stop(tx); }
        else if s.devices.generation != generation { return; }
        s.devices.pending = false;
        if sent {
            show(s, None);
            s.devices.remote = Some(id);
        } else {
            let why = result.ok().and_then(|v| v["error"].as_str().map(str::to_string));
            s.devices.note = Some(why.unwrap_or_else(|| "The TV couldn’t be reached. Try again.".into()));
        }
    });
}

/// Takes the film back from a TV receiver, to go on here from where it is there.
fn take_back(s: &mut State, id: &str, key: String, title: String, at: i64) {
    if s.devices.pending { return; }
    let generation = s.devices.generation;
    s.devices.pending = true;
    send(s, id, json!({"type":"release"}), move |s, tx, _| {
        if generation != s.devices.generation { return; }
        // It plays here also when the TV has let go of it already.
        if s.play.is_some() { s.stop(tx); }
        close(s);
        s.dismiss_sources();
        s.play(Playing { media_key: key, title, start: Some(at.max(0)), ..Default::default() }, vec![]);
    });
}

fn cast(s: &mut State, id: &str) {
    if s.devices.pending { return; }
    let Some(item) = s.devices.choice.clone().or_else(|| current(s)).and_then(|c| c.item()) else { return };
    let playing_here = s.devices.choice.is_none();
    let attempt = s.devices.play_attempt;
    let generation = s.devices.generation;
    s.devices.pending = true;
    send(s, id, json!({"type":"cast","cast":item}), move |s, tx, sent| {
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
fn take_over(s: &mut State, item: CastItem, from: Option<(String, i64)>) {
    if s.devices.pending { return; }
    let Some(media_key) = item.media_key() else { return };
    let generation = s.devices.generation;
    s.devices.pending = true;
    let live = item.kind == "live";
    let resolve = if live { "/api/devices/resolve?category=1" } else { "/api/devices/resolve" };
    net::post_then(&s.handle, resolve, json!(item).to_string(), move |s, result, tx| {
        if generation != s.devices.generation { return; }
        if !result.as_ref().is_ok_and(|v| v["ready"] == true) {
            show(s, None);
            s.devices.note = Some("This title isn’t available in your playlists here.".into());
            return;
        }
        let category = result.ok().and_then(|v| v["category"].as_str().map(str::to_owned));
        if live && !category_allowed(s, category.as_deref()) {
            show(s, None);
            s.devices.note = Some("This channel is hidden or its category is unavailable.".into());
            return;
        }
        let start = move |s: &mut State, tx: &mut Tx, elapsed: i64| {
            if generation != s.devices.generation { return; }
            if live && !category_allowed(s, category.as_deref()) { return; }
            let pos = if item.kind == "live" { 0 } else { item.position_ms.saturating_add(elapsed).max(0) };
            if s.play.is_some() { s.stop(tx); }
            close(s);
            s.dismiss_sources();
            s.play(Playing { media_key, title:item.title, start:Some(pos), ..Default::default() }, vec![]);
        };
        if let Some((id, at)) = from {
            send(s, &id, json!({"type":"release"}), move |s, tx, sent| {
                if generation != s.devices.generation { return; }
                if sent { start(s, tx, if at > 0 { now().saturating_sub(at).clamp(0, 180_000) } else { 0 }); }
                else { lost(s); }
            });
        } else { start(s, tx, 0); }
    });
}

pub(crate) fn receive(s: &mut State, tx: &mut Tx, cmd: Value) {
    if !s.signed_in() { return; }
    let ms = cmd["ms"].as_i64().unwrap_or(0);
    let kind = cmd["type"].as_str().unwrap_or("");
    match kind {
        "cast" => if let Ok(item) = serde_json::from_value(cmd["cast"].clone()) {
            close(s);
            take_over(s, item, None);
        },
        "stop" => {
            // Stop only ends playback here (and stopping closes this sheet via
            // playback_changed); with nothing playing it leaves an unrelated sheet open.
            if s.play.is_some() { s.stop(tx); }
        }
        "release" => {
            close(s);
            if s.play.is_some() { s.stop(tx); }
        }
        "text" if s.devices.focused && s.tv_keys => {
            // Reject text meant for a field that is no longer the one open here (the TV user
            // switched fields while the phone was typing). An older sender that omits "field"
            // keeps working, gated only by the keyboard still being open.
            let field_ok = cmd["field"].as_str().filter(|f| !f.is_empty()).map_or(true, |f| f == s.tv_field_key);
            if field_ok {
                let text = cmd["text"].as_str().unwrap_or("").to_string();
                s.tv_set_field_text(text);
                // Force the next poll to re-broadcast presence even when nothing is playing
                // (presence_at alone only takes effect while playing): peers see the new field
                // text for a non-secure field, or the unchanged secure metadata, at once.
                s.devices.reported_text = None;
                s.devices.presence_at = 0.0;
            }
        }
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
                85 => { if let Some(p) = &mut s.play { p.toggle(); } return; }
                126 => { if let Some(p) = &mut s.play { if !p.playing() { p.toggle(); } } return; }
                127 => { if let Some(p) = &mut s.play { if p.playing() { p.toggle(); } } return; }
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
        _ => if let Some(p) = &mut s.play {
            match kind {
                "playPause" => p.toggle(),
                "pause" if p.playing() => p.toggle(),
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

fn chip(text: &str, press: impl Fn(&mut State) + 'static) -> El {
    // TV: 41pt targets (the native chip token; was 48pt at the preview scale). Phone
    // (compact touch layout): 44pt targets, so every chip here — Back/Close,
    // Remote/Play on/Watch here, Send and the TV/desktop pad keys — is thumb-sized.
    // Desktop keeps the exact 34pt/13pt chip.
    let tv = crate::ui::on_tv();
    let touch = !tv && crate::ui::compact();
    el().h(if tv { tv_metrics::CHIP_H } else if touch { 44.0 } else { 34.0 })
        .px(if tv { tv_metrics::CHIP_PX } else if touch { 16.0 } else { 14.0 })
        .radius(if tv { 20.0 } else if touch { 22.0 } else { 17.0 })
        .center().fill(c(0x8FB0D9).alpha(0.13)).gradient(white(0.12), black(0.18)).hover_fill(c(0x8FB0D9).alpha(0.26))
        .border_gradient(1.0, white(0.34), c(0x9DBFEF).alpha(0.15))
        // Inner ring on TV, wash-only elsewhere (was no ring at all): the sheet's
        // chips sit in tight rows on the device cards and pad, where an outside
        // ring would touch the neighbouring controls.
        .cursor(Cursor::Pointer).focusable(true).press_on_return().focus_fill(c(0xB9D2F5).alpha(0.24)).tv_inner_ring()
        .on_press(move |s: &mut State| press(s))
        .child(label(text, if tv { tv_metrics::CONTROL_LABEL } else if touch { 14.0 } else { 13.0 }, 600.0, Color::WHITE))
}

fn remote_key(id: &str, text: &str, command: Value) -> El {
    let id = id.to_string();
    // Stable key per pad button (the pad renders for one remote device at a time), so focus
    // paths stay put across redraws instead of depending on sibling order alone.
    let key = match command["key"].as_i64() {
        Some(k) => format!("remote-key-{k}"),
        None => format!("remote-{}-{}", command["type"].as_str().unwrap_or("action"), command["ms"].as_i64().unwrap_or(0)),
    };
    chip(text, move |s| {
        let generation = s.devices.generation;
        send(s, &id, command.clone(), move |s, _, sent| {
            if generation == s.devices.generation {
                if sent { s.devices.note = None; } else { lost(s); }
            }
        });
    }).key(key)
}

/// One phone remote-pad button: a glyph over its visible label (either may be empty — the
/// D-pad arrows are glyph-only, OK is label-only), at least 44pt both ways, named for
/// assistive tech through its label only (no hover help: this pad is phone-only, and a
/// tapped key's tooltip ghosted over the pad). Sends exactly like `remote_key`, stable key included.
fn pad_button(id: &str, visible: &str, name: &str, glyph: Option<&'static Icon>, command: Value, w: f32, h: f32, radius: f32, big: bool) -> El {
    let id = id.to_string();
    let key = match command["key"].as_i64() {
        Some(k) => format!("remote-key-{k}"),
        None => format!("remote-{}-{}", command["type"].as_str().unwrap_or("action"), command["ms"].as_i64().unwrap_or(0)),
    };
    let mut content = col().items_center().justify_center().gap(if glyph.is_some() && !visible.is_empty() { 2.0 } else { 0.0 });
    if let Some(g) = glyph {
        content = content.child(icon(g, if big { 26.0 } else { 22.0 }).color(Color::WHITE));
    }
    if !visible.is_empty() {
        content = content.child(label(visible, if big { 13.0 } else { 11.0 }, 600.0, Color::WHITE));
    }
    el().size(w, h).radius(radius).center()
        .fill(if big { c(0x8FB0D9).alpha(0.2) } else { c(0x8FB0D9).alpha(0.12) })
        .gradient(white(if big { 0.17 } else { 0.12 }), black(if big { 0.26 } else { 0.18 }))
        .hover_fill(if big { c(0x8FB0D9).alpha(0.34) } else { c(0x8FB0D9).alpha(0.26) })
        .border_gradient(1.0, white(if big { 0.42 } else { 0.3 }), c(0x9DBFEF).alpha(if big { 0.18 } else { 0.13 }))
        .cursor(Cursor::Pointer).focusable(true).press_on_return().focus_fill(c(0xB9D2F5).alpha(0.26)).tv_inner_ring()
        .label(name).key(key)
        .on_press(move |s: &mut State| {
            let generation = s.devices.generation;
            send(s, &id, command.clone(), move |s, _, sent| {
                if generation == s.devices.generation {
                    if sent { s.devices.note = None; } else { lost(s); }
                }
            });
        })
        .child(content)
}

/// The controls of a TV receiver, which has a film and nothing to move about in.
fn tv_pad(id: &str, avail_w: f32, playing: bool, phone: bool) -> El {
    let action = |t: &str, kind: &str, ms: i64| remote_key(id, t, json!({"type":kind,"ms":ms}));
    if !phone {
        let line = || row().w_full().gap(8.0).items_center().justify_center().flex_wrap();
        return col().w_full().items_center().gap(8.0)
            .child(line().child(action("−10 s","seek",-10000)).child(action(if playing { "Pause" } else { "Play" },"playPause",0))
                .child(action("+10 s","seek",10000)).child(action("Stop","stop",0)))
            .child(line().child(action("Vol −","volume",-1)).child(action("Vol +","volume",1)));
    }
    let avail = avail_w.max(180.0);
    let round = if avail >= 260.0 { 64.0 } else { 56.0 };
    let side = ((avail - round - 24.0) / 3.0).max(44.0);
    let button = |visible: &str, name: &str, glyph: &'static Icon, kind: &str, ms: i64| pad_button(id, visible, name, Some(glyph), json!({"type":kind,"ms":ms}), side, 54.0, 16.0, false);
    col().w_full().items_center().gap(10.0)
        .child(row().w_full().gap(8.0).items_center().justify_center()
            .child(button("−10 s", "Back 10 seconds", &icons::REWIND, "seek", -10000))
            .child(pad_button(id, "", if playing { "Pause" } else { "Play" }, Some(if playing { &icons::PAUSE } else { &icons::PLAY }), json!({"type":"playPause","ms":0}), round, round, round / 2.0, true))
            .child(button("+10 s", "Forward 10 seconds", &icons::FORWARD, "seek", 10000))
            .child(button("Stop", "Stop", &icons::STOP, "stop", 0)))
        .child(row().w_full().gap(8.0).items_center().justify_center()
            .child(button("Vol −", "Volume down", &icons::VOLUME_DOWN, "volume", -1))
            .child(button("Vol +", "Volume up", &icons::VOLUME_UP, "volume", 1)))
}

fn pad(id: &str, avail_w: f32, playing: bool, phone: bool) -> El {
    if !phone {
        let key = |t: &str, k: i32| remote_key(id, t, json!({"type":"key","key":k}));
        let action = |t: &str, kind: &str, ms: i64| remote_key(id, t, json!({"type":kind,"ms":ms}));
        // Full-width wrapping lines (unchanged TV/desktop pad): on a narrow panel the 4-chip
        // rows wrap to a second line instead of clipping; centered, so wide panels look as before.
        let line = || row().w_full().gap(8.0).items_center().justify_center().flex_wrap();
        return col().w_full().items_center().gap(8.0)
            .child(key("↑",19))
            .child(line().child(key("←",21)).child(key("OK",23)).child(key("→",22)))
            .child(key("↓",20))
            .child(line().child(key("Back",4)).child(key("Menu",82)).child(key("Info",165)).child(key("Guide",172)))
            .child(line().child(action("−10 s","seek",-10000)).child(action("Play / pause","playPause",0))
                .child(action("+10 s","seek",10000)).child(action("Stop","stop",0)))
            .child(line().child(action("Vol −","volume",-1)).child(action("Vol +","volume",1))
                .child(key("On now",166)));
    }
    // Phone pad: a circular D-pad (arrow glyphs around a big OK) over labelled 54pt rows.
    // Widths derive from the card's inner width so 360dp and 412dp phones fit with no wrap:
    // four across at (avail-24)/4 (≥47pt even at 320dp), and the seek row's sides shrink
    // around the larger centred play/pause circle. Every control keeps its stable key.
    let avail = avail_w.max(180.0);
    let arrow = if avail >= 260.0 { 56.0 } else { 48.0 };
    let ok = if avail >= 260.0 { 72.0 } else { 60.0 };
    let play_d = if avail >= 260.0 { 64.0 } else { 56.0 };
    let key_w = ((avail - 24.0) / 4.0).max(44.0);
    let side_w = ((avail - play_d - 24.0) / 3.0).max(44.0);
    let kbtn = |visible: &str, name: &str, glyph: Option<&'static Icon>, code: i32, w: f32, h: f32, radius: f32| {
        pad_button(id, visible, name, glyph, json!({"type":"key","key":code}), w, h, radius, false)
    };
    let abtn = |visible: &str, name: &str, glyph: Option<&'static Icon>, kind: &str, ms: i64, w: f32, h: f32, radius: f32| {
        pad_button(id, visible, name, glyph, json!({"type":kind,"ms":ms}), w, h, radius, false)
    };
    // The D-pad well: a recessed navy glass inset (darker than the card, sheen + rim), so the
    // frosted round keys read as raised controls sitting in it rather than flat marks on the card.
    let dpad = el().radius(120.0).px(8.0).py(8.0).center().fill(c(0x0C1524).alpha(0.38)).gradient(white(0.08), black(0.2)).border_gradient(1.0, white(0.26), c(0x9DBFEF).alpha(0.12))
        .child(col().items_center().gap(8.0)
            .child(kbtn("", "Up", Some(&icons::CHEVRON_UP), 19, arrow, arrow, arrow / 2.0))
            .child(row().gap(12.0).items_center()
                .child(kbtn("", "Left", Some(&icons::CHEVRON_LEFT), 21, arrow, arrow, arrow / 2.0))
                .child(pad_button(id, "OK", "OK", None, json!({"type":"key","key":23}), ok, ok, ok / 2.0, true))
                .child(kbtn("", "Right", Some(&icons::CHEVRON_RIGHT), 22, arrow, arrow, arrow / 2.0)))
            .child(kbtn("", "Down", Some(&icons::CHEVRON_DOWN), 20, arrow, arrow, arrow / 2.0)));
    let quad = |a: El, b: El, c: El, d: El| row().w_full().gap(8.0).items_center().justify_center().child(a).child(b).child(c).child(d);
    col().w_full().items_center().gap(10.0)
        .child(dpad)
        .child(quad(
            kbtn("Back", "Back", Some(&icons::BACK), 4, key_w, 54.0, 16.0),
            kbtn("Menu", "Menu", Some(&icons::MENU), 82, key_w, 54.0, 16.0),
            kbtn("Info", "Info", Some(&icons::INFO), 165, key_w, 54.0, 16.0),
            kbtn("Guide", "Guide", Some(&icons::LIVE), 172, key_w, 54.0, 16.0),
        ))
        .child(row().w_full().gap(8.0).items_center().justify_center()
            .child(abtn("−10 s", "Back 10 seconds", Some(&icons::REWIND), "seek", -10000, side_w, 54.0, 16.0))
            .child(pad_button(id, "", "Play / pause", Some(if playing { &icons::PAUSE } else { &icons::PLAY }), json!({"type":"playPause","ms":0}), play_d, play_d, play_d / 2.0, true))
            .child(abtn("+10 s", "Forward 10 seconds", Some(&icons::FORWARD), "seek", 10000, side_w, 54.0, 16.0))
            .child(abtn("Stop", "Stop", Some(&icons::STOP), "stop", 0, side_w, 54.0, 16.0)))
        // Live TV: what else is on, over the picture, in the room of two buttons.
        .child(row().w_full().gap(8.0).items_center().justify_center()
            .child(abtn("Vol −", "Volume down", Some(&icons::VOLUME_DOWN), "volume", -1, key_w, 54.0, 16.0))
            .child(abtn("Vol +", "Volume up", Some(&icons::VOLUME_UP), "volume", 1, key_w, 54.0, 16.0))
            .child(kbtn("On now", "What else is on", Some(&icons::LIBRARY), 166, 2.0 * key_w + 8.0, 54.0, 16.0)))
}

/// The Devices list, under its button (a TV has it in the menu under its last one): this PC or the home server first, then the others.
fn menu(s: &State, w: f32) -> El {
    let d = &s.devices;
    let line = |key: String, glyph: &'static Icon, name: &str, about: String, lit: bool, dot: Option<u32>| row().key(key).w_full().h(54.0).px(10.0).gap(12.0).radius(12.0).items_center()
        .cursor(Cursor::Pointer).hover_fill(white(0.08)).tv().tv_inner_ring().focus_fill(white(0.12))
        .child(el().size(22.0, 22.0).child(icon(glyph, 20.0).color(white(if lit { 0.9 } else { 0.45 })))
            .children(dot.map(|hue| el().absolute(14.0, 13.0).size(10.0, 10.0).radius(5.0).fill(c(hue)).border(2.0, c(0x161514)))))
        .child(col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(label(name, 14.0, 600.0, white(if lit { 1.0 } else { 0.6 })).truncate())
            .children((!about.is_empty()).then(|| label(about, 12.0, 400.0, white(if lit { 0.6 } else { 0.45 })).truncate())));
    let (name, about) = crate::ui::server_labels(s);
    let name = name.strip_prefix("jaskTV server on ").or_else(|| name.strip_prefix("jaskTV on ")).unwrap_or(name);
    let server = line("device-server".into(), &icons::SERVER, name, about, true, crate::ui::server_dot(s).or(Some(0x8A8A8A)));
    let mut list = col().w_full().child(if crate::ui::on_tv() { server.autofocus() } else { server }.help("Server settings").child(icon(&icons::GEAR, 16.0).color(white(0.55)))
        .on_press(|s: &mut State, tx: &mut Tx| { close(s); s.open_settings(crate::ui::settings::Page::Server, tx); }));
    // Those here first, then the ones seen last.
    let mut rows: Vec<&Value> = d.rows.iter().flatten().filter(|x| x["id"].is_string()).collect();
    rows.sort_by_key(|x| (x["near"] != true, -x["lastSeen"].as_i64().unwrap_or(0)));
    let away = rows.iter().position(|x| x["near"] != true).unwrap_or(rows.len());
    rows.truncate(away + 3);
    if !rows.is_empty() { list = list.child(el().mx(10.0).my(6.0).h(1.0).fill(white(0.09))); }
    for x in &rows {
        let (id, near, p) = (x["id"].as_str().unwrap_or("").to_string(), x["near"] == true, &x["presence"]);
        let glyph = match x["kind"].as_str() { Some("tv") => &icons::TV, Some("tablet") => &icons::TABLET, Some("desktop" | "core") => &icons::SERVER, _ => &icons::PHONE };
        let from_here = s.pc.as_ref().and_then(|pc| pc["streaming"].as_array()).is_some_and(|all| all.iter().any(|t| t["on"] == x["name"]));
        let about = match p["title"].as_str() {
            Some(title) if near => format!("{} {title}{}", if p["playing"] == true { "Watching" } else { "Paused:" }, if from_here { ", from this PC" } else { "" }),
            _ if from_here => "Playing from this PC".into(),
            _ if near => "On this Wi-Fi".into(),
            _ => match now().saturating_sub(x["lastSeen"].as_i64().unwrap_or_else(now)) / 60_000 { m if m < 60 => "Away".into(), m if m < 1440 => format!("Away for {}h", m / 60), m => format!("Away for {}d", m / 1440) },
        };
        let mut one = line(format!("device-{}", crate::enc(&id)), glyph, x["name"].as_str().unwrap_or("Device"), about, near, near.then_some(0x7BD88F)).help("Remote");
        if let Some(take) = watch_here(&id, x) {
            one = one.child(el().key(format!("watch-here-{}", crate::enc(&id))).h(30.0).px(12.0).radius(15.0).center().fill(white(0.12)).hover_fill(white(0.2)).cursor(Cursor::Pointer)
                .tv().on_press(move |s: &mut State| take(s)).child(label("Watch here", 12.5, 600.0, Color::WHITE)));
        }
        list = list.child(one.on_press(move |s: &mut State| { s.devices.remote = Some(id.clone()); s.devices.text_draft = rune::TextEdit::new(""); }));
    }
    let word = d.note.clone().or_else(|| rows.is_empty().then(|| if d.rows.is_none() { "Looking for devices…" } else if s.signed_in() { "Open jaskTV on your TV or phone, and it shows up here." } else { "Sign in to see your TV and phone here." }.to_string()));
    let list = list.children(word.map(|t| label(t, 13.0, 400.0, white(0.6)).wrap().px(10.0).py(8.0)));
    #[cfg(windows)]
    let list = list.children(jasktv_core::screen_page().map(|page| {
        let copied = d.copied;
        let direct = page.trim_start_matches("http://").to_string();
        let (shown, address, or) = match &d.short { Some(short) => (short.clone(), format!("https://{short}"), Some(format!("Or {direct}"))), None => (direct, page, None) };
        col().key("devices-page").w_full().gap(10.0)
            .child(el().mx(10.0).mt(6.0).h(1.0).fill(white(0.09)))
            .child(col().w_full().px(10.0).gap(4.0).child(label("Watch on any other screen", 14.0, 600.0, white(0.9)))
                .child(label("Open this address in the browser of a TV, laptop or tablet on the same Wi-Fi. It then shows up in this list, and you can play films on it from here.", 12.0, 400.0, white(0.55)).wrap()))
            .child(row().key("devices-page-copy").w_full().h(42.0).pl(14.0).pr(12.0).gap(10.0).radius(12.0).items_center().fill(white(0.07)).hover_fill(white(0.13)).cursor(Cursor::Pointer)
                .help(if copied { "" } else { "Copy" }).label("Copy the address").focusable(true).press_on_return().focus_fill(white(0.14))
                .on_press(move |s: &mut State, tx: &mut Tx| { tx.copy(address.clone()); s.devices.copied = true; })
                .child(label(shown, 14.0, 600.0, Color::WHITE).truncate().grow(1.0).shrink())
                .children(copied.then(|| label("Copied", 12.0, 500.0, white(0.6))))
                .child(icon(if copied { &icons::CHECK } else { &COPY }, 16.0).color(white(0.75))))
            .children(or.map(|or| label(or, 12.0, 400.0, white(0.45)).px(14.0).pb(4.0)))
    }));
    crate::components::glass_menu(col().key("devices").anchored_fit(if crate::ui::on_tv() { "nav-settings" } else { "nav-devices" }, rune::Side::Bottom, rune::Align::End, 10.0).anchored_margin(12.0).w((w - 24.0).min(340.0)).padding(8.0).radius(18.0).min_h(0.0).scroll(ScrollSpec::default()), 32.0, if crate::ui::on_tv() { 0.92 } else { 0.55 })
        .role("dialog").label("Devices").modal(true, close).directional_focus().on_background_press(|_: &mut State| {}).child(list)
}

#[cfg(windows)]
static COPY: Icon = Icon {
    name: "jasktv-copy",
    view: 24.0,
    body: r#"<rect x="9" y="9" width="11" height="11" rx="2.5" stroke="currentColor" stroke-width="1.8" fill="none"/><path d="M5.5 15H5a1.5 1.5 0 0 1-1.5-1.5V5A1.5 1.5 0 0 1 5 3.500h8.500A1.500 1.500 0 0 1 15 5v.5" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round"/>"#,
};

/// What plays on another device, to be gone on with here.
fn watch_here(id: &str, device: &Value) -> Option<impl Fn(&mut State) + 'static> {
    let p = &device["presence"];
    let (target, at) = (id.to_string(), p["positionMs"].as_i64().unwrap_or(0));
    // A TV without jaskTV only has what was sent to it.
    let sent = p["key"].as_str().filter(|_| device["receiver"] == true).map(|key| (key.to_string(), p["title"].as_str().unwrap_or("").to_string()));
    let item = (device["near"] == true && device["receiver"] != true).then(|| serde_json::from_value::<CastItem>(p["item"].clone()).ok()).flatten().map(|mut item| {
        item.position_ms = p["positionMs"].as_i64().unwrap_or(item.position_ms);
        (item, if p["playing"] == true { p["at"].as_i64().unwrap_or(0) } else { 0 })
    });
    (sent.is_some() || item.is_some()).then(|| move |s: &mut State| match (&sent, &item) {
        (Some((key, title)), _) => take_back(s, &target, key.clone(), title.clone(), at),
        (_, Some((item, since))) => take_over(s, item.clone(), Some((target.clone(), *since))),
        _ => {}
    })
}

pub fn sheet(s: &State, h: f32, w: f32) -> El {
    let d = &s.devices;
    // A phone and a TV have the button it hangs from only while no title is open.
    if (crate::ui::desktop_layout() || s.open.is_empty()) && d.remote.is_none() && d.choice.is_none() && !d.pending && s.play.is_none() { return menu(s, w); }
    // TV: a wider panel (476pt native, was 560pt at the preview scale) so the 41pt
    // remote-pad rows fit without wrapping. Phone: a centred sheet up to 520pt with
    // 16pt margins each side (380pt at 412dp, 328pt at 360dp); at 320dp the 280pt floor
    // still leaves the pad's 44pt minimums intact. The list keeps its max-height scroll,
    // so long lists and the remote pad scroll instead of clipping.
    let tv = crate::ui::on_tv();
    let phone = !tv && (crate::ui::compact() || w < 620.0);
    let panel_w = if tv { (w - 61.0).clamp(238.0, tv_metrics::DEVICES_PANEL_MAX_W) } else { (w - 32.0).clamp(280.0, 520.0) };
    // The card's inner width: panel padding (20px phone / 22px else, ×2) + card padding (16px, ×2).
    let bar_w = (panel_w - if phone { 72.0 } else { 76.0 }).max(120.0);
    let choice = d.choice.clone().or_else(|| current(s));
    let can_cast = choice.as_ref().is_some_and(|c| c.item().is_some());
    let to_tv = choice.as_ref().is_some_and(Choice::goes_to_a_tv);
    let title = if d.remote.is_some() {
        "Remote"
    } else if can_cast || to_tv {
        "Play on"
    } else {
        "Devices"
    };
    let mut head = row().w_full().items_center().gap(12.0);
    // The modal's entry stop: Back when driving a remote, otherwise Close (arrows move into the list).
    let remote = d.remote.is_some();
    if remote {
        head = head.child(chip("Back", |s| s.devices.remote = None).key("devices-back").autofocus());
    }
    head = head
        .child(label(title, if tv { 18.0 } else { 21.0 }, 600.0, Color::WHITE).grow(1.0).shrink().truncate())
        .child(if remote { chip("Close", close).key("devices-close") } else { chip("Close", close).key("devices-close").autofocus() });
    let mut list = col().w_full().gap(12.0);
    let mut count = 0;
    // Core resolves live names and distinguishes same-name devices. Keep its labels intact.
    for device in d.rows.iter().flatten() {
        let Some(id) = device["id"].as_str() else {
            continue;
        };
        if d.remote.as_deref().is_some_and(|r| r != id) {
            continue;
        }
        count += 1;
        let near = device["near"] == true;
        let p = &device["presence"];
        // A TV that has no jaskTV: it plays what this device hands it, and nothing else can be asked of it.
        let receiver = device["receiver"] == true;
        let name = device["name"].as_str().unwrap_or("Device");
        let kind = device["kind"].as_str().unwrap_or("");
        let (glyph, kind_label) = match kind {
            "tv" => (&icons::TV, "TV"),
            "tablet" => (&icons::TABLET, "Tablet"),
            "desktop" => (&icons::SERVER, "Desktop"),
            "core" => (&icons::SERVER, "Server"),
            "phone" => (&icons::PHONE, "Phone"),
            _ => (&icons::PHONE, "Device"),
        };
        let platform = device["platform"]
            .as_str()
            .filter(|x| !x.is_empty())
            .map(str::to_string)
            .or_else(|| {
                p["platform"]
                    .as_str()
                    .filter(|x| !x.is_empty())
                    .map(str::to_string)
            });
        let subtitle = match &platform {
            Some(pl) => format!("{pl} · {kind_label}"),
            None => kind_label.to_string(),
        };
        let mut status = if near {
            "On this Wi-Fi".to_string()
        } else {
            "Away".to_string()
        };
        if near {
            if let Some(ms) = device["rtt"].as_i64().filter(|m| *m > 0) {
                status.push_str(&format!(" · {ms} ms"));
            }
        }
        let seen = match device["lastSeen"].as_i64() {
            Some(t) if t > 0 => {
                let ago = now().saturating_sub(t);
                if ago < 60_000 {
                    " · just now".to_string()
                } else if ago < 3_600_000 {
                    format!(" · {}m ago", ago / 60_000)
                } else if ago < 86_400_000 {
                    format!(" · {}h ago", ago / 3_600_000)
                } else {
                    format!(" · {}d ago", ago / 86_400_000)
                }
            }
            _ => String::new(),
        };
        let dot = if near { c(0x66BB6A) } else { white(0.35) };
        // Phone: the status line ("On this Wi-Fi · 193 ms · 7m ago" / "Away · 2h ago") sits
        // under the name/kind so it wraps in full instead of truncating beside it at 360dp.
        // TV/desktop keep it as the right-hand dot+label column, as before.
        let status_text = format!("{status}{seen}");
        let mut text_col = col()
            .grow(1.0)
            .shrink()
            .gap(2.0)
            .min_w(0.0)
            .child(label(name, if tv { tv_metrics::CONTROL_LABEL } else { 15.0 }, 600.0, Color::WHITE).truncate())
            .child(label(subtitle, if tv { tv_metrics::CAPTION } else { 12.0 }, 500.0, white(0.6)).truncate());
        if phone {
            text_col = text_col.child(
                row()
                    .gap(6.0)
                    .items_center()
                    .child(el().size(8.0, 8.0).radius(4.0).fill(dot).shrink())
                    .child(label(status_text.clone(), 12.0, 500.0, white(0.65)).wrap()),
            );
        }
        let mut head_row = row()
            .w_full()
            .gap(12.0)
            .items_center()
            .child(
                el().size(if phone { 46.0 } else if tv { 36.0 } else { 42.0 }, if phone { 46.0 } else if tv { 36.0 } else { 42.0 })
                    .radius(if phone { 14.0 } else if tv { 10.0 } else { 12.0 })
                    .center()
                    .fill(c(0x8FB0D9).alpha(0.17))
                    .gradient(white(0.12), black(0.16))
                    .border_gradient(1.0, white(0.34), c(0x9DBFEF).alpha(0.15))
                    .child(icon(glyph, if phone { 24.0 } else if tv { 19.0 } else { 22.0 }).color(Color::WHITE)),
            )
            .child(text_col);
        if !phone {
            head_row = head_row.child(
                row()
                    .gap(6.0)
                    .items_center()
                    .shrink()
                    .child(el().size(8.0, 8.0).radius(4.0).fill(dot))
                    .child(
                        label(status_text, 12.0, 500.0, white(0.65))
                            .truncate().shrink(),
                    ),
            );
        }
        // A lifted blue-glass card on the sheet's navy glass: translucent light-blue fill under
        // the sheen, specular rim. No blur of its own — the sheet panel already frosts the page
        // behind, and a second backdrop blur per card would only muddy the text over it.
        let mut card = col()
            .w_full()
            .px(16.0)
            .py(14.0)
            .gap(9.0)
            .radius(if phone { 20.0 } else { 16.0 })
            .fill(c(0x7FA3CF).alpha(0.13));
        card = if crate::ui::desktop_layout() { card.fill(white(0.06)) } else { card.gradient(white(0.1), black(0.16)).border_gradient(1.0, white(0.28), c(0x9DBFEF).alpha(0.12)) };
        card = card.child(head_row);
        if let Some(t) = p["title"].as_str() {
            let state = if p["starting"] == true {
                "Starting…"
            } else if p["playing"] == true {
                "Playing"
            } else {
                "Paused"
            };
            let elapsed = if p["playing"] == true {
                now()
                    .saturating_sub(p["at"].as_i64().unwrap_or_else(now))
                    .clamp(0, 180_000)
            } else {
                0
            };
            let pos = p["positionMs"]
                .as_i64()
                .unwrap_or(0)
                .saturating_add(elapsed);
            let dur = p["durationMs"].as_i64().unwrap_or(0);
            let time = if dur > 0 {
                format!(
                    " · {} / {}",
                    clock_text(pos as f64 / 1000.0),
                    clock_text(dur as f64 / 1000.0)
                )
            } else {
                String::new()
            };
            let detail = p["detail"].as_str().filter(|x| !x.trim().is_empty()).map(|x| format!(" · {x}")).unwrap_or_default();
            card = card
                .child(label(format!("{state} · {t}{detail}{time}"), 13.0, 400.0, white(0.8)).wrap());
        }
        if let Some(why) = device["problem"].as_str() {
            card = card.child(label(why.to_string(), 13.0, 500.0, white(0.85)).wrap());
        }
        if d.remote.is_some() {
            // Away devices show the pad too, with why it cannot reach them; presses that
            // fail answer with the "Connection lost" note below, so nothing looks dead.
            if !near {
                card = card.child(label(
                    "Away from this Wi-Fi. The remote works when both devices are on the same Wi-Fi.",
                    12.0,
                    400.0,
                    white(0.65),
                ).wrap());
            }
            if p["remote"] != true && !receiver {
                card = card.child(label(
                    format!("Open jaskTV on {name} to use the arrows."),
                    12.0,
                    400.0,
                    white(0.65),
                ).wrap());
            }
            if p["title"].as_str().is_none() {
                card = card.child(label("Nothing playing", 13.0, 400.0, white(0.65)));
            }
            if let Some(te) = p.get("textEntry").filter(|v| v.is_object()).filter(|_| near) {
                let field_label = te["label"].as_str().unwrap_or("Text");
                let secure = te["secure"].as_bool().unwrap_or(false);
                let placeholder = if secure { format!("Type {field_label} (hidden)") } else { field_label.to_string() };
                // A textbox is its own focus stop (caret/selection shows focus, and text fields
                // draw no ring), so no `.tv()`: that also sets press_on_return, which is for
                // buttons and must not claim Return inside an edit field. The sheet panel is
                // directional_focus, so arrows/Tab still move between this box, Send and the pad;
                // on a phone/desktop a tap or click focuses it and the IME/hardware keys type.
                let input = text_input(&s.devices.text_draft, TextStyle::new(16.0, 400.0))
                    .key("remote-text-input")
                    .label("Text for the other device")
                    .placeholder(placeholder, white(0.42))
                    .color(Color::WHITE)
                    .grow(1.0).shrink().min_w(0.0)
                    .no_focus_ring()
                    .on_edit(|s: &mut State| &mut s.devices.text_draft);
                let target = id.to_string();
                // The field this text is for, as last broadcast by the TV; omitted from the
                // command entirely when an older TV presence has no field identity.
                let field = te["field"].as_str().filter(|f| !f.is_empty()).map(str::to_owned);
                let send_btn = chip("Send", move |s| {
                    if s.devices.text_sending { return; }
                    let text = s.devices.text_draft.text.clone();
                    if text.is_empty() { return; }
                    let generation = s.devices.generation;
                    let target = target.clone();
                    s.devices.text_sending = true;
                    let mut command = json!({"type":"text","text":text});
                    if let Some(f) = &field { command["field"] = json!(f); }
                    let sent_text = command["text"].as_str().unwrap_or("").to_string();
                    send(s, &target, command, move |s, _, sent| {
                        // As in remote_key/cast: a late answer must not clear a draft typed
                        // after the sheet was closed and reopened, or resurrect a note there.
                        // (close() already reset text_sending for the new session, and a new
                        // session's own send may own the flag now, so leave it when stale.)
                        if generation != s.devices.generation { return; }
                        s.devices.text_sending = false;
                        if sent {
                            // Clear only if the draft is still exactly what was sent; text
                            // typed while the send was in flight belongs to the next Send.
                            if s.devices.text_draft.text == sent_text {
                                s.devices.text_draft = rune::TextEdit::new("");
                            }
                            s.devices.note = Some("Text sent to the other device.".into());
                        } else { lost(s); }
                    });
                }).key("remote-text-send");
                card = card.child(
                    col().key("remote-text-entry").w_full().gap(6.0)
                        .child(label(if secure { format!("Typing on the other device · {field_label}") } else { format!("Type for the other device · {field_label}") }, 13.0, 600.0, white(0.82)).wrap())
                        .child(row().w_full().gap(8.0).items_center()
                            .child(row().grow(1.0).shrink().min_w(0.0).h(46.0).radius(12.0).px(14.0).items_center().fill(c(0x0C1524).alpha(0.45)).gradient(white(0.07), black(0.14)).border_gradient(1.0, white(0.28), c(0x9DBFEF).alpha(0.14)).child(input))
                            .child(send_btn)),
                );
            }
            if let Some(dur) = p["durationMs"].as_i64().filter(|n| *n > 0).filter(|_| near) {
                let target = id.to_string();
                let fraction =
                    (p["positionMs"].as_i64().unwrap_or(0) as f32 / dur as f32).clamp(0.0, 1.0);
                card = card.child(
                    el().w(bar_w)
                        .h(20.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .help(if phone { "" } else { "Seek" }).label("Seek")
                        .on_drag(move |s: &mut State, drag: &mut rune::Drag, _: &mut Tx| {
                            if drag.phase == rune::Phase::Up && !drag.cancelled && drag.w > 0.0 {
                                let ms =
                                    ((drag.x / drag.w).clamp(0.0, 1.0) as f64 * dur as f64) as i64;
                                send(
                                    s,
                                    &target,
                                    json!({"type":"seekTo","ms":ms}),
                                    |s, _, sent| {
                                        if !sent {
                                            lost(s);
                                        }
                                    },
                                );
                            }
                        })
                        .child(
                            el().w_full().h(4.0).radius(2.0).fill(c(0x9DBFEF).alpha(0.25)).child(
                                el().h_full()
                                    .w(bar_w * fraction)
                                    .radius(2.0)
                                    .fill(c(0xC7DFFA)),
                            ),
                        ),
                );
            }
            if receiver {
                if p["title"].is_string() { card = card.child(tv_pad(id, bar_w, p["playing"] == true, phone)); }
            } else {
                card = card.child(label("Use the arrows to control this device.", 12.0, 500.0, white(0.6)).wrap());
                card = card.child(pad(id, bar_w, p["playing"] == true, phone));
            }
            if near && can_cast && !receiver {
                let target = id.to_string();
                card = card.child(row().w_full().justify_center().child(chip("Cast", move |s| cast(s, &target))));
            }
        } else if !d.pending {
            let target = id.to_string();
            // Wrap instead of clipping on narrow phones: Remote + Play on + Watch here exceed
            // the card content width there; wide panels keep the single row.
            // Stable per-device chip keys for testing/focus restoration (labels repeat across
            // cards). `enc` leaves safe ids untouched and percent-encodes any `/` etc., so a
            // key never gains a focus-path separator and ids stay injective.
            let key_id = crate::enc(id);
            let mut actions = row().w_full().gap(8.0).flex_wrap();
            if !receiver || p["title"].is_string() {
                actions = actions.child(chip("Remote", move |s| {
                    s.devices.remote = Some(target.clone());
                    s.devices.text_draft = rune::TextEdit::new("");
                }).key(format!("remote-{key_id}")));
            }
            if receiver && to_tv {
                let target = id.to_string();
                actions = actions.child(chip("Play on", move |s| cast_to_tv(s, &target)).key(format!("play-on-{key_id}")));
            }
            // Remote opens for every device (away shows its warning detail); the LAN-only
            // transfers stay near-only, so Play on / Watch here never offer a dead path.
            if near && can_cast && !receiver {
                let target = id.to_string();
                actions = actions.child(chip("Play on", move |s| cast(s, &target)).key(format!("play-on-{key_id}")));
            }
            if let Some(take) = watch_here(id, device) { actions = actions.child(chip("Watch here", take).key(format!("watch-here-{key_id}"))); }
            card = card.child(actions);
        }
        list = list.child(card);
    }
    // Not every title is one that other jaskTV devices can find by themselves.
    if to_tv && !can_cast && !remote && d.rows.as_ref().is_some_and(|r| !r.iter().any(|r| r["receiver"] == true)) {
        list = list.child(label("This copy can only play on a TV with Chromecast or in a browser, and none is on this Wi-Fi.", 13.0, 400.0, white(0.7)).wrap());
    }
    if count == 0 {
        let msg = if d.rows.is_none() {
            "Looking for devices…"
        } else if !s.signed_in() {
            "No TV with Chromecast is on this Wi-Fi. Log in to see your other jaskTV devices."
        } else {
            "Open jaskTV on another device on this Wi-Fi."
        };
        list = list.child(label(msg, 14.0, 400.0, white(0.7)));
    }
    #[cfg(windows)]
    if let Some(page) = jasktv_core::screen_page().filter(|_| !remote) {
        list = list.child(col().key("devices-page").w_full().gap(2.0).pt(4.0)
            .child(label("To play on any other screen, open this in its browser:", 13.0, 400.0, white(0.7)).wrap())
            .child(label(page, 15.0, 600.0, white(0.95)).wrap()));
    }
    // Shared live glass on desktop and phone (Compose sheet recipe: 16.7pt on phones, dark
    // .70 inner fill); TV and reduced transparency keep the cheap flat fallback. Phone gets
    // the rounder 28pt sheet corner and 20pt padding, TV/desktop keep 22pt. The cool-blue rim
    // overrides the shared rim as this sheet's deliberate navy accent.
    let mut panel = crate::ui::sheet_glass(
        s,
        col()
            .key("devices")
            .w(panel_w)
            .gap(14.0)
            .px(if phone { 20.0 } else { 22.0 })
            .py(20.0)
            .radius(if phone { 28.0 } else { 22.0 }),
        32.0,
        if tv { 0.72 } else { 0.50 }
    )
    .border_gradient(1.0, white(0.38), c(0x9DBFEF).alpha(0.16))
    .role("dialog")
    .label(title)
    .modal(true, close)
    .directional_focus()
    .child(head);
    if phone && !remote {
        panel = panel.child(label("The remote works when both are on the same Wi-Fi.", 13.0, 400.0, white(0.65)).wrap());
    }
    if d.pending {
        panel = panel.child(label("Connecting…", 13.0, 500.0, white(0.7)));
    }
    if let Some(note) = &d.note {
        panel = panel.child(label(note.clone(), 13.0, 500.0, white(0.8)).wrap());
    }
    col()
        .key("devices-scrim")
        .instant_entrances()
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .fill(black(0.35))
        .child(
            panel.child(
                col()
                    .w_full()
                    .max_h((h - if phone { 232.0 } else { 210.0 }).max(150.0))
                    .scroll(ScrollSpec::default())
                    .child(list),
            ),
        )
}
