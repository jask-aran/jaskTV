//! The website (`site/`): this same app, built by `tools/rune.sh demo`, with the page answering its requests from
//! site/demo/data.js. The page shows it as scenes: canvases that each hold a small app of their own, as a computer, TV or
//! phone has it, all run by this one program. The page plays them (`scene_do`); nobody presses anything in them, but for the
//! last, which is there to be used, and one that's been taken over (`scene_take`). A page with no scenes (`data-scenes`) gets the whole app, as `?layout=tv` asks.

use std::cell::{Cell, RefCell};

use rune::{App, AppHandle, Tx};
use wasm_bindgen::{prelude::wasm_bindgen, JsValue};

use crate::{Card, Dest, State};

#[derive(Clone, Copy, PartialEq)]
pub enum Layout { Desktop, Tv, Phone }

struct Scene {
    /// Its canvas's id.
    id: String,
    layout: Layout,
    /// The one piece of the app it shows, by `ui::scene_part`'s names; empty for the whole app.
    part: String,
    /// How much bigger it is drawn than on its device.
    zoom: f32,
    /// To be used, not watched: it can have the keyboard.
    live: bool,
    /// Watched until now, and someone's using it for a while.
    taken: bool,
    /// A film is on in it, as its canvas says (`data-playing`).
    playing: bool,
    /// How high a phone's own keyboard stands over its foot, in points, while the page shows one.
    keys: f32,
    /// What it's called among the page's devices; empty for one that isn't.
    name: String,
    /// What it's playing, as it tells the others.
    presence: serde_json::Value,
    app: Option<AppHandle<State>>,
}

thread_local! {
    static SCENES: RefCell<Vec<Scene>> = const { RefCell::new(Vec::new()) };
    /// Whose turn it is (`State::enter`).
    static TURN: Cell<Option<usize>> = const { Cell::new(None) };
    static APP: RefCell<Option<AppHandle<State>>> = const { RefCell::new(None) };
}

pub fn enter(scene: Option<usize>) { TURN.with(|t| t.set(scene)); }
pub fn scene() -> Option<usize> { TURN.with(Cell::get) }
fn of<R>(f: impl FnOnce(&Scene) -> R) -> Option<R> { let n = scene()?; SCENES.with(|s| s.borrow().get(n).map(f)) }
pub fn layout() -> Option<Layout> { of(|s| s.layout) }
pub fn zoom() -> Option<f32> { of(|s| s.zoom) }
pub fn part() -> Option<String> { of(|s| s.part.clone()).filter(|p| !p.is_empty()) }
/// Whether it is only watched. Its film has no sound: a browser plays one nobody pressed only without.
pub fn quiet() -> bool { of(|s| !s.live && !s.taken).unwrap_or(false) }
/// Whether it stands among others on the page, taken over or not: its background keeps still.
pub fn still() -> bool { of(|s| !s.live).unwrap_or(false) }

/// What an Android phone's screen keeps for itself, at the top, right, bottom and left: upright, the bar with the clock and
/// the camera, and the one to swipe from, or the keyboard; on its side for a film, only the camera. The page draws them.
pub fn insets(w: f32, h: f32) -> [f32; 4] {
    if layout() != Some(Layout::Phone) || part().is_some() { return [0.0; 4]; }
    if w > h { [0.0, 0.0, 0.0, 34.0] } else { [34.0, 0.0, of(|s| s.keys).unwrap_or(0.0).max(18.0), 0.0] }
}

/// Whether the page opens scenes, so that the app doesn't open by itself.
pub fn waits() -> bool {
    web_sys::window().and_then(|w| w.document()).and_then(|d| d.document_element()).is_some_and(|e| e.has_attribute("data-scenes"))
}

/// Keeps the way in to the app being opened, and says which scene it is.
pub fn started(handle: AppHandle<State>) -> Option<usize> {
    let n = scene();
    match n {
        Some(n) => SCENES.with(|s| s.borrow_mut()[n].app = Some(handle)),
        None => APP.with(|a| *a.borrow_mut() = Some(handle)),
    }
    n
}

/// Runs the app in its scene's canvas, or on the whole page where there are no scenes.
pub fn open(app: App<State>, scene: Option<usize>) {
    let Some((id, live)) = scene.and_then(|n| SCENES.with(|s| s.borrow().get(n).map(|s| (s.id.clone(), s.live)))) else { app.run(); return };
    match rune::web::mount_island(id.clone(), app.preserve_host_focus(!live)) {
        // It stays for as long as the page does.
        Ok((_, island)) => std::mem::forget(island),
        Err(e) => eprintln!("jasktv: the scene {id} didn't open: {e}"),
    }
}

/// Opens a scene in the canvas `id`. `layout`: "desktop", "tv" or "phone". `name`: what the others know it as, if they're to.
#[wasm_bindgen]
pub fn scene_open(id: String, layout: String, part: String, zoom: f32, live: bool, name: String) {
    let n = SCENES.with(|s| {
        let mut s = s.borrow_mut();
        if s.iter().any(|x| x.id == id) { return None; }
        let layout = match layout.as_str() { "tv" => Layout::Tv, "phone" => Layout::Phone, _ => Layout::Desktop };
        s.push(Scene { id, layout, part, zoom, live, taken: false, playing: false, keys: 0.0, name, presence: serde_json::Value::Null, app: None });
        Some(s.len() - 1)
    });
    if n.is_none() { return; }
    enter(n);
    crate::launch();
}

fn with(id: &str, f: impl FnOnce(&mut State, &mut Tx) + Send + 'static) {
    let app = SCENES.with(|s| s.borrow().iter().find(|x| x.id == id).and_then(|x| x.app.clone()));
    if let Some(app) = app { app.update(move |s, tx| { s.enter(); f(s, tx) }); }
}

/// Its canvas has another size now.
#[wasm_bindgen]
pub fn scene_zoom(id: String, zoom: f32) {
    SCENES.with(|s| if let Some(x) = s.borrow_mut().iter_mut().find(|x| x.id == id) { x.zoom = zoom; });
    with(&id, |s, _| s.apply_size());
}

/// The page shows a phone's keyboard, so high in the app's points, or takes it away (0): what's at the foot stands on it.
#[wasm_bindgen]
pub fn scene_keys(id: String, high: f32) {
    SCENES.with(|s| if let Some(x) = s.borrow_mut().iter_mut().find(|x| x.id == id) { x.keys = high; });
    with(&id, |s, tx| { tx.animated(); s.apply_size() });
}

/// Marks this scene's canvas while a film is on, for the page: its phone turns on its side.
pub fn playing(on: bool) {
    let Some(n) = scene() else { return };
    let id = SCENES.with(|s| s.borrow_mut().get_mut(n).filter(|x| x.playing != on).map(|x| { x.playing = on; x.id.clone() }));
    let canvas = id.and_then(|id| web_sys::window()?.document()?.get_element_by_id(&id));
    if let Some(canvas) = canvas { canvas.toggle_attribute_with_force("data-playing", on).ok(); }
}

/// Says on this scene's canvas that the app is in full screen (`data-full`), for the page: its Mac's window loses its buttons.
/// Whether that's all there is to it, which it is on a device the page draws; the app that's there to use has the browser's own.
pub fn full_screen(on: bool) -> bool {
    let Some(id) = of(|s| s.id.clone()) else { return false };
    if let Some(canvas) = web_sys::window().and_then(|w| w.document()?.get_element_by_id(&id)) { canvas.toggle_attribute_with_force("data-full", on).ok(); }
    still()
}

/// Someone takes over a scene that was only watched, just as it is, or gives it back. Its film can be heard meanwhile.
#[wasm_bindgen]
pub fn scene_take(id: String, taken: bool) {
    SCENES.with(|s| if let Some(x) = s.borrow_mut().iter_mut().find(|x| x.id == id) { x.taken = taken; });
    with(&id, move |s, _| if let Some(p) = &mut s.play {
        p.muted = !taken;
        if let Some(player) = &p.player { player.set_muted(p.muted); }
    });
}

/// Does one thing in a scene: goes to a page (`go`), or
/// "next:<key>" / "previous:<key>", the highlight one along inside that; "focus:<key>", the highlight there;
/// "scroll:<points>", the page down to there; "across:<key>:<points>", a shelf along to there; "type:<text>", that in the
/// search field, or nothing; "say:<text>", that in the remote's box; "open:<page>", as a tapped notification; "back"; "buttons:on" and "buttons:off", the wordmark making way for the window's; "full", in and out of full screen.
#[wasm_bindgen]
pub fn scene_do(id: String, what: String) {
    with(&id, move |s, tx| {
        let (name, rest) = what.split_once(':').unwrap_or((&what, ""));
        // Rune moves things only for someone at the app, and shows the end at once for what a program asks. This is for them.
        if matches!(name, "next" | "previous" | "focus" | "scroll" | "across") { tx.animated(); }
        match name {
            "next" => tx.focus_next_in(rest, true),
            "previous" => tx.focus_previous_in(rest, true),
            "focus" => tx.focus_when_shown(rest, true),
            "scroll" => if let Ok(y) = rest.parse() { tx.scroll_to_glide("page", 0.0, y, rune::ScrollGlide::new().pre_jump(false)) },
            "across" => if let Some((key, Ok(x))) = rest.rsplit_once(':').map(|(k, x)| (k, x.parse())) {
                tx.scroll_to_glide(key, x, 0.0, rune::ScrollGlide::new().pre_jump(false))
            },
            // The app looks for it when it next wakes, as a key pressed would have woken it.
            "type" => { s.query = rune::TextEdit::new(rest); tx.wake_after(std::time::Duration::from_millis(10)); }
            // The same in the remote's box for what another screen asks (devices/typing.rs).
            "say" => { s.devices.say(rest); tx.wake_after(std::time::Duration::from_millis(10)); }
            // As a tapped notification does (notices.rs): "game/<id>".
            "open" => { s.open_notice(&format!("jasktv://open/{rest}"), tx); }
            "back" => s.back(tx),
            // The page draws the window's buttons, and knows when the pointer is where they are.
            "buttons" => { if rest == "on" { s.mac_buttons.show(tx); } else { s.mac_buttons.on = false; tx.animated(); } }
            "full" => { tx.instant(); s.set_full_screen(!s.fullscreen, tx); }
            _ => go(s, tx, &what),
        }
    });
}

/// Where the component keyed `key` was last drawn in a scene: `[left, top, width, height]` in its canvas's own points, or
/// nothing where it isn't on the page or can't be seen. The page aims at components by key, so it finds them wherever a layout
/// puts them and whatever they say. "watching:<n>" is what resumes the nth thing to carry on with, whose own key says what it
/// is. One the page has scrolled past still has a place, outside the canvas.
#[wasm_bindgen]
pub fn scene_find(id: String, key: String) -> js_sys::Promise {
    asked(&id, move |s, tx, n| tx.read_presented::<State>(named(s, key), move |_, drawn, _| {
        let at = drawn.filter(|(_, seen)| *seen > 0.3).map_or(JsValue::UNDEFINED, |(r, _)| js_sys::Array::from_iter(r.iter().map(|x| JsValue::from_f64(f64::from(*x)))).into());
        answered(n, &at);
    }))
}

/// Whether a press at that point of a scene, in its canvas's own points, would be the component keyed `key`'s, or something's
/// inside it: not a bar's or a sheet's that lies over it.
#[wasm_bindgen]
pub fn scene_hits(id: String, key: String, x: f32, y: f32) -> js_sys::Promise {
    asked(&id, move |s, tx, n| {
        let key = named(s, key);
        tx.element_at_with::<State>(x, y, rune::Pick::new().interactive(true), move |_, hit, _| {
            answered(n, &JsValue::from_bool(hit.is_some_and(|h| h.path().split('/').any(|part| part == key))));
        });
    })
}

/// The key of what a scene's highlight is on, or nothing: the page steers a TV there with the remote's own arrows.
#[wasm_bindgen]
pub fn scene_focus(id: String) -> js_sys::Promise {
    asked(&id, |_, tx, n| answered(n, &tx.focused().map_or(JsValue::UNDEFINED, JsValue::from_str)))
}

fn named(s: &State, key: String) -> String {
    let nth = key.strip_prefix("watching:").and_then(|n| n.parse::<usize>().ok());
    nth.and_then(|n| s.watching.get(n).map(|w| format!("{}-episode", crate::ui::watching_key(w, n)))).unwrap_or(key)
}

// What answers the page can't cross to the app, which is only handed its number.
thread_local! { static ASKED: RefCell<(u32, std::collections::HashMap<u32, js_sys::Function>)> = RefCell::default(); }
/// Asks a scene's app something, which `answered` answers.
fn asked(id: &str, ask: impl FnOnce(&mut State, &mut Tx, u32) + Send + 'static) -> js_sys::Promise {
    let mut ask = Some(ask);
    js_sys::Promise::new(&mut |yes, _| {
        let n = ASKED.with(|a| { let mut a = a.borrow_mut(); a.0 = a.0.wrapping_add(1); let n = a.0; a.1.insert(n, yes); n });
        if let Some(ask) = ask.take() { with(id, move |s, tx| ask(s, tx, n)); }
    })
}
fn answered(n: u32, what: &JsValue) {
    if let Some(yes) = ASKED.with(|a| a.borrow_mut().1.remove(&n)) { yes.call1(&JsValue::UNDEFINED, what).ok(); }
}

/// A launch option by the name its environment variable has on a computer: `?layout=tv` is `TV`.
pub fn option(name: &str) -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    let layout = search.trim_start_matches('?').split('&').find_map(|p| p.strip_prefix("layout="))?;
    layout.eq_ignore_ascii_case(name).then(|| "1".into())
}

/// Where a picture is that a server would send: TMDB's from TMDB, never at its full size, and the rest beside the page.
pub fn picture(path: &str) -> String {
    match path.strip_prefix("t/p/") {
        Some(p) => format!("https://image.tmdb.org/t/p/{}", p.replacen("original/", "w1280/", 1)),
        // A club's badge, by the site's own server (site/server/index.js).
        None if path.starts_with("i/") => format!("/site/live/badge/{path}"),
        None => format!("/site/demo/art/{path}"),
    }
}

/// The one film here, which its makers let anyone show: Charge, by Blender Studio (CC BY 4.0). 40 seconds of it, from 1:02, lie
/// beside the page.
pub fn has(media_key: &str) -> bool { media_key.rsplit('|').next() == Some("charge") }
pub fn clip() -> String {
    // A smaller one for a visitor's phone.
    let small = web_sys::window().and_then(|w| w.inner_width().ok()?.as_f64()).is_some_and(|w| w <= 800.0);
    format!("/site/demo/clips/charge{}.mp4", if small { "-small" } else { "" })
}
/// How far into that piece `at` seconds of the film is, so a film moved to another screen carries on where it was.
pub fn into_clip(at: f64) -> f64 { (at - 62.0).rem_euclid(40.0) }

// ---- The page's screens as one person's devices (devices.rs) ------------------------------------------------------------
//
// What an app with a core finds over the Wi-Fi, these find here: the others at the top of the page, what each is playing,
// and a way to send one a command. All that's on the screens is the app's own.

/// What's sent to another device to be played there, as core's `CastItem` is.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CastItem { pub kind: String, #[serde(default)] pub title: String, #[serde(default)] pub position_ms: i64, #[serde(default)] pub duration_ms: i64, key: String }

impl CastItem {
    pub fn from_key(key: &str, title: &str, position_ms: i64, duration_ms: i64) -> Option<Self> {
        has(key).then(|| Self { kind: "movie".into(), title: title.into(), position_ms, duration_ms, key: key.into() })
    }
    pub fn media_key(&self) -> Option<String> { Some(self.key.clone()) }
}

/// Whether the page has this screen among someone's devices (`data-name`).
pub fn linked() -> bool { of(|s| !s.name.is_empty()).unwrap_or(false) }

pub fn set_presence(presence: serde_json::Value) {
    let Some(n) = scene() else { return };
    let box_ = |p: &serde_json::Value| ["/textEntry/field", "/textEntry/typed", "/textEntry/asked", "/remoteOn"].map(|k| p.pointer(k).cloned());
    let news = SCENES.with(|s| {
        let mut s = s.borrow_mut();
        let x = s.get_mut(n)?;
        let changed = box_(&x.presence) != box_(&presence);
        x.presence = presence;
        let (me, te) = (x.id.clone(), x.presence["textEntry"].clone());
        changed.then(|| (me, te, s.iter().enumerate().filter(|(i, x)| *i != n && !x.name.is_empty()).map(|(_, x)| x.id.clone()).collect::<Vec<_>>()))
    });
    // What core says of it elsewhere (typing.rs): a box opened or closed, and whoever was asked no longer is.
    let Some((me, te, others)) = news else { return };
    for id in others {
        let over = !te.is_object() || te["typed"] == true || te["asked"].as_str().is_some_and(|a| a != id);
        let me = me.clone();
        with(&id, move |s, tx| {
            crate::devices::receive(s, tx, serde_json::json!({ "type": "box" }));
            if over { crate::devices::receive(s, tx, serde_json::json!({ "type": "askOver", "from": me })); }
        });
    }
}

/// What core would answer about the other devices; nothing for anything else.
pub fn answer(path: &str, body: &str) -> Option<serde_json::Value> {
    use serde_json::json;
    let me = scene()?;
    let rest = path.strip_prefix("/api/devices").filter(|_| linked())?;
    if rest.is_empty() {
        let now = js_sys::Date::now() as i64;
        return Some(SCENES.with(|s| { let s = s.borrow(); let mine = s.get(me).map(|x| x.id.clone()); s.iter().enumerate().filter(|(n, x)| *n != me && !x.name.is_empty()).map(|(_, x)| {
            let kind = match x.layout { Layout::Desktop => "desktop", Layout::Tv => "tv", Layout::Phone => "phone" };
            let mut p = x.presence.clone();
            // One person has all of them, so a film is moved without asking whether it may be stopped (in_use.rs).
            if p.is_object() { p["mine"] = json!(true); }
            if p["remoteOn"].is_string() && p["remoteOn"].as_str() == mine.as_deref() { p["holds"] = json!(true); }
            json!({ "id": x.id, "name": x.name, "kind": kind, "near": true, "linked": true, "rtt": 4, "lastSeen": now, "presence": p })
        }).collect() }));
    }
    if rest.starts_with("/resolve") { return Some(json!({ "ready": true })); }
    let id = rest.strip_prefix('/')?.strip_suffix("/command")?;
    let mut command: serde_json::Value = serde_json::from_str(body).ok()?;
    command["from"] = json!(SCENES.with(|s| s.borrow().get(me).map(|x| x.id.clone())));
    if command["type"] == "askText" { command["name"] = json!(SCENES.with(|s| s.borrow().get(me).map(|x| x.name.clone()))); }
    with(id, move |s, tx| { tx.animated(); crate::devices::receive(s, tx, command) });
    Some(json!({ "sent": true }))
}

/// Goes to a page of the whole app, where there are no scenes (`go`).
#[wasm_bindgen]
pub fn demo_go(page: String) {
    if let Some(app) = APP.with(|a| a.borrow().clone()) { app.update(move |s, tx| go(s, tx, &page)); }
}

/// Goes to `page`: "home", "movies", "shows", "library", "settings", "live[:<page>]", "title:<movie|show>:<id>",
/// "sources:movie:<id>" (with its copies open).
fn go(s: &mut State, tx: &mut Tx, page: &str) {
    s.stop(tx);
    if s.fullscreen { s.set_full_screen(false, tx); }
    crate::devices::close(s);
    let (what, rest) = page.split_once(':').unwrap_or((page, ""));
    match what {
        "movies" => s.select(Dest::Movies, tx),
        "shows" => s.select(Dest::Shows, tx),
        "library" => s.select(Dest::Library, tx),
        "settings" => s.select(Dest::Settings, tx),
        "live" => { s.select(Dest::Live, tx); s.live.start_on(rest); s.poll_live(tx); }
        "title" | "sources" => {
            let Some((kind, id)) = rest.split_once(':').and_then(|(k, i)| Some((k, i.parse::<i64>().ok()?))) else { return };
            let entry = s.title(Card { key: format!("{kind}:{id}"), tmdb: Some(id), show: kind == "show", ..Default::default() });
            s.open.clear();
            s.open.push(entry);
            if what == "sources" { s.show_sources(None); }
        }
        _ => s.select(Dest::Home, tx),
    }
}
