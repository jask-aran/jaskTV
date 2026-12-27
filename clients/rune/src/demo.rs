//! The website (`site/`): this same app, built by `tools/rune.sh demo`, with the page answering its requests from
//! site/demo/data.js. The page shows it as scenes: canvases that each hold a small app of their own, as a computer, TV or
//! phone has it, all run by this one program. The page plays them (`scene_do`); nobody presses anything in them, but for the
//! last, which is there to be used. A page with no scenes (`data-scenes`) gets the whole app, as `?layout=tv` asks.

use std::cell::{Cell, RefCell};

use rune::{App, AppHandle, Tx};
use wasm_bindgen::prelude::wasm_bindgen;

use crate::{Card, Dest, Playing, State};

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
    /// To be used, not watched: it can have the keyboard, and sound.
    live: bool,
    /// Whether it plays a film, or stops on a picture of it: one screen at a time plays.
    film: bool,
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
/// A scene nobody pressed plays its film without sound: a browser would refuse it otherwise.
pub fn quiet() -> bool { of(|s| !s.live).unwrap_or(false) }

pub fn film() -> bool { of(|s| s.film).unwrap_or(true) }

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

/// Opens a scene in the canvas `id`. `layout`: "desktop", "tv" or "phone".
#[wasm_bindgen]
pub fn scene_open(id: String, layout: String, part: String, zoom: f32, live: bool, film: bool) {
    let n = SCENES.with(|s| {
        let mut s = s.borrow_mut();
        if s.iter().any(|x| x.id == id) { return None; }
        let layout = match layout.as_str() { "tv" => Layout::Tv, "phone" => Layout::Phone, _ => Layout::Desktop };
        s.push(Scene { id, layout, part, zoom, live, film, app: None });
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

/// Does one thing in a scene: goes to a page (`go`), or
/// "next:<key>" / "previous:<key>", the highlight one along inside that; "focus:<key>", the highlight there;
/// "pause" and "resume", its film; "scroll:<points>", the page down to there; "across:<key>:<points>", a shelf along to there; "back".
#[wasm_bindgen]
pub fn scene_do(id: String, what: String) {
    with(&id, move |s, tx| {
        let (name, rest) = what.split_once(':').unwrap_or((&what, ""));
        match name {
            "next" => tx.focus_next_in(rest, true),
            "previous" => tx.focus_previous_in(rest, true),
            "focus" => tx.focus_when_shown(rest, true),
            "scroll" => if let Ok(y) = rest.parse() { tx.scroll_to_glide("page", 0.0, y, rune::ScrollGlide::new().pre_jump(false)) },
            "across" => if let Some((key, Ok(x))) = rest.rsplit_once(':').map(|(k, x)| (k, x.parse())) {
                tx.scroll_to_glide(key, x, 0.0, rune::ScrollGlide::new().pre_jump(false))
            },
            "back" => s.back(tx),
            "pause" => if let Some(p) = s.play.as_mut().filter(|p| p.playing()) { p.toggle(); },
            "resume" => if film() && let Some(p) = s.play.as_mut().filter(|p| !p.playing()) { p.toggle(); tx.wake_after(std::time::Duration::from_millis(100)); },
            _ => go(s, tx, &what),
        }
    });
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
        None => format!("/site/demo/art/{path}"),
    }
}

/// The film's own clip beside the page: a preview has no server to send one.
pub fn clip(media_key: &str) -> String { format!("/site/demo/clips/{}.mp4", media_key.rsplit('|').next().unwrap_or_default()) }

/// Goes to a page of the whole app, where there are no scenes (`go`).
#[wasm_bindgen]
pub fn demo_go(page: String) {
    if let Some(app) = APP.with(|a| a.borrow().clone()) { app.update(move |s, tx| go(s, tx, &page)); }
}

/// Goes to `page`: "home", "movies", "shows", "library", "settings", "live[:<page>]", "title:<movie|show>:<id>",
/// "sources:movie:<id>" (with its copies open), "play:<seconds>:<media key>:<title>".
fn go(s: &mut State, tx: &mut Tx, page: &str) {
    s.stop(tx);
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
        "play" => {
            let mut p = rest.splitn(3, ':');
            let (at, key, title) = (p.next().and_then(|a| a.parse::<f64>().ok()), p.next().unwrap_or_default(), p.next().unwrap_or_default());
            s.play(Playing { media_key: key.into(), title: title.into(), start: at.map(|a| (a * 1000.0) as i64), ..Default::default() }, vec![]);
        }
        _ => s.select(Dest::Home, tx),
    }
}
