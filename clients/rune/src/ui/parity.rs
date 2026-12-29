//! What can be done on one of the PC, the phone and the TV can be done on the others, each in its own way. The tests run in
//! whichever layout is asked for: as they are, with `JASKTV_PHONE=1`, or with `JASKTV_TV=1`.
use super::*;
use rune::{App, AppSpec, Runtime};

const FRAME: f64 = 1.0 / 60.0;

fn size() -> (f32, f32) { if on_tv() { (960.0, 540.0) } else if forced_phone() { (412.0, 900.0) } else { (1400.0, 900.0) } }

fn runtime(fill: impl FnOnce(&mut State)) -> Runtime<State> { runtime_of(size(), fill) }

fn runtime_of(size: (f32, f32), fill: impl FnOnce(&mut State)) -> Runtime<State> {
    let app = App::new(AppSpec::without_init("t", size, view));
    let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
    s.library = Some(Library::default());
    fill(&mut s);
    let mut rt = Runtime::new(s, view, size, rune::Env::new(true, 1.0));
    rt.hooks.on_key_capture = Some(crate::on_key);
    rt.hooks.on_key_up_capture = Some(crate::on_key_up);
    frames(&mut rt, 30);
    rt
}

fn frames(rt: &mut Runtime<State>, n: usize) { for _ in 0..n { rt.frame(FRAME as _); } }

fn at(rt: &Runtime<State>, key: &str) -> [f32; 4] { rt.presented(key).unwrap_or_else(|| panic!("no {key}")).0 }
fn middle(r: [f32; 4]) -> (f32, f32) { (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0) }

fn click(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    frames(rt, 2);
}

fn film() -> Runtime<State> {
    let mut rt = runtime(|_| {});
    rt.update(|s, _| {
        s.play(crate::Playing { media_key: "movie|p|1".into(), title: "A film".into(), start: Some(600_000), ..Default::default() }, vec![]);
        s.play.as_mut().unwrap().duration = 6000.0;
        s.seek_to(600.0);
    });
    frames(&mut rt, 5);
    rt
}

/// Two quick presses on the picture: a computer's window fills the screen and leaves it again, a phone skips ten seconds on
/// the side they were on. A remote has its arrows for both.
#[test]
fn two_presses_on_the_picture() {
    let (w, h) = size();
    let mut rt = film();
    let twice = |rt: &mut Runtime<State>, x: f32| { click(rt, (w * x, h * 0.3)); click(rt, (w * x, h * 0.3)); frames(rt, 40) };
    let time = |rt: &Runtime<State>| rt.state.play.as_ref().unwrap().time().round();
    if desktop_layout() {
        let playing = rt.state.play.as_ref().unwrap().playing();
        twice(&mut rt, 0.5);
        assert!(rt.state.fullscreen);
        assert_eq!(rt.state.play.as_ref().unwrap().playing(), playing, "paused and played on");
        twice(&mut rt, 0.5);
        assert!(!rt.state.fullscreen);
        return;
    }
    if on_tv() { return; }
    assert_eq!(time(&rt), 600.0);
    twice(&mut rt, 0.9);
    assert_eq!(time(&rt), 610.0, "on at the right");
    assert!(rt.presented("seek").is_some(), "and the bar says where that is");
    twice(&mut rt, 0.1);
    twice(&mut rt, 0.1);
    assert_eq!(time(&rt), 590.0, "back at the left");
    twice(&mut rt, 0.5);
    assert_eq!(time(&rt), 590.0, "nothing in the middle");
    assert!(!rt.state.fullscreen);
}

fn library_title(show: bool) -> crate::Open {
    let card = Card { key: "movie:7".into(), title: "A title".into(), tmdb: Some(7), show, ..Default::default() };
    let own = Episode { season: 1, episode: 1, label: "S1 E1".into(), media_key: "own:1".into(), ..Default::default() };
    crate::Open { page: Some(TitlePage { card: card.clone(), own: vec![own], ..Default::default() }), card, season: 1, downloaded_only: false, guide: vec![], sources: None, person: None }
}

/// A library title's files are behind the same words on its page and in its menu.
#[test]
fn a_titles_files_are_managed_everywhere() {
    let mut rt = runtime(|s| s.open.push(library_title(false)));
    let files = at(&rt, "title-files");
    let (play, sources) = (at(&rt, "play"), at(&rt, "sources"));
    assert!(files[1] >= play[1] && files[1] < play[1] + 140.0 && sources[1] >= play[1], "with the title's other buttons: {files:?} {play:?}");
    assert!(files[0] >= 0.0 && files[0] + files[2] <= size().0, "{files:?}");
    let mine = std::rc::Rc::new(Card { mine: true, ..rt.state.open[0].card.clone() });
    assert_eq!(tv::context_action(&rt.state, &crate::TvContextAction::Files(mine)).1, MANAGE_FILES);
    let p = middle(files);
    click(&mut rt, p);
    frames(&mut rt, 20);
    assert!(rt.state.files_open() && rt.presented("files-panel").is_some());
}

/// An episode in Show sources has the menu the title page's has: a right click, a held finger, or OK held.
#[test]
fn an_episode_in_show_sources_has_its_menu() {
    let mut rt = runtime(|s| {
        s.open.push(library_title(true));
        s.show_sources = Some(serde_json::from_value(serde_json::json!({ "sources": [], "seasons": [{ "season": 1, "episodes": [{ "season": 1, "episode": 2, "name": "Two", "sources": 3 }] }] })).unwrap());
        (s.show_sources_open, s.show_sources_season) = (true, 1);
    });
    let key = "show-src-ep-1-2";
    let (x, y) = middle(at(&rt, key));
    if on_tv() {
        rt.update(move |_, tx| tx.focus_when_shown(key, true));
        frames(&mut rt, 10);
        rt.key(rune::KeyEvent { key: rune::Key::ContextMenu, mods: Default::default() });
    } else if phone_layout() {
        rt.touch(1, rune::TouchPhase::Started, x, y, 1.0);
        frames(&mut rt, 50);
        rt.touch(1, rune::TouchPhase::Ended, x, y, 1.9);
    } else {
        rt.pointer_move(x, y);
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
    }
    frames(&mut rt, 20);
    assert!(rt.presented("ctx-0").is_some(), "its menu is open");
    assert!(rt.state.open[0].sources.is_none(), "and the press itself did nothing");
}

/// A small window's sidebar has Continue watching as rows, with the menu its pictures have.
#[test]
fn a_small_sidebars_rows_have_their_menu() {
    if !desktop_layout() { return; }
    let mut rt = runtime_of((680.0, 640.0), |s| {
        s.watching = vec![serde_json::from_value(serde_json::json!({ "identity": "x", "name": "A film", "card": { "key": "movie:7", "title": "A film", "tmdb": 7 } })).unwrap()];
    });
    let (x, y) = middle(at(&rt, "kw-0"));
    rt.pointer_move(x, y);
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    frames(&mut rt, 20);
    assert!(rt.presented("context-menu").is_some() && rt.state.open.is_empty());
}

/// Nothing a finger presses is lower than 44 points on the library's page, a menu of its and in Settings.
#[test]
fn a_finger_has_room() {
    if !forced_phone() { return; }
    let mut rt = runtime(|s| {
        let owned = (0..9).map(|n| Card { key: format!("own-{n}"), title: format!("Film {n}"), owned: true, mine: true, genres: vec!["Drama".into()], ..Default::default() }).collect();
        s.library = Some(Library { owned, ..Default::default() });
        s.dest = Dest::Library;
    });
    let tall = |rt: &Runtime<State>, keys: &[&str]| for key in keys { assert!(at(rt, key)[3] >= TOUCH, "{key}: {:?}", at(rt, key)); };
    tall(&rt, &["type-0", "type-1", "lib-anime"]);
    rt.update(|s, tx| { s.menu = Some("sort"); tx.instant(); });
    frames(&mut rt, 20);
    tall(&rt, &["opt-sort-0", "opt-sort-3"]);
    rt.update(|s, tx| { s.menu = None; s.open_settings(settings::Page::Look, tx); });
    frames(&mut rt, 20);
    tall(&rt, &["seg-glass-0", "seg-size-4"]);
}

/// About says how this kind of device is used, each its own way.
#[test]
fn about_says_how_it_is_used() {
    let mut rt = runtime(|_| {});
    rt.update(|s, tx| s.open_settings(settings::Page::About, tx));
    frames(&mut rt, 20);
    let there = ["about-keys", "about-touch", "about-remote"].map(|k| rt.presented(k).is_some());
    assert_eq!(there, [desktop_layout(), forced_phone(), on_tv()]);
}
