//! The website's preview: this same app in a frame of a web page (`site/`), built by `tools/rune.sh demo`. The page answers
//! its requests from site/demo/data.js, its address says which layout it has (`?layout=tv`), and the page sends it to
//! other pages as the visitor scrolls (`demo_go`).

use std::cell::RefCell;

use rune::AppHandle;
use wasm_bindgen::prelude::wasm_bindgen;

use crate::{Card, Dest, Playing, State};

thread_local! { static APP: RefCell<Option<AppHandle<State>>> = const { RefCell::new(None) }; }

pub fn started(handle: AppHandle<State>) { APP.with(|a| *a.borrow_mut() = Some(handle)); }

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
        None => format!("art/{path}"),
    }
}

/// The film's own clip beside the page: a preview has no server to send one.
pub fn clip(media_key: &str) -> String { format!("clips/{}.mp4", media_key.rsplit('|').next().unwrap_or_default()) }

/// Goes to `page`: "home", "movies", "shows", "library", "settings", "live[:<page>]", "title:<movie|show>:<id>",
/// "sources:movie:<id>" (with its copies open), "play:<seconds>:<media key>:<title>".
#[wasm_bindgen]
pub fn demo_go(page: String) {
    let Some(handle) = APP.with(|a| a.borrow().clone()) else { return };
    handle.update(move |s, tx| {
        s.stop(tx);
        let mut parts = page.splitn(2, ':');
        let (what, rest) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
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
    });
}
