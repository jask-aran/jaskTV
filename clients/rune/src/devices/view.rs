//! What Devices looks like: the list (under its button, over the player's, or a phone's sheet), and one device's remote.
//!
//! The same rows everywhere. A device that has something on shows whose profile watches what, as the playlist may only
//! allow one stream: taking it from someone else asks first, from yourself it doesn't.
use super::*;
use crate::in_use::On;
use crate::ui::{nav_bar, on_tv, phone_layout, player_panel, profile_face, sheet_glass, watched_picture};

/// Who watches on another of the account's devices now, for the buttons that lead here.
pub(crate) fn elsewhere(s: &State) -> Option<On> {
    s.devices.rows.iter().flatten().filter(|x| x["receiver"] != true).filter_map(|x| On::of(&x["presence"])).min_by_key(|on| (on.mine, on.paused))
}

fn glyph_of(x: &Value) -> &'static Icon {
    match x["kind"].as_str() { Some("tv") => &icons::TV, Some("tablet") => &icons::TABLET, Some("desktop" | "core") => &icons::SERVER, _ => &icons::PHONE }
}

/// How a device is when it has nothing on.
fn idle_words(x: &Value) -> String {
    if x["near"] == true { return "On this Wi-Fi".into(); }
    match now().saturating_sub(x["lastSeen"].as_i64().unwrap_or_else(now)) / 60_000 { m if m < 60 => "Away".into(), m if m < 1440 => format!("Away for {}h", m / 60), m => format!("Away for {}d", m / 1440) }
}

fn pill(key: String, word: &str, strong: bool, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let (tall, size) = if phone_layout() { (38.0, 13.5) } else { (32.0, 12.5) };
    el().key(key).h(tall).px(if phone_layout() { 16.0 } else { 13.0 }).radius(tall / 2.0).center().fill(if strong { Color::WHITE } else { white(0.13) }).hover_fill(if strong { white(0.86) } else { white(0.22) })
        .cursor(Cursor::Pointer).tv().tv_inner_ring().on_press(press).child(label(word, size, 600.0, if strong { Color::BLACK } else { Color::WHITE }))
}

fn rule() -> El { el().mx(10.0).my(6.0).h(1.0).fill(white(0.09)) }

/// A device: what it has on and who watches, or how it is.
fn device_row(s: &State, x: &Value, to_send: Option<&Choice>) -> Option<El> {
    let (phone, d) = (phone_layout(), &s.devices);
    let id = x["id"].as_str()?.to_string();
    let (near, receiver, name) = (x["near"] == true, x["receiver"] == true, x["name"].as_str().unwrap_or("Device"));
    let sends = to_send.map(|c| if receiver { c.goes_to_a_tv() } else { near && c.item().is_some() });
    if sends == Some(false) { return None; }
    let on = On::of(&x["presence"]);
    let from_here = s.pc.as_ref().and_then(|pc| pc["streaming"].as_array()).is_some_and(|all| all.iter().any(|t| t["on"] == x["name"]));
    let lit = near || on.is_some();
    let side = if phone { 40.0 } else { 34.0 };
    let picture = match &on {
        Some(on) => watched_picture(s, on, glyph_of(x), side),
        None => el().size(side, side).radius(side / 2.0).center().fill(white(if lit { 0.09 } else { 0.05 })).child(icon(glyph_of(x), side * 0.5).color(white(if lit { 0.9 } else { 0.45 })))
            .children(near.then(|| el().pin(None, None, Some(-1.0), Some(-1.0)).size(11.0, 11.0).radius(5.5).fill(c(0x7BD88F)).border(2.0, c(0x1A1918)))),
    };
    let (head, about) = match &on { Some(on) => (on.title.clone(), on.line(name)), None => (name.to_string(), if from_here { "Playing from this PC".into() } else { idle_words(x) }) };
    let words = col().grow(1.0).shrink().min_w(0.0).gap(if phone { 3.0 } else { 2.0 })
        .child(label(head, if phone { 15.0 } else { 14.0 }, 600.0, white(if lit { 1.0 } else { 0.55 })).truncate())
        .child(label(about, if phone { 13.0 } else { 12.0 }, 400.0, white(if lit { 0.62 } else { 0.42 })).truncate())
        .children(on.as_ref().and_then(|on| on.done).map(|done| el().w_full().h(3.0).mt(4.0).radius(1.5).fill(white(0.16)).child(el().h_full().w_frac(done).radius(1.5).fill(white(0.85)))));
    let key = crate::enc(&id);
    let mut line = row().key(format!("device-{key}")).w_full().min_h(if phone { 64.0 } else { 54.0 }).px(10.0).py(8.0).gap(if phone { 14.0 } else { 12.0 }).radius(if phone { 16.0 } else { 12.0 }).items_center().child(picture).child(words);
    // Someone else's film isn't stopped by one press.
    let theirs = on.as_ref().is_some_and(|on| !on.mine && !receiver);
    let ask = { let id = id.clone(); move |s: &mut State| s.devices.sure = Some(id.clone()) };
    let sending = { let id = id.clone(); move |s: &mut State| if receiver { cast_to_tv(s, &id) } else { cast(s, &id) } };
    let take = watch_here(&id, x);
    let remote = { let id = id.clone(); move |s: &mut State| { s.devices.remote = Some(id.clone()); s.devices.text_draft = rune::TextEdit::new(""); } };
    if sends.is_some() {
        let (ask, sending) = (ask.clone(), sending.clone());
        line = line.cursor(Cursor::Pointer).hover_fill(white(0.08)).tv().tv_inner_ring().focus_fill(white(0.12)).help(if phone { "" } else { "Play it there" }).on_press(move |s: &mut State| if theirs { ask(s) } else { sending(s) });
        if near && !receiver {
            line = line.child(el().key(format!("remote-{key}")).size(side, side).radius(side / 2.0).center().fill(white(0.1)).hover_fill(white(0.2)).cursor(Cursor::Pointer).help(if phone { "" } else { "Remote" }).label("Remote").tv().tv_inner_ring()
                .on_press(remote).child(icon(&REMOTE, side * 0.5).color(white(0.85))));
        }
    } else {
        if take.is_some() && d.sure.as_deref() != Some(&id) {
            let ask = ask.clone();
            let take = watch_here(&id, x);
            line = line.child(pill(format!("watch-here-{key}"), "Watch here", false, move |s, _| if theirs { ask(s) } else if let Some(take) = &take { take(s) }));
        }
        if near {
            line = line.cursor(Cursor::Pointer).hover_fill(white(0.08)).tv().tv_inner_ring().focus_fill(white(0.12)).help(if phone { "" } else { "Remote" }).on_press(remote);
            if on.is_none() { line = line.child(icon(&REMOTE, if phone { 20.0 } else { 17.0 }).color(white(0.5))); }
        }
    }
    let sure = d.sure.as_deref() == Some(&id) && theirs;
    Some(col().w_full().child(line).children(sure.then(|| {
        let on = on.clone().unwrap_or_default();
        let sends = sends.is_some();
        col().key("device-sure").w_full().pl(side + 24.0).pr(10.0).pb(10.0).gap(10.0)
            .child(label(format!("{} {}. Stop it there and {}?", on.somebody(), if on.paused { "has this paused" } else { "is still watching this" }, if sends { "play yours" } else { "go on here" }), if phone { 13.5 } else { 12.5 }, 400.0, white(0.8)).wrap())
            .child(row().gap(8.0).flex_wrap().child(pill("sure-leave".into(), "Leave it", true, |s, _| s.devices.sure = None).autofocus())
                .child(pill("sure-stop".into(), "Stop it there", false, move |s, _| { s.devices.sure = None; if sends { sending(s) } else if let Some(take) = &take { take(s) } })))
    })))
}

/// The devices, those in use first, then the ones here, then the few seen last.
fn list(s: &State, to_send: Option<&Choice>) -> El {
    let (d, phone) = (&s.devices, phone_layout());
    let mut out = col().w_full();
    if to_send.is_none() {
        let (name, about) = crate::ui::server_labels(s);
        let name = name.strip_prefix("jaskTV server on ").or_else(|| name.strip_prefix("jaskTV on ")).unwrap_or(name);
        let side = if phone { 40.0 } else { 34.0 };
        let server = row().key("device-server").w_full().min_h(if phone { 64.0 } else { 54.0 }).px(10.0).py(8.0).gap(if phone { 14.0 } else { 12.0 }).radius(if phone { 16.0 } else { 12.0 }).items_center()
            .cursor(Cursor::Pointer).hover_fill(white(0.08)).tv().tv_inner_ring().focus_fill(white(0.12)).help(if phone { "" } else { "Server settings" })
            .on_press(|s: &mut State, tx: &mut Tx| { close(s); s.open_settings(crate::ui::settings::Page::Server, tx); })
            .child(el().size(side, side).radius(side / 2.0).center().fill(white(0.09)).child(icon(&icons::SERVER, side * 0.5).color(white(0.9)))
                .child(el().pin(None, None, Some(-1.0), Some(-1.0)).size(11.0, 11.0).radius(5.5).fill(c(crate::ui::server_dot(s).unwrap_or(0x8A8A8A))).border(2.0, c(0x1A1918))))
            .child(col().grow(1.0).shrink().min_w(0.0).gap(if phone { 3.0 } else { 2.0 }).child(label(name, if phone { 15.0 } else { 14.0 }, 600.0, Color::WHITE).truncate())
                .children((!about.is_empty()).then(|| label(about, if phone { 13.0 } else { 12.0 }, 400.0, white(0.62)).truncate())))
            .child(icon(&icons::GEAR, 16.0).color(white(0.5)));
        out = out.child(if on_tv() { server.autofocus() } else { server });
    }
    let mut rows: Vec<&Value> = d.rows.iter().flatten().filter(|x| x["id"].is_string()).collect();
    let on = |x: &Value| On::of(&x["presence"]).is_some();
    rows.sort_by_key(|x| (!on(x), x["near"] != true, -x["lastSeen"].as_i64().unwrap_or(0)));
    let away = rows.iter().position(|x| !on(x) && x["near"] != true).unwrap_or(rows.len());
    rows.truncate(away + 3);
    let shown: Vec<El> = rows.iter().filter_map(|x| device_row(s, x, to_send)).collect();
    let none = shown.is_empty();
    if !none && to_send.is_none() { out = out.child(rule()); }
    for (n, one) in shown.into_iter().enumerate() { out = out.child(if n == 0 && to_send.is_some() && on_tv() { el().w_full().autofocus().child(one) } else { one }); }
    let word = if d.pending { Some("Connecting…".to_string()) } else { d.note.clone().or_else(|| none.then(|| match (&d.rows, to_send) {
        (None, _) => "Looking for devices…",
        (_, Some(c)) if c.item().is_none() => "This copy can only play on a TV with Chromecast or in a browser, and none is on this Wi-Fi.",
        _ if !s.signed_in() => "Sign in to see your TV and phone here. A TV with Chromecast shows up without that.",
        _ => "Open jaskTV on your TV or phone on this Wi-Fi, and it shows up here.",
    }.to_string())) };
    let out = out.children(word.map(|t| label(t, 13.0, 400.0, white(0.65)).wrap().px(10.0).py(8.0)));
    #[cfg(windows)]
    let out = if phone { out } else { out.children(screens(s, to_send.is_some())) };
    out
}

/// The address any other screen in this home can open.
#[cfg(windows)]
fn screens(s: &State, short: bool) -> Option<El> {
    let (d, page) = (&s.devices, jasktv_core::screen_page()?);
    let copied = d.copied;
    let direct = page.trim_start_matches("http://").to_string();
    let (shown, address, or) = match &d.short { Some(short) => (short.clone(), format!("https://{short}"), Some(format!("Or {direct}"))), None => (direct, page, None) };
    let about = if short { "Open this address in its browser, on the same Wi-Fi." } else { "Open this address in the browser of a TV, laptop or tablet on the same Wi-Fi. It then shows up in this list, and you can play films on it from here." };
    Some(col().key("devices-page").w_full().gap(10.0).child(rule())
        .child(col().w_full().px(10.0).gap(4.0).child(label("Watch on any other screen", 14.0, 600.0, white(0.9))).child(label(about, 12.0, 400.0, white(0.55)).wrap()))
        .child(row().key("devices-page-copy").w_full().h(42.0).pl(14.0).pr(12.0).gap(10.0).radius(12.0).items_center().fill(white(0.07)).hover_fill(white(0.13)).cursor(Cursor::Pointer)
            .help(if copied { "" } else { "Copy" }).label("Copy the address").focusable(true).press_on_return().focus_fill(white(0.14))
            .on_press(move |s: &mut State, tx: &mut Tx| { tx.copy(address.clone()); s.devices.copied = true; })
            .child(label(shown, 14.0, 600.0, Color::WHITE).truncate().grow(1.0).shrink())
            .children(copied.then(|| label("Copied", 12.0, 500.0, white(0.6))))
            .child(icon(if copied { &icons::CHECK } else { &COPY }, 16.0).color(white(0.75))))
        .children(or.map(|or| label(or, 12.0, 400.0, white(0.45)).px(14.0).pb(4.0))))
}

#[cfg(windows)]
static COPY: Icon = Icon {
    name: "jasktv-copy",
    view: 24.0,
    body: r#"<rect x="9" y="9" width="11" height="11" rx="2.5" stroke="currentColor" stroke-width="1.8" fill="none"/><path d="M5.5 15H5a1.5 1.5 0 0 1-1.5-1.5V5A1.5 1.5 0 0 1 5 3.500h8.500A1.500 1.500 0 0 1 15 5v.5" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round"/>"#,
};
static REMOTE: Icon = Icon {
    name: "jasktv-remote",
    view: 24.0,
    body: r#"<rect x="7" y="2.500" width="10" height="19" rx="3" stroke="currentColor" stroke-width="1.7" fill="none"/><circle cx="12" cy="8" r="2.200" stroke="currentColor" stroke-width="1.700" fill="none"/><path d="M10.500 14h.01M13.500 14h.01M10.500 17.500h.01M13.500 17.500h.01" stroke="currentColor" stroke-width="1.900" stroke-linecap="round"/>"#,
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

/// Over the player's button: clear of the seek bar between them.
const PLAYER_GAP: f32 = 44.0;

/// The panel around the list or a remote. On a phone a sheet at its foot; else under or over its button, or in the middle when
/// that isn't on screen.
fn framed(s: &State, w: f32, h: f32, title: Option<String>, head: Option<El>, body: El) -> El {
    let (tv, phone, playing) = (on_tv(), phone_layout(), s.play.is_some());
    let wide = if s.devices.remote.is_some() { 400.0 } else { 384.0 };
    let anchor = if !playing && s.devices.choice.is_none() && (crate::ui::desktop_layout() || s.open.is_empty()) { Some((if tv { "nav-settings" } else { "nav-devices" }, rune::Side::Bottom)) }
        else if s.devices.over_button && playing { Some(("player-devices", rune::Side::Top)) } else { None };
    let dialog = |e: El| e.role("dialog").label(if s.devices.remote.is_some() { "Remote" } else { "Devices" }).modal(true, close).directional_focus().on_background_press(|_: &mut State| {});
    let head = head.or_else(|| title.map(|t| label(t, if phone { 18.0 } else { 14.0 }, 600.0, Color::WHITE).truncate().px(10.0).pt(if phone { 6.0 } else { 8.0 }).pb(if phone { 8.0 } else { 6.0 })));
    if phone {
        let panel = sheet_glass(s, col().key("devices").w((w - 16.0).min(520.0)).radius(28.0).px(10.0).pb(12.0), 32.0, 0.55)
            .child(row().w_full().center().pt(8.0).pb(6.0).child(el().w(36.0).h(4.0).radius(2.0).fill(white(0.3)))).children(head)
            .child(col().key("devices-list").w_full().min_h(0.0).max_h((h * 0.86 - 90.0).max(140.0)).scroll(ScrollSpec::default()).child(body));
        return col().key("devices-scrim").instant_entrances().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).justify_end().items_center().pb(8.0 + nav_bar()).fill(black(0.45)).child(dialog(panel));
    }
    let panel = col().key("devices").w((w - 24.0).min(wide)).padding(8.0).radius(18.0).min_h(0.0);
    let panel = if let Some((key, side)) = anchor { panel.anchored_fit(key, side, rune::Align::End, if playing { PLAYER_GAP } else { 10.0 }).anchored_margin(12.0) } else { panel.max_h(h - 48.0) };
    // Over a picture it is what the player's own menus are.
    let panel = if playing { player_panel(panel).fill(c(0x303030).alpha(0.94)).instant_entrances() } else { crate::components::glass_menu(panel, 32.0, if tv { 0.92 } else { 0.55 }) };
    let panel = dialog(panel.scroll(ScrollSpec::default()).children(head).child(body));
    if anchor.is_some() { return panel; }
    col().key("devices-scrim").instant_entrances().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().fill(black(0.35)).child(panel)
}

pub fn sheet(s: &State, h: f32, w: f32) -> El {
    if let Some(x) = s.devices.remote.as_deref().and_then(|id| s.devices.rows.iter().flatten().find(|x| x["id"] == id)) { return remote(s, x, w, h); }
    let choice = s.devices.choice.clone().or_else(|| current(s));
    let title = match &choice { Some(c) if !c.title.is_empty() => Some(format!("Play {} on", c.title)), Some(_) => Some("Play on".into()), None => phone_layout().then(|| "Devices".to_string()) };
    framed(s, w, h, title, None, list(s, choice.as_ref()))
}

/// One device's remote: what it has on, a box to type for it, and its keys.
fn remote(s: &State, device: &Value, w: f32, h: f32) -> El {
    let (tv, phone) = (on_tv(), phone_layout());
    let id = device["id"].as_str().unwrap_or("");
    let (near, receiver, p) = (device["near"] == true, device["receiver"] == true, &device["presence"]);
    let name = device["name"].as_str().unwrap_or("Device");
    let bar_w = if phone { (w - 16.0).min(520.0) - 40.0 } else { (w - 24.0).min(400.0) - 36.0 };
    let on = On::of(p);
    let side = if phone { 40.0 } else { 34.0 };
    let round = |key: &'static str, glyph: &'static Icon, word: &'static str| el().key(key).size(side, side).radius(side / 2.0).center().fill(white(0.1)).hover_fill(white(0.2)).cursor(Cursor::Pointer).help(if phone { "" } else { word }).label(word).tv().tv_inner_ring().child(icon(glyph, side * 0.45).color(Color::WHITE));
    let status = match &on { Some(on) => match (on.mine, &on.name) { (false, Some(n)) => format!("{n} is on it"), _ => idle_words(device) }, None => idle_words(device) };
    let head = row().w_full().px(6.0).py(6.0).gap(12.0).items_center()
        .child(round("devices-back", &icons::BACK, "Back").autofocus().on_press(|s: &mut State| s.devices.remote = None))
        .child(col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(label(name, if tv { 14.0 } else { 16.0 }, 600.0, Color::WHITE).truncate()).child(label(status, 12.5, 400.0, white(0.6)).truncate()))
        .child(round("devices-close", &icons::CLOSE, "Close").on_press(|s: &mut State| close(s)));
    let mut card = col().w_full().px(10.0).pt(6.0).pb(8.0).gap(12.0);
    if let Some(on) = &on {
        let time = p["durationMs"].as_i64().filter(|d| *d > 0).zip(on.done).map(|(d, done)| format!("{} of {}", clock_text(done as f64 * d as f64 / 1000.0), clock_text(d as f64 / 1000.0)));
        let detail = [if on.paused { Some("Paused".to_string()) } else { None }, p["detail"].as_str().filter(|x| !x.trim().is_empty()).map(str::to_string), time].into_iter().flatten().collect::<Vec<_>>().join(", ");
        card = card.child(row().w_full().gap(12.0).items_center().child(watched_picture(s, on, glyph_of(device), side))
            .child(col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(label(on.title.clone(), 15.0, 600.0, Color::WHITE).truncate()).child(label(detail, 12.5, 400.0, white(0.65)).truncate())));
    }
    let word = if let Some(why) = device["problem"].as_str() { Some(why.to_string()) } else if !near { Some("It’s away. The remote works when both are on the same Wi-Fi.".into()) }
        else if p["remote"] != true && !receiver { Some(format!("Open jaskTV on {name} to use the arrows.")) } else if on.is_none() && receiver { Some("Nothing is playing on it.".into()) } else { None };
    card = card.children(word.map(|t| label(t, 13.0, 400.0, white(0.65)).wrap())).children(s.devices.note.clone().map(|t| label(t, 13.0, 500.0, white(0.85)).wrap()));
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
                    .child(row().grow(1.0).shrink().min_w(0.0).h(46.0).radius(12.0).px(14.0).items_center().fill(black(0.45)).gradient(white(0.07), black(0.14)).border_gradient(1.0, white(0.28), white(0.14)).child(input))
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
                    el().w_full().h(4.0).radius(2.0).fill(white(0.25)).child(
                        el().h_full()
                            .w(bar_w * fraction)
                            .radius(2.0)
                            .fill(white(0.92)),
                    ),
                ),
        );
    }
    if !receiver { card = card.child(pad(id, bar_w, p["playing"] == true, phone)); } else if on.is_some() { card = card.child(tv_pad(id, bar_w, p["playing"] == true, phone)); }
    framed(s, w, h, None, Some(head), card)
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
        .fill(if big { white(0.15) } else { white(0.09) })
        .gradient(white(if big { 0.17 } else { 0.12 }), black(if big { 0.26 } else { 0.18 }))
        .hover_fill(if big { white(0.255) } else { white(0.195) })
        .border_gradient(1.0, white(if big { 0.42 } else { 0.3 }), white(if big { 0.18 } else { 0.13 }))
        .cursor(Cursor::Pointer).focusable(true).press_on_return().focus_fill(white(0.26)).tv_inner_ring()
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
    // The D-pad well: a recessed inset (darker than the panel, sheen + rim), so the
    // frosted round keys read as raised controls sitting in it rather than flat marks on the card.
    let dpad = el().radius(120.0).px(8.0).py(8.0).center().fill(black(0.38)).gradient(white(0.08), black(0.2)).border_gradient(1.0, white(0.26), white(0.12))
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
