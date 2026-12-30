//! One device's remote. It is a remote: a frosted body, a ring of arrows round OK, and round keys under it in three columns as
//! wide as the ring. The same on every device; a phone becomes one, over its whole screen. Where there's
//! little height (a phone on its side, a low window, a TV) the keys are beside the ring.
use super::*;
use crate::haptics::{self, Feel, Feels};

/// The body over a film, where glass would have to blur every frame of it.
const BODY: u32 = 0x161618;
/// Light on the glass rather than colours of their own, so the frost goes on under the keys. Of white, how much.
const RING: f32 = 0.06;
const KEY: f32 = 0.095;
const OK: f32 = 0.12;
const OVER: f32 = 0.17;
const DOWN: f32 = 0.27;

/// The body, of the same glass as the list of devices, on every device and a phone's whole screen too.
fn body(s: &State, e: El) -> El {
    if s.play.is_some() { return e.instant_entrances().fill(c(BODY)).gradient(white(0.05), black(0.2)).border_gradient(1.0, white(0.2), white(0.05)); }
    crate::components::glass_sheet(e, 32.0, if on_tv() { 0.92 } else { 0.55 })
}

/// Of the ring's width: a key, the volume keys' height, and the gaps between the rows.
const ROUND: f32 = 0.25;
const VOLUME: f32 = 0.19;
const GAP: f32 = 0.055;
const UNDER_RING: f32 = 0.085;
/// How high ring and keys are together, of the ring's width.
const HIGH: f32 = 1.0 + UNDER_RING + 3.0 * ROUND + 3.0 * GAP + VOLUME;

/// Which keys, for which device, and how large.
struct Keys<'a> { id: &'a str, d: f32, playing: bool, works: bool }

/// What a key shows: a picture, with a word under it where the picture alone could be anything.
struct Face { glyph: Option<&'static Icon>, word: &'static str, name: &'static str }

fn press(code: i32) -> Value { json!({ "type": "key", "key": code }) }
fn act_on(kind: &str, ms: i64) -> Value { json!({ "type": kind, "ms": ms }) }

impl Keys<'_> {
    /// Makes `e` the key that sends `command`. Its name in the tree stays the same whatever is drawn, so the focus stays on it.
    fn sends(&self, e: El, name: &str, command: Value) -> El {
        let key = match command["key"].as_i64() {
            Some(k) => format!("remote-key-{k}"),
            None => format!("remote-{}-{}", command["type"].as_str().unwrap_or("action"), command["ms"].as_i64().unwrap_or(0)),
        };
        let id = self.id.to_string();
        // A pointer rests on them; a thumb doesn't, and would leave the word behind.
        let e = if phone_layout() || on_tv() { e } else { e.help(name.to_string()) };
        e.key(key).label(name.to_string()).cursor(Cursor::Pointer).focusable(true).press_on_return().tv_inner_ring().focus_fill(white(OVER)).hover_fill(white(OVER)).press_fill(white(DOWN))
            .feels_down(if command["key"] == 23 || command["type"] == "playPause" { Feel::Press } else { Feel::Key })
            .on_press(move |s: &mut State| {
                let generation = s.devices.generation;
                send(s, &id, command.clone(), move |s, _, sent| {
                    if generation == s.devices.generation {
                        if sent { s.devices.note = None; } else { lost(s); haptics::say(Feel::Refused); }
                    }
                });
            })
    }

    fn ink(&self) -> Color { white(if self.works { 0.96 } else { 0.4 }) }

    fn round(&self, face: Face, command: Value) -> El {
        let size = self.d * ROUND;
        // No word in a key too small to read it in.
        let face = Face { word: if size < 48.0 { "" } else { face.word }, ..face };
        let e = col().size(size, size).radius(size / 2.0).center().gap(size * 0.03).fill(white(KEY)).border_gradient(1.0, white(0.13), white(0.03))
            .children(face.glyph.map(|g| icon(g, size * if face.word.is_empty() { 0.42 } else { 0.34 }).color(self.ink())))
            .children((!face.word.is_empty()).then(|| label(face.word, (size * 0.165).max(9.5), 600.0, white(if self.works { 0.72 } else { 0.3 }))));
        self.sends(e, face.name, command)
    }

    /// The ring: four ways round a key in the middle. Each way is pressed anywhere in its part of the ring.
    fn ring(&self, ways: [(&'static Icon, &'static str, Value); 4], middle: (Option<&'static Icon>, &'static str, Value)) -> El {
        let d = self.d;
        let ok = d * 0.4;
        let deep = (d - ok) / 2.0;
        let (across, far, mid) = (d * 0.44, d - deep, (d - d * 0.44) / 2.0);
        let at = [(mid, 0.0, across, deep), (0.0, mid, deep, across), (far, mid, deep, across), (mid, far, across, deep)];
        let mut out = el().size(d, d).radius(d / 2.0).fill(white(RING)).border_gradient(1.0, white(0.16), white(0.03)).clip_corners([d / 2.0; 4]);
        for ((glyph, name, command), (x, y, w, h)) in ways.into_iter().zip(at) {
            let way = el().pin(Some(x), Some(y), None, None).size(w, h).radius(w.min(h) / 2.0).center().child(icon(glyph, d * 0.115).color(self.ink()));
            out = out.child(self.sends(way, name, command));
        }
        let (glyph, name, command) = middle;
        let centre = el().pin(Some(deep), Some(deep), None, None).size(ok, ok).radius(ok / 2.0).center().fill(white(OK)).border_gradient(1.0, white(0.2), white(0.05));
        let centre = match glyph { Some(g) => centre.child(icon(g, ok * 0.4).color(self.ink())), None => centre.child(label(name, ok * 0.22, 700.0, self.ink())) };
        out.child(self.sends(centre, name, command).focus_fill(white(DOWN)).hover_fill(white(OVER)).autofocus())
    }

    fn row(&self, keys: [El; 3]) -> El { row().w(self.d).justify_between().children(keys) }

    /// Down and up as one key with two ends.
    fn volume(&self) -> El {
        let (w, h) = (self.d, self.d * VOLUME);
        let end = |glyph: El, name: &str, ms: i64, left: bool| {
            let e = row().w(w / 2.0).h(h).radius(h / 2.0).items_center().px(h * 0.42);
            self.sends(if left { e } else { e.justify_end() }.child(glyph), name, act_on("volume", ms))
        };
        let line = |up: bool| el().size(h * 0.34, h * 0.34).child(el().pin(Some(0.0), Some(h * 0.17 - 1.0), Some(0.0), None).h(2.0).radius(1.0).fill(self.ink()))
            .children(up.then(|| el().pin(Some(h * 0.17 - 1.0), Some(0.0), None, Some(0.0)).w(2.0).radius(1.0).fill(self.ink())));
        row().w(w).h(h).radius(h / 2.0).fill(white(KEY)).border_gradient(1.0, white(0.13), white(0.03))
            .child(end(line(false), "Volume down", -1, true)).child(end(line(true), "Volume up", 1, false))
            .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().inert().child(icon(&SPEAKER, h * 0.46).color(white(if self.works { 0.6 } else { 0.3 }))))
    }

    /// For another jaskTV.
    fn full(&self) -> (El, El) {
        let ring = self.ring([(&icons::CHEVRON_UP, "Up", press(19)), (&icons::CHEVRON_LEFT, "Left", press(21)), (&icons::CHEVRON_RIGHT, "Right", press(22)), (&icons::CHEVRON_DOWN, "Down", press(20))], (None, "OK", press(23)));
        let face = |glyph, word, name| Face { glyph: Some(glyph), word, name };
        let keys = col().gap(self.d * GAP).items_center()
            .child(self.row([self.round(face(&icons::BACK, "", "Back"), press(4)), self.round(face(&icons::MENU, "", "Menu"), press(82)), self.round(face(&icons::INFO, "", "Info"), press(165))]))
            .child(self.row([self.round(face(&icons::REWIND, "", "Back 10 seconds"), act_on("seek", -10000)), self.play(), self.round(face(&icons::FORWARD, "", "Forward 10 seconds"), act_on("seek", 10000))]))
            // Live TV: its guide, and what else is on, over the picture.
            .child(self.row([self.round(face(&icons::LIVE, "Guide", "Guide"), press(172)), self.round(face(&icons::LIBRARY, "On now", "What else is on"), press(166)), self.round(face(&icons::STOP, "Stop", "Stop"), act_on("stop", 0))]))
            .child(self.volume());
        (ring, keys)
    }

    fn play(&self) -> El {
        self.round(Face { glyph: Some(if self.playing { &icons::PAUSE } else { &icons::PLAY }), word: "", name: if self.playing { "Pause" } else { "Play" } }, act_on("playPause", 0))
    }

    /// For a TV that only plays what was sent to it: there's nothing to move about in, so the ring has the film itself.
    fn film(&self) -> (El, El) {
        let ring = self.ring([(&icons::VOLUME_UP, "Volume up", act_on("volume", 1)), (&icons::REWIND, "Back 10 seconds", act_on("seek", -10000)), (&icons::FORWARD, "Forward 10 seconds", act_on("seek", 10000)), (&icons::VOLUME_DOWN, "Volume down", act_on("volume", -1))],
            (Some(if self.playing { &icons::PAUSE } else { &icons::PLAY }), if self.playing { "Pause" } else { "Play" }, act_on("playPause", 0)));
        (ring, self.round(Face { glyph: Some(&icons::STOP), word: "Stop", name: "Stop" }, act_on("stop", 0)))
    }
}

static SPEAKER: Icon = Icon {
    name: "jasktv-speaker",
    view: 24.0,
    body: r#"<path d="M3 9h4.500l5.500-4.500v15L7.500 15H3z" fill="currentColor"/><path d="M16 9a4.200 4.200 0 0 1 0 6M18.500 6.500a7.800 7.800 0 0 1 0 11" stroke="currentColor" stroke-width="1.800" fill="none" stroke-linecap="round"/>"#,
};

/// What is on it, with a bar to move about in it.
fn playing_there(s: &State, device: &Value, on: &On, w: f32) -> El {
    let p = &device["presence"];
    let time = p["durationMs"].as_i64().filter(|d| *d > 0).zip(on.done).map(|(d, done)| format!("{} of {}", clock_text(done as f64 * d as f64 / 1000.0), clock_text(d as f64 / 1000.0)));
    let detail = [on.paused.then(|| "Paused".to_string()), p["detail"].as_str().filter(|x| !x.trim().is_empty()).map(str::to_string), time].into_iter().flatten().collect::<Vec<_>>().join(", ");
    let near = device["near"] == true;
    let bar = p["durationMs"].as_i64().filter(|n| *n > 0 && near).map(|dur| {
        let target = device["id"].as_str().unwrap_or("").to_string();
        el().key("remote-seek-bar").w(w).h(24.0).center().cursor(Cursor::Pointer).label("Seek")
            .on_drag(move |s: &mut State, drag: &mut rune::Drag, _: &mut Tx| {
                haptics::sought(drag, 0.0, &[]);
                if drag.phase != rune::Phase::Up || drag.cancelled || drag.w <= 0.0 { return; }
                let ms = ((drag.x / drag.w).clamp(0.0, 1.0) as f64 * dur as f64) as i64;
                send(s, &target, json!({ "type": "seekTo", "ms": ms }), |s, _, sent| if !sent { lost(s); haptics::say(Feel::Refused); });
            })
            .child(el().w_full().h(4.0).radius(2.0).fill(white(0.18)).child(el().h_full().w_frac(on.done.unwrap_or(0.0)).radius(2.0).fill(white(0.92))))
    });
    col().w(w).gap(4.0)
        .child(row().w_full().gap(12.0).items_center().child(watched_picture(s, on, glyph_of(device), 40.0))
            .child(col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(label(on.title.clone(), 15.0, 600.0, Color::WHITE).truncate()).child(label(detail, 12.5, 400.0, white(0.6)).truncate())))
        .children(bar)
}

/// A box to type in for the other device, while it has one open.
fn typing(s: &State, id: &str, p: &Value) -> Option<El> {
    let te = p.get("textEntry").filter(|v| v.is_object())?;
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
    Some(
        col().key("remote-text-entry").w_full().gap(6.0)
            .child(label(if secure { format!("Typing on the other device · {field_label}") } else { format!("Type for the other device · {field_label}") }, 13.0, 600.0, white(0.82)).wrap())
            .child(row().w_full().gap(8.0).items_center()
                .child(row().grow(1.0).shrink().min_w(0.0).h(46.0).radius(12.0).px(14.0).items_center().fill(black(0.45)).gradient(white(0.07), black(0.14)).border_gradient(1.0, white(0.28), white(0.14)).child(input))
                .child(send_btn)),
    )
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
        .center().fill(white(0.098)).gradient(white(0.12), black(0.18)).hover_fill(white(0.195))
        .border_gradient(1.0, white(0.34), white(0.15))
        // Inner ring on TV, wash-only elsewhere (was no ring at all): the sheet's
        // chips sit in tight rows on the device cards and pad, where an outside
        // ring would touch the neighbouring controls.
        .cursor(Cursor::Pointer).focusable(true).press_on_return().focus_fill(white(0.24)).tv_inner_ring()
        .on_act(move |s: &mut State| press(s))
        .child(label(text, if tv { tv_metrics::CONTROL_LABEL } else if touch { 14.0 } else { 13.0 }, 600.0, Color::WHITE))
}

/// How wide the ring is: as wide as there's room for, and no higher than what is left with the keys under it.
fn ring_size(across: f32, down: f32, high: f32) -> f32 { across.min(down / high).clamp(120.0, 320.0) }

pub(super) fn remote(s: &State, device: &Value, w: f32, h: f32) -> El {
    let (tv, phone) = (on_tv(), phone_layout());
    let id = device["id"].as_str().unwrap_or("");
    let (near, receiver, p) = (device["near"] == true, device["receiver"] == true, &device["presence"]);
    let name = device["name"].as_str().unwrap_or("Device");
    let on = On::of(p);
    let status = match &on { Some(On { mine: false, name: Some(n), .. }) => format!("{n} is on it"), _ => idle_words(device) };
    let word = if let Some(why) = device["problem"].as_str() { Some(why.to_string()) } else if !near && !p["textEntry"].is_object() { Some("It’s away. The remote works when both are on the same Wi-Fi.".into()) }
        else if p["remote"] != true && !receiver { Some(format!("Open jaskTV on {name} to use the arrows.")) } else if on.is_none() && receiver { Some("Nothing is playing on it.".into()) } else { None };

    let (over, under) = if phone { (crate::ui::status_bar(), nav_bar()) } else { (0.0, 0.0) };
    // What stands over the ring, near enough: what is on, a line of words and the box to type in. A TV that is away says of a
    // box only when it takes text from away.
    let typed = p["textEntry"].is_object();
    let about_h = if on.is_some() { 90.0 } else { 0.0 } + if word.is_some() { 46.0 } else { 0.0 } + if typed { 92.0 } else { 0.0 };
    let side = if phone { 44.0 } else { 34.0 };
    let high = if receiver { 1.0 + UNDER_RING + ROUND } else { HIGH };
    let keys_high = if receiver { 1.0 } else { HIGH - 1.0 - UNDER_RING };
    // Under its button a panel has what is left below the app's top row, less its own edges.
    let room = if phone { h - about_h - side - 60.0 } else { h - about_h - side - if tv { 202.0 } else { 190.0 } };
    let beside = if phone { w > h * 1.2 } else { room / high < if tv { 150.0 } else { 125.0 } };
    let d = match (phone, beside) {
        (true, true) => ring_size((w - 96.0) * 0.32, h - 40.0, keys_high.max(1.0)),
        (true, false) => ring_size(w - 72.0, room, high),
        (false, true) => ring_size(224.0, room, keys_high.max(1.0)),
        (false, false) => ring_size(224.0, room, high),
    };
    let keys = Keys { id, d, playing: p["playing"] == true, works: near };
    let controls = (!receiver || on.is_some()).then(|| if receiver { keys.film() } else { keys.full() });

    let round = |key: &'static str, glyph: &'static Icon, word: &'static str| el().key(key).size(side, side).radius(side / 2.0).center().fill(white(KEY)).hover_fill(white(OVER)).press_fill(white(DOWN)).cursor(Cursor::Pointer)
        .help(if phone { "" } else { word }).label(word).tv().tv_inner_ring().child(icon(glyph, side * 0.46).color(Color::WHITE));
    let wide = match (phone, beside) { (true, true) => (w - 96.0 - 2.0 * d).max(180.0), (true, false) => (w - 40.0).min(420.0), (false, true) => 2.0 * d + 24.0, (false, false) => d.max(224.0) };
    // What went wrong stands where the name was: a line of its own would move the keys from under a thumb.
    let title = col().grow(1.0).shrink().min_w(0.0).gap(1.0).items_center();
    let title = if let Some(note) = &s.devices.note { title.child(label(note.clone(), 12.0, 500.0, white(0.9)).wrap().align(rune::Align::Center).max_lines(3)) }
        else { title.child(label(name, if phone { 17.0 } else { 14.5 }, 600.0, Color::WHITE).truncate()).child(label(status, 12.0, 400.0, white(0.55)).truncate()) };
    let head = row().w(wide).h(side.max(46.0)).gap(10.0).items_center().child(round("devices-back", &icons::DEVICES, "Devices").on_press(|s: &mut State| s.devices.remote = None))
        .child(title).child(round("devices-close", &icons::CLOSE, "Close").on_press(|s: &mut State| close(s)));
    let about = (on.is_some() || word.is_some() || typed).then(|| col().w(wide).gap(12.0).items_center().children(on.as_ref().map(|on| playing_there(s, device, on, if phone && !beside { wide.min(d.max(300.0)) } else { wide })))
        .children(word.map(|t| label(t, 13.0, 400.0, white(0.68)).wrap().align(rune::Align::Center).max_w(wide))).children(typing(s, id, p)));

    if phone && beside {
        let (ring, keys) = controls.map_or((None, None), |(a, b)| (Some(a), Some(b)));
        let page = body(s, row().key("remote").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))).border(0.0, white(0.0)).px(24.0).gap(24.0).items_center().justify_center()
            .child(col().w(wide).gap(20.0).child(head).children(about)).children(ring).children(keys);
        return dialog(page, "Remote");
    }
    let controls = controls.map(|(ring, keys)| if beside { row().gap(24.0) } else { col().gap(d * UNDER_RING) }.items_center().child(ring).child(keys));
    if phone {
        // The phone is the remote: its keys low, where a thumb is, and what is on over them.
        let page = body(s, col().key("remote").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))).border(0.0, white(0.0)).pt(over + 8.0).pb(under + 20.0).items_center()
            .child(head).child(el().grow(1.0).min_h(10.0)).children(about).child(el().grow(1.0).min_h(12.0)).children(controls);
        return dialog(page, "Remote");
    }
    let body = body(s, col().key("remote").padding(18.0).gap(16.0).radius(38.0).min_h(0.0).items_center()).shadow(10.0, 34.0, black(0.6));
    let anchor = button(s);
    let body = if let Some((key, at)) = anchor { body.anchored_fit(key, at, rune::Align::End, if s.play.is_some() { PLAYER_GAP } else { 10.0 }).anchored_margin(12.0) } else { body.max_h(h - 24.0) };
    let body = dialog(body.scroll(ScrollSpec::default()).child(head).children(about).children(controls), "Remote");
    if anchor.is_some() { return body; }
    col().key("devices-scrim").instant_entrances().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().fill(black(0.35)).child(body)
}
