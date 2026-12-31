//! What Devices looks like: the list, at the button it was opened from, and one device's remote, which has a phone's whole
//! screen (remote.rs).
//!
//! The same rows everywhere. A device that has something on shows whose profile watches what, as the playlist may only
//! allow one stream: taking it from someone else asks first, from yourself it doesn't.
use super::*;
use crate::in_use::On;
use crate::ui::{nav_bar, on_tv, phone_layout, player_panel, profile_face, sheet_glass, watched_picture};

mod remote;
pub(crate) mod typing;

/// Who watches on another of the account's devices now, for the buttons that lead here.
pub(crate) fn elsewhere(s: &State) -> Option<On> {
    s.devices.rows.iter().flatten().filter(|x| x["receiver"] != true).filter_map(|x| On::of(&x["presence"])).min_by_key(|on| (on.mine, on.paused))
}

pub(super) fn glyph_of(x: &Value) -> &'static Icon {
    match x["kind"].as_str() { Some("tv") => &icons::TV, Some("tablet") => &icons::TABLET, Some("desktop") => &icons::COMPUTER, Some("core") => &icons::SERVER, _ => &icons::PHONE }
}

/// How a device is when it has nothing on.
fn idle_words(x: &Value) -> String {
    if x["near"] == true { return crate::t!("On this Wi-Fi").into(); }
    match now().saturating_sub(x["lastSeen"].as_i64().unwrap_or_else(now)) / 60_000 {
        m if m < 60 => crate::t!("Away").into(),
        m if m < 1440 => crate::tf!("devices.awayHours", "hours" => m / 60),
        m => crate::tf!("devices.awayDays", "days" => m / 1440),
    }
}

/// What a row does, in a word and a picture: a button of its own, or (`press` none) the mark of what pressing its row does.
fn act(key: String, glyph: &'static Icon, word: &str, strong: bool, press: Option<Box<dyn Fn(&mut State, &mut Tx)>>) -> El {
    let (tall, size) = if phone_layout() { (crate::ui::TOUCH, 14.0) } else { (36.0, 13.0) };
    let (fill, over, ink) = if strong { (Color::WHITE, white(0.86), Color::BLACK) } else { (white(0.15), white(0.25), Color::WHITE) };
    let b = row().key(key).h(tall).pl(12.0).pr(15.0).gap(7.0).radius(tall / 2.0).items_center().fill(fill)
        .child(icon(glyph, size + 4.0).color(ink)).child(label(word, size, 600.0, ink)).label(word.to_string());
    match press { Some(press) => b.hover_fill(over).cursor(Cursor::Pointer).tv().tv_inner_ring().on_press(move |s: &mut State, tx: &mut Tx| press(s, tx)), None => b.inert() }
}

fn rule() -> El { el().mx(10.0).my(6.0).h(1.0).fill(white(0.09)) }

fn side() -> f32 { if phone_layout() { 46.0 } else { 40.0 } }

/// A row's picture where nothing is on: the device, and how it is as a dot.
fn device_mark(glyph: &'static Icon, lit: bool, dot: Option<u32>) -> El {
    let side = side();
    el().size(side, side).radius(side / 2.0).center().fill(white(if lit { 0.11 } else { 0.05 })).child(icon(glyph, side * 0.54).color(white(if lit { 0.95 } else { 0.45 })))
        .children(dot.map(|hue| el().pin(None, None, Some(-1.0), Some(-1.0)).size(12.0, 12.0).radius(6.0).fill(c(hue)).border(2.0, c(0x1A1918))))
}

fn words(head: &str, about: String, lit: bool, away: Option<El>) -> El {
    let phone = phone_layout();
    col().grow(1.0).shrink().min_w(0.0).gap(if phone { 3.0 } else { 2.0 })
        .child(label(head, if phone { 15.0 } else { 14.0 }, 600.0, white(if lit { 1.0 } else { 0.55 })).truncate())
        .children((!about.is_empty()).then(|| label(about, if phone { 13.0 } else { 12.0 }, 400.0, white(if lit { 0.62 } else { 0.42 })).wrap().max_lines(2)))
        .children(away)
}

fn line(key: String) -> El {
    let phone = phone_layout();
    row().key(key).w_full().min_h(if phone { 66.0 } else { 58.0 }).px(10.0).py(8.0).gap(if phone { 14.0 } else { 12.0 }).radius(if phone { 16.0 } else { 12.0 }).items_center()
}

fn pressed(e: El, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    e.cursor(Cursor::Pointer).hover_fill(white(0.08)).tv().tv_inner_ring().focus_fill(white(0.12)).on_press(press)
}

/// A device: what it has on and who watches, or how it is. With nothing on, pressing it anywhere does what its button says.
fn device_row(s: &State, x: &Value, to_send: Option<&Choice>, serves: bool) -> Option<El> {
    let d = &s.devices;
    let id = x["id"].as_str()?.to_string();
    let (near, receiver, name) = (x["near"] == true, x["receiver"] == true, x["name"].as_str().unwrap_or(crate::t!("Device")));
    let sends = to_send.map(|c| if receiver { c.goes_to_a_tv() } else { near && c.item().is_some() });
    if sends == Some(false) { return None; }
    let key = crate::enc(&id);
    let sending = { let id = id.clone(); move |s: &mut State| if receiver { cast_to_tv(s, &id) } else { cast(s, &id) } };
    let remote = { let id = id.clone(); move |s: &mut State| { s.devices.typing.close_box(); s.devices.remote = Some(id.clone()); } };
    let from_here = s.pc.as_ref().and_then(|pc| pc["streaming"].as_array()).is_some_and(|all| all.iter().any(|t| t["on"] == x["name"]));
    let Some(on) = On::of(&x["presence"]) else {
        let about = if let Some(why) = x["problem"].as_str() { why.to_string() }
            else if from_here { crate::tf!("devices.playingFrom", "device" => crate::ui::this_computer(false)) }
            else if serves && near { crate::t!("Your server").into() } else { idle_words(x) };
        let away = serves.then(|| crate::ui::downloads::away_el(s, Some(&id), 12.0).or_else(|| crate::ui::downloads::away_el(s, None, 12.0))).flatten();
        let one = line(format!("device-{key}")).child(device_mark(glyph_of(x), near, near.then_some(0x7BD88F))).child(words(name, about, near, away));
        return Some(if sends.is_some() { pressed(one.child(act(format!("play-on-{key}"), &icons::PLAY, crate::t!("Play"), false, None)), move |s, _| sending(s)) }
            else if near && !receiver { pressed(one.child(act(format!("remote-{key}"), &icons::REMOTE, crate::t!("Remote"), false, None)), move |s, _| remote(s)) } else { one });
    };
    let phone = phone_layout();
    let away = serves.then(|| crate::ui::downloads::away_el(s, Some(&id), 12.0).or_else(|| crate::ui::downloads::away_el(s, None, 12.0))).flatten();
    let what = words(&on.title, on.line(name), true, away)
        .children(on.done.map(|done| el().w_full().h(3.0).mt(4.0).radius(1.5).fill(white(0.16)).child(el().h_full().w_frac(done).radius(1.5).fill(white(0.85)))));
    // Someone else's film isn't stopped by one press.
    let theirs = !on.mine && !receiver;
    let sure = theirs && d.sure.as_deref() == Some(&id);
    let take = watch_here(&id, x);
    let mut under = row().gap(8.0).flex_wrap();
    if sure {
        let sends = sends.is_some();
        under = under.child(act("sure-leave".into(), &icons::CHECK, crate::t!("Leave it"), true, Some(Box::new(|s, _| s.devices.sure = None))).autofocus())
            .child(act("sure-stop".into(), &icons::STOP, crate::t!("Stop it there"), false, Some(Box::new(move |s, _| { s.devices.sure = None; if sends { sending(s) } else if let Some(take) = &take { take(s) } }))));
    } else {
        let ask = id.clone();
        if sends.is_some() {
            under = under.child(act(format!("play-on-{key}"), &icons::PLAY, crate::t!("Play there"), false, Some(Box::new(move |s, _| if theirs { s.devices.sure = Some(ask.clone()) } else { sending(s) }))));
        } else {
            under = under.children(take.map(|take| act(format!("watch-here-{key}"), &icons::PLAY, crate::t!("Watch here"), false, Some(Box::new(move |s, _| if theirs { s.devices.sure = Some(ask.clone()) } else { take(s) })))))
                .children(near.then(|| act(format!("remote-{key}"), &icons::REMOTE, crate::t!("Remote"), false, Some(Box::new(move |s, _| remote(s))))));
        }
    }
    let question = sure.then(|| {
        let who = on.somebody();
        let words = match (sends.is_some(), on.paused) {
            (true, false) => crate::tf!("devices.sureWatchingPlay", "who" => who),
            (true, true) => crate::tf!("devices.surePausedPlay", "who" => who),
            (false, false) => crate::tf!("devices.sureWatchingHere", "who" => who),
            (false, true) => crate::tf!("devices.surePausedHere", "who" => who),
        };
        label(words, if phone { 13.5 } else { 12.5 }, 400.0, white(0.8)).wrap()
    });
    let does = near || sends.is_some() || sure;
    Some(col().w_full().child(line(format!("device-{key}")).child(watched_picture(s, &on, glyph_of(x), side())).child(what))
        .children(does.then(|| col().key(format!("device-does-{key}")).w_full().pl(side() + if phone { 24.0 } else { 22.0 }).pr(10.0).pb(10.0).gap(10.0).children(question).child(under))))
}

/// The devices, those in use first, then the ones here, then the few seen last.
fn list(s: &State, to_send: Option<&Choice>) -> El {
    let d = &s.devices;
    let room = pressed(line("devices-room".into()), |s, tx| crate::ui::rooms::open_room(s, tx, "devices-room"))
        .label(crate::t!("Watch together")).help(crate::t!("Watch together"))
        .child(device_mark(&icons::DEVICES, true, None))
        .child(label(crate::t!("Watch together"), if phone_layout() { 15.0 } else { 14.0 }, 600.0, white(0.95)));
    let mut out = col().w_full().child(room);
    let mut rows: Vec<&Value> = d.rows.iter().flatten().filter(|x| x["id"].is_string()).collect();
    let (name, about) = crate::ui::server_labels(s);
    let name = name.strip_prefix("zedTV server on ").or_else(|| name.strip_prefix("zedTV on ")).or_else(|| name.strip_prefix("jaskTV server on ")).or_else(|| name.strip_prefix("jaskTV on ")).unwrap_or(name).to_string();
    // The computer whose app is the home server is one of the devices: it has one row.
    let serving = (!s.keeps_library()).then(|| rows.iter().find(|x| x["name"] == name.as_str() && matches!(x["kind"].as_str(), Some("desktop" | "core"))).and_then(|x| x["id"].as_str())).flatten();
    let known = matches!(s.server, crate::model::ServerState::Connected(_) | crate::model::ServerState::Refused(_));
    if to_send.is_none() && serving.is_none() && (s.keeps_library() || known) {
        let glyph = if s.keeps_library() { &icons::COMPUTER } else { &icons::SERVER };
        let away = crate::ui::downloads::away_el(s, None, 12.0);
        let server = pressed(line("device-server".into()), |s, tx| { close(s); s.open_settings(crate::ui::settings::Page::Server, tx); })
            .child(device_mark(glyph, true, Some(crate::ui::server_dot(s).unwrap_or(0x8A8A8A)))).child(words(&name, about, true, away))
            .child(act("device-server-settings".into(), &icons::GEAR, crate::t!("Settings"), false, None));
        out = out.child(server);
        if !rows.is_empty() { out = out.child(rule()); }
    }
    let on = |x: &Value| On::of(&x["presence"]).is_some();
    rows.sort_by_key(|x| (!on(x), x["near"] != true, -x["lastSeen"].as_i64().unwrap_or(0)));
    let away = rows.iter().position(|x| !on(x) && x["near"] != true).unwrap_or(rows.len());
    rows.truncate(away + 3);
    let shown: Vec<El> = rows.iter().filter_map(|x| device_row(s, x, to_send, serving.is_some() && x["id"].as_str() == serving)).collect();
    let none = shown.is_empty();
    out = out.children(shown);
    let word = if d.pending { Some(crate::t!("Connecting…").to_string()) } else { d.note.clone().or_else(|| none.then(|| match (&d.rows, to_send) {
        (None, _) => crate::t!("Looking for devices…").to_string(),
        (_, Some(c)) if c.item().is_none() => crate::t!("This copy can only play on a TV with Chromecast or in a browser, and none is on this Wi-Fi.").to_string(),
        _ if !s.signed_in() => crate::t!("Sign in to see your TV and phone here. A TV with Chromecast shows up without that.").to_string(),
        _ => crate::t!("Open zedTV on another device on this Wi-Fi, and it shows up here.").to_string(),
    })) };
    out.children(word.map(|t| label(t, 13.0, 400.0, white(0.65)).wrap().px(10.0).py(8.0))).children(screens(s, to_send.is_some()))
}

/// The address any other screen in this home can open: this computer's, or that of the one this device plays from.
fn screens(s: &State, short: bool) -> Option<El> {
    let (d, phone) = (&s.devices, phone_layout());
    let page = d.screens["page"].as_str()?;
    let direct = page.trim_start_matches("http://").to_string();
    let (shown, address, or) = if d.screens["short"] == true { let short = format!("{}/tv", crate::net::SITE); (short.clone(), format!("https://{short}"), Some(crate::tf!("devices.or", "address" => direct))) } else { (direct, page.to_string(), None) };
    let about = if short { crate::t!("Open this address in its browser, on the same Wi-Fi.") } else { crate::t!("Open this address in the browser of a TV, laptop or tablet on the same Wi-Fi. It then shows up in this list, and you can play movies on it from here.") };
    let box_ = row().key("devices-page-copy").w_full().h(if phone { 50.0 } else { 44.0 }).pl(14.0).pr(6.0).gap(10.0).radius(if phone { 16.0 } else { 12.0 }).items_center().fill(white(0.07))
        .child(label(shown, if phone { 15.0 } else { 14.0 }, 600.0, Color::WHITE).truncate().grow(1.0).shrink());
    // A TV has nowhere to paste it.
    let box_ = if on_tv() { box_ } else {
        box_.hover_fill(white(0.13)).cursor(Cursor::Pointer).label(crate::t!("Copy the address")).focusable(true).press_on_return().focus_fill(white(0.14))
            .on_press(move |s: &mut State, tx: &mut Tx| { tx.copy(address.clone()); s.devices.copied = true; })
            .child(act("devices-page-does".into(), if d.copied { &icons::CHECK } else { &COPY }, if d.copied { crate::t!("Copied") } else { crate::t!("Copy") }, false, None))
    };
    Some(col().key("devices-page").w_full().gap(10.0).child(rule())
        .child(col().w_full().px(10.0).gap(4.0).child(label(crate::t!("Watch on any other screen"), if phone { 15.0 } else { 14.0 }, 600.0, white(0.9)).wrap()).child(label(about, if phone { 13.0 } else { 12.0 }, 400.0, white(0.55)).wrap()))
        .child(box_).children(or.map(|or| label(or, 12.0, 400.0, white(0.45)).px(14.0).pb(4.0))))
}

static COPY: Icon = Icon {
    name: "jasktv-copy",
    view: 24.0,
    body: r#"<rect x="9" y="9" width="11" height="11" rx="2.5" stroke="currentColor" stroke-width="1.8" fill="none"/><path d="M5.5 15H5a1.5 1.5 0 0 1-1.5-1.5V5A1.5 1.5 0 0 1 5 3.500h8.500A1.500 1.500 0 0 1 15 5v.5" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round"/>"#,
};
/// What plays on another device, to be gone on with here.
fn watch_here(id: &str, device: &Value) -> Option<impl Fn(&mut State) + 'static> {
    let p = &device["presence"];
    let (target, at) = (id.to_string(), p["positionMs"].as_i64().unwrap_or(0));
    // A TV without zedTV only has what was sent to it.
    let sent = p["key"].as_str().filter(|_| device["receiver"] == true)
        .map(|key| (key.to_string(), p["title"].as_str().unwrap_or("").to_string(), p["generation"].as_str().unwrap_or("").to_string()));
    let item = (device["near"] == true && device["receiver"] != true).then(|| serde_json::from_value::<CastItem>(p["item"].clone()).ok()).flatten().map(|mut item| {
        item.position_ms = p["positionMs"].as_i64().unwrap_or(item.position_ms);
        (item, if p["playing"] == true { p["at"].as_i64().unwrap_or(0) } else { 0 }, p["generation"].as_u64().unwrap_or(0))
    });
    (sent.is_some() || item.is_some()).then(|| move |s: &mut State| match (&sent, &item) {
        (Some((key, title, generation)), _) => take_back(s, &target, key.clone(), title.clone(), at, generation.clone()),
        (_, Some((item, since, generation))) => take_over(s, item.clone(), Some((target.clone(), *since, *generation))),
        _ => {}
    })
}

/// Over the player's button: clear of the seek bar between them.
const PLAYER_GAP: f32 = 44.0;

/// The button the list was opened from, and which side of it there's room: a title's Play on, the player's, or the one at the
/// top. None when it isn't on screen.
fn button(s: &State) -> Option<(&'static str, rune::Side)> {
    if s.play.is_some() { return s.devices.over_button.then_some(("player-devices", rune::Side::Top)); }
    if s.devices.choice.is_some() { return Some(("play-on", rune::Side::Bottom)); }
    let header = if phone_layout() { s.dest != crate::Dest::Settings && s.open.is_empty() } else { crate::ui::desktop_layout() || s.open.is_empty() };
    header.then_some(("nav-devices", rune::Side::Bottom))
}

fn dialog(e: El, name: &str) -> El { e.role("dialog").label(name.to_string()).modal(true, close).directional_focus().on_background_press(|_: &mut State| {}) }

/// The panel around the list: at its button, or without one a sheet at a phone's foot and the middle of anything else.
fn framed(s: &State, w: f32, h: f32, title: Option<String>, body: El) -> El {
    let (tv, phone, playing) = (on_tv(), phone_layout(), s.play.is_some());
    let head = title.map(|t| label(t, if phone { 17.0 } else { 14.0 }, 600.0, Color::WHITE).wrap().px(10.0).pt(8.0).pb(6.0));
    let anchor = button(s);
    if phone && anchor.is_none() {
        let panel = sheet_glass(s, col().key("devices").w((w - 16.0).min(520.0)).radius(28.0).px(10.0).pt(8.0).pb(12.0), 32.0, 0.55).children(head)
            .child(col().key("devices-list").w_full().min_h(0.0).max_h((h * 0.86 - 90.0).max(140.0)).scroll(ScrollSpec::default()).child(body));
        return col().key("devices-scrim").instant_entrances().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).justify_end().items_center().pb(8.0 + nav_bar()).fill(black(0.45)).child(dialog(panel, crate::t!("Devices")));
    }
    let panel = col().key("devices").w((w - 24.0).min(384.0)).padding(8.0).radius(if phone { 24.0 } else { 18.0 }).min_h(0.0);
    let panel = if let Some((key, side)) = anchor { panel.anchored_fit(key, side, rune::Align::End, if playing { PLAYER_GAP } else { 10.0 }).anchored_margin(12.0) } else { panel.max_h(h - 48.0) };
    // Over a picture it is what the player's own menus are.
    let panel = if playing { player_panel(panel).fill(c(0x2A2A2C)).instant_entrances() } else { crate::components::glass_menu(panel, 32.0, if tv { 0.92 } else { 0.55 }) };
    let panel = dialog(panel.scroll(ScrollSpec::default()).children(head).child(body), crate::t!("Devices"));
    if anchor.is_some() { return panel; }
    col().key("devices-scrim").instant_entrances().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().fill(black(0.35)).child(panel)
}

pub fn sheet(s: &State, h: f32, w: f32) -> El {
    crate::ui::downloads::watch_away(s);
    if let Some(x) = s.devices.remote.as_deref().and_then(|id| s.devices.rows.iter().flatten().find(|x| x["id"] == id)) { return remote::remote(s, x, w, h); }
    let choice = s.devices.choice.clone().or_else(|| current(s));
    let title = match &choice {
        Some(c) if !c.title.is_empty() => Some(crate::tf!("devices.playTitleOn", "title" => &c.title)),
        Some(_) => Some(crate::t!("Play on").to_string()),
        None => phone_layout().then(|| crate::t!("Devices").to_string()),
    };
    framed(s, w, h, title, list(s, choice.as_ref()))
}
#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec};

    fn runtime(fill: impl FnOnce(&mut State)) -> rune::Runtime<State> {
        // The sheet hangs off the Devices button, drawn only when linked; without it the anchored panel is suppressed.
        #[cfg(linked)]
        crate::devices::pretend();
        let size = if on_tv() { (960.0, 540.0) } else if phone_layout() { (412.0, 900.0) } else { (1440.0, 900.0) };
        let app = App::new(AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.account = Some(crate::Account { account: "signed_in".into(), ..Default::default() });
        fill(&mut s);
        let mut rt = rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        rt
    }

    fn away(s: &mut State, straight: bool) {
        s.prefs.server_base = "http://home.invalid".into();
        s.server = crate::model::ServerState::Connected(crate::model::ServerStatus { name: "DESKTOP".into(), reachable: true, public: Some(true), ..Default::default() });
        *s.dl.away.lock().unwrap_or_else(|e| e.into_inner()) = vec![crate::ui::downloads::AwayLine { device: "home".into(), straight, ms: Some(42.0), bps: None }];
        if let Ok(mut at) = s.dl.away_at.lock() { *at = Some(rune::time::Instant::now()); }
    }

    fn says(rt: &rune::Runtime<State>, words: &str) -> bool { rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains(words))) }

    /// Every language's Devices sheet and remote speak that language and leave no control without a name.
    #[test]
    fn the_devices_sheet_and_remote_are_translated_and_every_control_named() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        struct English;
        impl Drop for English { fn drop(&mut self) { crate::i18n::install(crate::i18n::LanguagePref::En); } }
        let _english = English;
        fn label_of(rt: &rune::Runtime<State>, key: &str) -> String {
            rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.label.clone().or(e.accessible_name.clone()).unwrap_or_default()).unwrap_or_default()
        }
        let rows = || vec![
            json!({ "id": "tv", "name": "Living room TV", "kind": "tv", "near": true,
                "presence": { "title": "Dune", "playing": true, "positionMs": 0, "durationMs": 1000 } }),
            json!({ "id": "tab", "name": "Tablet", "kind": "tablet", "near": true, "presence": { "remote": true } }),
        ];
        let base: std::collections::BTreeSet<String> = runtime(|_: &mut State| {}).a11y_audit().into_iter().map(|i| format!("{:?}|{}|{}", i.key, i.role, i.detail)).collect();
        let cases = [
            (crate::i18n::LanguagePref::En, "en", "Device", "Remote", "Devices", "Up", "Close", "On this Wi-Fi"),
            (crate::i18n::LanguagePref::Es, "es", "Dispositivo", "Mando", "Dispositivos", "Arriba", "Cerrar", "En esta Wi-Fi"),
            (crate::i18n::LanguagePref::Fr, "fr", "Appareil", "Télécommande", "Appareils", "Haut", "Fermer", "Sur ce Wi-Fi"),
            (crate::i18n::LanguagePref::De, "de", "Gerät", "Fernbedienung", "Geräte", "Oben", "Schließen", "In diesem WLAN"),
            (crate::i18n::LanguagePref::PtBr, "pt-BR", "Aparelho", "Controle", "Aparelhos", "Cima", "Fechar", "Neste Wi-Fi"),
        ];
        for (pref, tag, device, remote, devices, up, close, wifi) in cases {
            crate::i18n::install(pref);
            assert_eq!(crate::i18n::tag(), tag);
            assert_eq!(crate::t!("Device"), device, "{tag}: the catalogue is live");
            let rt = runtime(|s| { s.devices.sample = true; s.devices.rows = Some(rows()); s.devices.open = true; });
            assert_eq!(label_of(&rt, "remote-tv"), remote, "{tag}: the list's remote button");
            assert_eq!(label_of(&rt, "remote-tab"), remote, "{tag}: the idle row's remote button");
            assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some(wifi)), "{tag}: the idle row says it in the chosen language");
            let fresh: Vec<String> = rt.a11y_audit().into_iter().filter(|i| i.rule == rune::A11yAuditRule::UnnamedControl)
                .map(|i| format!("{:?}|{}|{}", i.key, i.role, i.detail)).filter(|s| !base.contains(s)).collect();
            assert!(fresh.is_empty(), "{tag}: unnamed controls in the Devices sheet: {fresh:?}");

            let rt = runtime(|s| { s.devices.sample = true; s.devices.rows = Some(rows()); s.devices.open = true; s.devices.remote = Some("tv".into()); });
            assert_eq!(label_of(&rt, "devices-back"), devices, "{tag}: back from the remote");
            assert_eq!(label_of(&rt, "devices-close"), close, "{tag}: close the remote");
            assert_eq!(label_of(&rt, "remote-key-19"), up, "{tag}: the up key");
            let fresh: Vec<String> = rt.a11y_audit().into_iter().filter(|i| i.rule == rune::A11yAuditRule::UnnamedControl)
                .map(|i| format!("{:?}|{}|{}", i.key, i.role, i.detail)).filter(|s| !base.contains(s)).collect();
            assert!(fresh.is_empty(), "{tag}: unnamed controls in the remote: {fresh:?}");
        }
    }

    /// A serving computer with something on still shows how home is reached, under its name.
    #[test]
    fn a_serving_row_with_something_on_still_shows_the_line() {
        let _locale = crate::i18n::lock_locale();
        let mut rt = runtime(|s| {
            away(s, false);
            s.dl.away.lock().unwrap_or_else(|e| e.into_inner())[0].device = "pc1".into();
            s.devices.rows = Some(vec![json!({ "id": "pc1", "name": "DESKTOP", "kind": "desktop", "near": false,
                "presence": { "title": "Dune", "playing": true, "positionMs": 0, "durationMs": 1000 } })]);
            s.devices.open = true;
        });
        let (rect, opacity) = rt.presented("away-line-pc1").expect("the serving row carries the line");
        assert!(rect[2] > 0.0 && opacity > 0.0, "the line is drawn in the open sheet: {rect:?} at {opacity}");
        assert!(says(&rt, "Through a relay"));
    }

    /// The line sits in the name column, leaving the server's name and status usable on every layout.
    #[test]
    fn the_name_keeps_room_beside_the_line() {
        let _locale = crate::i18n::lock_locale();
        let rt = runtime(|s| { away(s, true); s.devices.open = true; });
        assert!(rt.presented("away-line-home").is_some(), "the home server's row carries the line");
        assert!(says(&rt, "Straight to your home"), "the longest away line is the one drawn");
        let all = rt.elements();
        let row = all.iter().position(|e| e.key.as_deref() == Some("device-server")).expect("the home server's row");
        let inside = |e: &rune::ElementInfo| std::iter::successors(e.parent, |&p| all[p].parent).any(|p| p == row);
        let names = all.iter().filter(|e| inside(e) && e.text.as_deref() == Some("DESKTOP")).collect::<Vec<_>>();
        assert_eq!(names.len(), 1, "the home server's name is drawn once in its row");
        let width = names[0].rect[2];
        assert!(width >= 60.0, "the server name keeps a usable width: {width}");
    }
}
