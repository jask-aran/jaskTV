//! What can be done on one of the PC, the phone and the TV can be done on the others, each in its own way. The tests run in
//! whichever layout is asked for: as they are, with `JASKTV_PHONE=1`, or with `JASKTV_TV=1`.
use super::*;
use rune::{App, AppSpec, Runtime, TextEdit};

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

/// A watchlist of hundreds is one row, and a TV draws only the cards near the screen. A remote goes along it card by card, and both ways
/// back to a card out of sight work: into the row again, and Back from a title.
#[test]
fn a_long_watchlist_is_all_there() {
    let count = 400;
    let mut rt = runtime(|s| {
        let watchlist = (0..count).map(|n| Card { key: format!("movie:{n}"), title: format!("Film {n}"), tmdb: Some(n + 1), ..Default::default() }).collect();
        s.library = Some(Library { watchlist, owned: vec![Card { key: "own-1".into(), title: "Mine".into(), ..Default::default() }], ..Default::default() });
    });
    let key = |n: i64| format!("saved-movie:{n}-{n}");
    let strip = "watchlist-shelf-all";
    let there = |rt: &Runtime<State>| (0..count).filter(|n| rt.presented(&key(*n)).is_some_and(|r| r.0[2] > 1.0 && r.0[3] > 5.0 && r.0[0] + r.0[2] > 0.0 && r.0[0] < size().0)).collect::<Vec<_>>();
    let start = there(&rt);
    assert_eq!(start[0], 0, "{start:?}");
    let step = at(&rt, &key(1))[0] - at(&rt, &key(0))[0];
    if !desktop_layout() {
        // Far along by hand: the cards are where they'd be with every one before them built.
        let first = at(&rt, &key(0))[0];
        rt.update(|_, tx| tx.scroll_to_x(strip, 200.0 * step));
        frames(&mut rt, 60);
        assert!(there(&rt).contains(&201), "{:?}", there(&rt));
        assert!((at(&rt, &key(201))[0] - first - step).abs() < 1.0);
        rt.update(|_, tx| tx.scroll_to_x(strip, 1e6));
        frames(&mut rt, 60);
        assert!(there(&rt).ends_with(&[count - 1]), "{:?}", there(&rt));
        rt.update(|_, tx| tx.scroll_to_x(strip, 0.0));
        frames(&mut rt, 60);
        assert_eq!(there(&rt), start);
    }
    if !on_tv() { return; }
    let press = |rt: &mut Runtime<State>, key: rune::Key| {
        std::thread::sleep(std::time::Duration::from_millis(90)); // `tv_arrow_gate` goes by the wall clock
        rt.key(rune::KeyEvent { key: key.clone(), mods: Default::default() });
        rt.key_up(rune::KeyEvent { key, mods: Default::default() });
        frames(rt, 8);
        rt.core().focused_key().unwrap_or_default().to_string()
    };
    rt.update(|_, tx| tx.focus_when_shown(key(0), true));
    frames(&mut rt, 20);
    for n in 1..=30 {
        assert_eq!(press(&mut rt, rune::Key::Right), key(n));
        assert!(there(&rt).contains(&n), "{n} is on screen: {:?}", there(&rt));
    }
    // Out of the row, which is then put back at its start, and in again.
    for way in [rune::Key::Down, rune::Key::Up] {
        let out = press(&mut rt, way.clone());
        assert!(!out.starts_with("saved-movie"), "{way:?}: {out}");
        rt.update(|_, tx| tx.scroll_to_x(strip, 0.0));
        frames(&mut rt, 40);
        assert!(!there(&rt).contains(&30));
        let mut at = out;
        for _ in 0..3 { if !at.starts_with("saved-movie") { at = press(&mut rt, if way == rune::Key::Down { rune::Key::Up } else { rune::Key::Down }); } }
        frames(&mut rt, 40);
        assert_eq!(rt.core().focused_key(), Some(key(30)), "back where it was left");
        assert!(there(&rt).contains(&30), "{:?}", there(&rt));
    }
    // A title opened from it, and Back.
    press(&mut rt, rune::Key::Enter);
    frames(&mut rt, 30);
    assert!(!rt.state.open.is_empty());
    rt.update(|s, tx| s.back(tx));
    frames(&mut rt, 60);
    assert_eq!(rt.core().focused_key(), Some(key(30)));
    assert!(there(&rt).contains(&30), "{:?}", there(&rt));
}

/// Recently added on Home: the newest 24 of everything owned, each once, whether films and shows are one list or two.
#[test]
fn home_shows_the_newest_titles_each_once() {
    let app = rune::App::new(rune::AppSpec::without_init("t", (960.0, 540.0), super::view));
    let mut s = crate::first_state(app.handle(), crate::prefs::Prefs::default(), None, true, true);
    let card = |show: bool, n: i64, added: i64| Card { key: format!("own-{show}-{n}"), show, added, ..Default::default() };
    let keys = |s: &State| super::newest_owned(s).iter().map(|c| c.key.clone()).collect::<Vec<_>>();
    // Every pair was added together: of those, the first in the list comes first.
    let owned: Vec<Card> = (0..100).map(|n| card(n % 3 == 0, n, n * 7 % 100 / 2)).collect();
    let mut newest = owned.clone();
    newest.sort_by_key(|c| -c.added);
    let newest: Vec<String> = newest.into_iter().take(24).map(|c| c.key).collect();
    s.library = Some(Library { owned: owned.clone(), ..Default::default() });
    assert_eq!(keys(&s), newest);
    s.server_owned = Some(owned);
    assert_eq!(keys(&s), newest);
    // Nothing owned but films in the Library: the shows are the Shows page's.
    s.server_owned = None;
    s.library = Some(Library { owned: vec![card(false, 1, 5), card(false, 2, 9)], ..Default::default() });
    s.homes[1] = Some(crate::model::Home { owned: vec![card(true, 3, 7), card(false, 2, 9)], ..Default::default() });
    assert_eq!(keys(&s), ["own-false-2", "own-true-3", "own-false-1"]);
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
    crate::Open { page: Some(TitlePage { card: card.clone(), own: vec![own], ..Default::default() }), card, season: 1, downloaded_only: false, guide: vec![], late: false, sources: None, person: None }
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

/// The menu of a title page's control, as each device opens it.
fn open_menu(rt: &mut Runtime<State>, key: &'static str, time: f64) {
    rt.update(move |_, tx| tx.focus_when_shown(key, true));
    frames(rt, 40);
    let (x, y) = middle(at(rt, key));
    if on_tv() {
        rt.key(rune::KeyEvent { key: rune::Key::ContextMenu, mods: Default::default() });
    } else if phone_layout() {
        rt.touch(1, rune::TouchPhase::Started, x, y, time);
        frames(rt, 50);
        rt.touch(1, rune::TouchPhase::Ended, x, y, time + 0.9);
    } else {
        rt.pointer_move(x, y);
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
    }
    frames(rt, 20);
}

/// What was watched can be said by hand of a title, a season and an episode, and taken back.
#[test]
fn watched_is_marked_everywhere() {
    let done = || Some(crate::model::Position { p: 100, d: 100, t: 5 });
    // Tall enough that a phone's seasons and episodes are clear of the bar along its bottom.
    let mut rt = runtime_of((size().0, size().1.max(1400.0)), |s| {
        let mut open = library_title(true);
        let page = open.page.as_mut().unwrap();
        page.own[0].position = done();
        page.own.push(Episode { season: 2, episode: 1, label: "S2 E1".into(), media_key: "own:2".into(), ..Default::default() });
        page.details = Some(Details::default());
        s.open.push(open);
    });
    frames(&mut rt, 20);
    assert!(at(&rt, "title-watched")[3] >= if phone_layout() { TOUCH } else { 30.0 });
    let offered = |rt: &Runtime<State>| rt.state.tv_context.as_ref().expect("its menu").actions.iter().find_map(|a| if let crate::TvContextAction::Watched(m) = a { Some(m.words()) } else { None });
    let mut time = 0.0;
    let seasons = if phone_layout() { ["phone-season-1", "phone-season-2"] } else { ["season-1", "season-2"] };
    for (key, words) in [(seasons[0], "Mark season as unwatched"), (seasons[1], "Mark season as watched"), ("ep-play-1-1", "Mark S1 E1 as unwatched")] {
        time += 5.0;
        open_menu(&mut rt, key, time);
        assert_eq!(offered(&rt).as_deref(), Some(words), "{key}");
        rt.update(|s, _| s.dismiss_tv_context());
        frames(&mut rt, 20);
    }
    // The whole of it: only when no episode is left, its specials aside.
    let page = rt.state.open[0].page.clone().unwrap();
    let card = rt.state.open[0].card.clone();
    let mut eps: Vec<(Episode, usize)> = page.own.iter().map(|e| (e.clone(), 1)).collect();
    assert!(!seen_whole(&page, &card, &eps));
    eps[1].0.position = done();
    eps.push((Episode { season: 0, episode: 1, ..Default::default() }, 1));
    assert!(seen_whole(&page, &card, &eps));
    assert!(!seen_whole(&page, &card, &[]));
}

/// The IntroDB switch changes the skips request a playing title makes, not only the settings row.
#[test]
fn the_introdb_switch_changes_the_skips_request() {
    let mut rt = film();
    let paths = |rt: &mut Runtime<State>| {
        rt.update(|s, _| if let Some(p) = &mut s.play { p.skips_checked_at = 0.0; });
        let _ = crate::net::take_skips_paths();
        rt.update(|s, tx| { crate::poll(s, 100.0, tx); });
        crate::net::take_skips_paths()
    };
    assert_eq!(paths(&mut rt), ["/api/skips?k=movie%7Cp%7C1"]);
    rt.update(|s, _| s.prefs.introdb = false);
    assert_eq!(paths(&mut rt), ["/api/skips?k=movie%7Cp%7C1&introdb=0"]);
}

/// A card offers what it isn't yet; one in Continue watching, the episode there.
#[test]
fn a_cards_menu_marks_what_it_shows() {
    let mut rt = runtime(|_| {});
    let film = Card { key: "movie:7".into(), tmdb: Some(7), ..Default::default() };
    let words = |rt: &mut Runtime<State>, card: Card, w: Option<Watching>| {
        rt.update(move |s, _| s.set_card_context("k", &card, w.as_ref()));
        rt.state.tv_focus_ctx.as_ref().unwrap().actions.iter().find_map(|a| if let crate::TvContextAction::Watched(m) = a { Some(m.words()) } else { None })
    };
    assert_eq!(words(&mut rt, film.clone(), None).as_deref(), Some("Mark as watched"));
    assert_eq!(words(&mut rt, Card { watched: true, ..film.clone() }, None).as_deref(), Some("Mark as unwatched"));
    let show = Card { show: true, mine: true, activity: Some(crate::model::TitleActivity { completed: true, ..Default::default() }), ..film.clone() };
    assert_eq!(words(&mut rt, show.clone(), None).as_deref(), Some("Mark show as watched"), "the library knows of an episode that's left");
    assert_eq!(words(&mut rt, Card { mine: false, ..show.clone() }, None).as_deref(), Some("Mark show as unwatched"));
    assert_eq!(words(&mut rt, show, Some(Watching { season: Some(3), episode: Some(5), ..Default::default() })).as_deref(), Some("Mark S3 E5 as watched"));
    assert_eq!(words(&mut rt, Card::default(), None), None);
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

/// Every desktop can stop sharing its library as well as share it; core offers sharing on every system but Android.
#[cfg(all(not(any(target_arch = "wasm32", target_os = "android")), any(windows, target_os = "macos", feature = "mpv", test)))]
#[test]
fn every_desktop_can_stop_sharing() {
    let mut rt = runtime(|_| {});
    rt.update(|s, _| s.set_sharing_with(true, Some(false)));
    assert!(rt.state.prefs.share);
    assert_eq!(net::last_share(), Some(false), "scratch override sends Off to core");
    rt.update(|s, _| s.set_sharing_with(false, Some(true)));
    assert!(!rt.state.prefs.share);
    assert_eq!(net::last_share(), Some(true), "JASKTV_SHARE forces sharing on for this launch");
    rt.update(|s, _| s.set_sharing_with(true, Some(true)));
    assert_eq!(net::last_share(), Some(true));
    rt.update(|s, _| s.set_sharing(false));
    assert!(!rt.state.prefs.share);
    // The switch and the value sent to core agree under both launch overrides.
    assert_eq!((net::shares_with(true, Some(true)), net::shares_with(false, Some(true)), net::shares_with(true, Some(false)),
        net::shares_with(false, Some(false)), net::shares_with(true, None), net::shares_with(false, None)), (true, true, false, false, true, false));
    // The switch's own state and explanation under each launch override.
    let computer = this_computer(false);
    assert_eq!(settings::share_state(true, Some(true), computer), (true, "On in this launch: JASKTV_SHARE is set".to_string(), false));
    assert_eq!(settings::share_state(true, Some(false), computer), (false, "Off in this launch: another JASKTV_ variable starts a scratch copy".to_string(), true));
    assert_eq!(settings::share_state(false, Some(true), computer), (true, "On in this launch: JASKTV_SHARE is set".to_string(), false));
    assert_eq!(settings::share_state(true, None, computer), (true, format!("They play {computer}’s movies and shows, and use it as their server"), false));
    assert_eq!(settings::share_state(false, None, computer), (false, format!("They can’t play {computer}’s movies and shows, or use it as their server"), false));
}

/// The website's phone and TV settings don't show controls whose Android-only implementations are absent there.
#[test]
fn the_website_leaves_out_android_and_tv_settings_it_cannot_do() {
    let mut rt = runtime(|_| {});
    let phone = (cfg!(target_os = "android") || phone_layout()) && !on_tv();
    // Native lists first.
    rt.update(|s, tx| s.open_settings(settings::Page::Look, tx));
    frames(&mut rt, 20);
    assert_eq!(rt.presented("toggle-nav-sounds").is_some(), on_tv());
    assert_eq!(rt.presented("seg-haptics").is_some(), phone);
    rt.update(|s, tx| s.open_settings(settings::Page::Playback, tx));
    frames(&mut rt, 20);
    assert_eq!(rt.presented("seg-leaving").is_some(), phone);
    // Same build pretending to be the website: those rows disappear.
    settings::as_website(|| {
        rt.update(|s, tx| s.open_settings(settings::Page::Look, tx));
        frames(&mut rt, 20);
    });
    assert!(rt.presented("toggle-nav-sounds").is_none(), "website TV layout has no navigation sounds");
    assert!(rt.presented("seg-haptics").is_none(), "website phone layout has no haptics");
    settings::as_website(|| {
        rt.update(|s, tx| s.open_settings(settings::Page::Playback, tx));
        frames(&mut rt, 20);
    });
    assert!(rt.presented("seg-leaving").is_none(), "website phone layout has no leaving choice");
    assert!(!settings::phone_settings_shown(true) && !settings::leaving_shown(true) && !settings::nav_sounds_shown(true));
    assert_eq!(settings::phone_settings_shown(false), phone);
    assert_eq!(settings::leaving_shown(false), phone);
    assert_eq!(settings::nav_sounds_shown(false), on_tv());
}

/// The website has no player engine to draw subtitles over, so Playback leaves out the controls for them.
#[test]
fn the_website_leaves_out_subtitle_settings_it_cannot_apply() {
    let mut rt = runtime(|_| {});
    rt.update(|s, tx| {
        s.found_service.status = Some(crate::found_subs::Status { available: true, ..Default::default() });
        s.open_settings(settings::Page::Playback, tx);
    });
    frames(&mut rt, 20);
    let shown = |rt: &Runtime<State>, key: &str| rt.elements().iter().any(|e| e.key.as_deref() == Some(key));
    assert!(shown(&rt, "subtitle-sample") && shown(&rt, "seg-subtitle-size") && shown(&rt, "toggle-found-subtitles"), "native Playback has the subtitle controls");
    settings::as_website(|| {
        rt.update(|s, tx| s.open_settings(settings::Page::Playback, tx));
        frames(&mut rt, 20);
    });
    assert!(!shown(&rt, "subtitle-sample") && !shown(&rt, "seg-subtitle-size") && !shown(&rt, "toggle-found-subtitles"), "website Playback has no subtitle controls");
}

/// The website has no player engine, so its shortcut table and sheet leave out the actions that need one.
#[test]
fn the_website_leaves_out_engine_shortcuts() {
    let _lock = crate::i18n::lock_locale();
    use super::shortcuts::Do;
    let engine_only = [Do::Subtitles, Do::Tracks, Do::Timing, Do::Letters, Do::Speed(1), Do::Speed(-1), Do::Info];
    let names = ["Subtitles on or off", "Audio & subtitles", "Subtitles earlier or later", "Subtitles smaller or larger", "Faster", "Slower", "Stream info"];
    let sheet = |rt: &Runtime<State>| rt.elements().iter().filter(|e| e.path.contains("shortcuts-shade")).filter_map(|e| e.text.clone()).collect::<Vec<_>>().join("\n");
    assert!(!shortcuts::engine_shortcuts_shown(false, false, false), "a native build without an engine has no engine shortcuts");
    assert!(shortcuts::engine_shortcuts_shown(true, false, false) && shortcuts::engine_shortcuts_shown(false, true, false), "a player engine or the tests' stand-in has them");
    assert!(!shortcuts::engine_shortcuts_shown(true, false, true) && !shortcuts::engine_shortcuts_shown(false, true, true), "the website hides them");
    for what in engine_only { assert!(!shortcuts::key_of(what).is_empty(), "{what:?} has its key natively"); }
    let mut rt = runtime(|_| {});
    rt.update(|s, _| s.keys.list = true);
    frames(&mut rt, 20);
    let native = sheet(&rt);
    if desktop_layout() {
        for name in names { assert!(native.contains(shortcuts::word(name)), "native sheet omits {name}"); }
    }
    settings::as_website(|| {
        for what in engine_only { assert!(shortcuts::key_of(what).is_empty(), "{what:?} has no key on the website"); }
        rt.update(|s, _| s.keys.list = true);
        frames(&mut rt, 20);
        let site = sheet(&rt);
        if desktop_layout() {
            assert!(!site.is_empty(), "the website's sheet is shown");
            for name in names { assert!(!site.contains(shortcuts::word(name)), "the website's sheet keeps {name}"); }
        }
    });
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

/// An anime's page has its parts in order: one of this show's seasons goes to that season, a film to its own page.
#[test]
fn an_animes_parts_are_in_order_on_its_page() {
    let mut rt = runtime(|s| {
        let mut open = library_title(true);
        let page = open.page.as_mut().unwrap();
        page.own.push(Episode { season: 2, episode: 1, label: "S2 E1".into(), media_key: "own:2".into(), ..Default::default() });
        page.details = Some(Details::default());
        s.anime_pages.insert((true, 7), Some(serde_json::from_value(serde_json::json!({
            "names": { "english": "A title", "romaji": "Taitoru", "native": "\u{30bf}" }, "studio": "A Studio", "score": 90, "next": { "at": 1806840000, "season": 2, "number": 4, "episode": 4 },
            "parts": [
                { "id": 1, "title": "A title", "kind": "Series", "main": true, "here": true, "season": { "number": 1, "from": 1, "to": 12 }, "episodes": 12, "start": "2020-01-01", "status": "finished" },
                { "id": 2, "title": "A title: the film", "kind": "Movie", "main": true, "here": false, "tmdb": { "show": false, "id": 99 }, "season": null, "start": "2021", "status": "finished" },
                { "id": 3, "title": "A title, again", "kind": "Series", "main": true, "here": true, "season": { "number": 2, "from": null, "to": null }, "start": null, "status": "airing" },
                { "id": 4, "title": "A recap", "kind": "Special", "main": false, "here": false }]
        })).unwrap()));
        s.open.push(open);
    });
    assert!(rt.presented("part-4").is_none(), "extras are left out");
    for key in ["part-1", "part-2", "part-3"] { rt.update(move |_, tx| tx.focus_when_shown(key, false)); frames(&mut rt, 40); }
    let facts = ui_facts(&rt.state);
    assert!(facts.iter().any(|(k, v)| k == "Next episode" && v.starts_with("S2 E4 · ")) && facts.iter().any(|(k, v)| k == "Also known as" && v.starts_with("Taitoru")), "{facts:?}");
    let press = |rt: &mut Runtime<State>, key: &'static str| {
        rt.update(move |_, tx| tx.focus_when_shown(key, true));
        frames(rt, 40);
        rt.key(rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() });
        rt.key_up(rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() });
        frames(rt, 40);
    };
    press(&mut rt, "part-3");
    assert_eq!((rt.state.open.len(), rt.state.open[0].season), (1, 2));
    press(&mut rt, "part-2");
    assert_eq!(rt.state.open.last().and_then(|o| o.card.tmdb), Some(99));
    assert!(!rt.state.open.last().unwrap().card.show);
}

/// The row is above the episodes, and they stay where they are when AniList answers.
#[test]
fn an_animes_row_doesnt_push_its_episodes_down() {
    let mut rt = runtime(|s| {
        let mut open = library_title(true);
        let page = open.page.as_mut().unwrap();
        page.card.genres = vec!["Animation".into()];
        page.card.original_language = Some("ja".into());
        page.details = Some(Details::default());
        s.anime_pages.insert((true, 7), None);
        s.open.push(open);
    });
    frames(&mut rt, 20);
    let height = |rt: &Runtime<State>, key: &str| at(rt, key)[3];
    let kept = height(&rt, "part-none");
    let below = at(&rt, "part-none")[1] + kept;
    rt.update(|s, _| {
        let part = |id: i64| serde_json::json!({ "id": id, "title": "A title", "kind": "Series", "main": true, "here": true, "season": { "number": id, "from": 1, "to": 12 }, "status": "finished" });
        s.anime_pages.insert((true, 7), Some(serde_json::from_value(serde_json::json!({ "names": {}, "score": 90, "parts": [part(1), part(2)] })).unwrap()));
    });
    frames(&mut rt, 20);
    assert!(rt.presented("part-none").is_none());
    assert_eq!(height(&rt, "part-1"), kept);
    assert!((at(&rt, "part-1")[1] + kept - below).abs() < 1.0);
}

/// The Library's Unwatched switch leaves out what was seen to the end.
#[test]
fn unwatched_is_a_switch_in_the_library() {
    let mut rt = runtime(|s| {
        let owned = (0..4).map(|n| Card { key: format!("own-{n}"), title: format!("Title {n}"), owned: true, mine: true, watched: n == 0, ..Default::default() }).collect();
        s.library = Some(Library { owned, ..Default::default() });
        s.dest = Dest::Library;
    });
    frames(&mut rt, 20);
    assert!(rt.presented("lib-unwatched").is_some());
    assert_eq!(rt.state.library_listing().0[0], 4);
    rt.update(|s, _| s.unwatched = true);
    frames(&mut rt, 20);
    assert_eq!(rt.state.library_listing().0[0], 3);
    assert!(rt.presented("lib-unwatched").is_some());
}

fn ui_facts(s: &State) -> Vec<(String, String)> { anime::facts(anime::of(s, &s.open[0].card).unwrap()) }

/// A title's page is up on the press with what its card says; what can be played, then TMDB's details, come into the room
/// kept for them.
#[test]
fn nothing_moves_as_a_titles_page_fills() {
    #[cfg(linked)]
    crate::devices::pretend();
    for show in [false, true] {
        for tagline in [None, Some("They came by night.".to_string())] {
            let mut open = library_title(show);
            let known = open.page.take().unwrap();
            open.card.overview = Some("Something happens to someone. ".repeat(8));
            (open.card.year, open.late) = (Some(2020), true);
            let mut rt = runtime(|s| s.open.push(open));
            let keys = ["title-facts", "title-overview"];
            let places = |rt: &Runtime<State>| keys.map(|k| { let r = at(rt, k); (r[1].round(), k) });
            let before = places(&rt);
            assert!(rt.presented("play").is_none() && rt.presented("title-room").is_some());
            let then = |rt: &mut Runtime<State>, page: TitlePage| { rt.update(|s, tx| { s.open[0].page = Some(page); tx.instant(); }); frames(rt, 30); };
            // A show's episodes aren't known yet.
            then(&mut rt, TitlePage { own: vec![], coming: vec!["files".into(), "details".into()], ..known.clone() });
            assert_eq!(places(&rt), before, "show {show}: before its files are known");
            assert!(rt.presented("play").is_none(), "nothing says there is nothing to play");
            then(&mut rt, TitlePage { coming: vec!["details".into()], ..known.clone() });
            assert!(rt.presented("play").is_some());
            assert_eq!(places(&rt), before, "show {show}: its files are known");
            let play = at(&rt, "play")[1];
            let details = Details { tagline: tagline.clone(), overview: Some("Other words.".into()), runtime: Some(55), seasons: Some(5), status: Some("Returning Series".into()),
                age_rating: Some("TV-MA".into()), tmdb_score: Some(8.1), genres: vec!["Drama".into()], ..Default::default() };
            then(&mut rt, TitlePage { details: Some(details), ..known });
            assert_eq!(places(&rt), before, "show {show}, tagline {}: TMDB's details", tagline.is_some());
            assert_eq!(at(&rt, "play")[1], play);
        }
    }
}

/// A streamed-only title keeps the same room while its page is coming as when its copies arrive, signed in too, so the
/// overview under it does not move up once Manage files turns out not to be there.
#[test]
fn a_streamed_title_page_keeps_its_room_as_its_copies_arrive() {
    #[cfg(linked)]
    crate::devices::pretend();
    let card = Card { key: "movie:7".into(), title: "A title".into(), tmdb: Some(7), overview: Some("Its story.".into()), ..Default::default() };
    let open = crate::Open { card: card.clone(), page: None, season: 1, downloaded_only: false, guide: vec![], late: true, sources: None, person: None };
    let mut rt = runtime_of(size(), |s| s.open.push(open));
    let places = |rt: &Runtime<State>| ["title-facts", "title-overview"].map(|k| { let r = at(rt, k); (r[1].round(), k) });
    let before = places(&rt);
    let finished = TitlePage { card: card.clone(), copies: vec![crate::model::Copy { media_key: "movie|p|1".into(), ..Default::default() }], ..Default::default() };
    rt.update(|s, tx| { s.open[0].page = Some(finished); tx.instant(); });
    frames(&mut rt, 30);
    assert!(rt.presented("title-files").is_none(), "nothing to manage in this library");
    assert_eq!(places(&rt), before, "the overview stayed where it was while the copies came");
}

/// On a phone the Watch together pill sits centred on its own line, like the other rows of the title page.
#[test]
fn a_watch_together_pill_is_centred_on_a_phone() {
    if !compact() { return; }
    let rt = runtime(|s| s.open.push(library_title(false)));
    let facts = at(&rt, "title-facts");
    let watch = at(&rt, "watch-together");
    let centre = facts[0] + facts[2] / 2.0;
    assert!((watch[0] + watch[2] / 2.0 - centre).abs() < 1.0, "{watch:?} is not centred on {facts:?}");
}

/// A streamed-only title keeps no room for Manage files: on a 360pt phone its Watch together line follows the two
/// lines its actions take, with no blank band between.
#[test]
fn a_streamed_title_keeps_no_room_for_manage_files() {
    if !compact() { return; }
    let card = Card { key: "movie:7".into(), title: "A title".into(), tmdb: Some(7), ..Default::default() };
    let page = TitlePage { card: card.clone(), copies: vec![crate::model::Copy { media_key: "movie|p|1".into(), ..Default::default() }], ..Default::default() };
    let open = crate::Open { card, page: Some(page), season: 1, downloaded_only: false, guide: vec![], late: false, sources: None, person: None };
    let rt = runtime_of((360.0, 900.0), |s| s.open.push(open));
    assert!(rt.presented("title-files").is_none(), "nothing to manage in this library");
    let line = title_action_line_h(&rt.state);
    let gap = at(&rt, "watch-together")[1] - at(&rt, "play")[1];
    assert!((gap - (2.0 * line + TITLE_ACTION_GAP + TITLE_RECORD_GAP)).abs() < 1.0, "{gap} gap for {line}-high lines");
}

/// The same on a computer with another device: no empty line is kept above the overview for Manage files either.
#[cfg(linked)]
#[test]
fn a_streamed_title_on_a_linked_computer_keeps_no_room_for_manage_files() {
    if !desktop_layout() { return; }
    crate::devices::pretend();
    let card = Card { key: "movie:7".into(), title: "A title".into(), tmdb: Some(7), overview: Some("Its story.".into()), ..Default::default() };
    let page = TitlePage { card: card.clone(), copies: vec![crate::model::Copy { media_key: "movie|p|1".into(), ..Default::default() }], ..Default::default() };
    let open = crate::Open { card, page: Some(page), season: 1, downloaded_only: false, guide: vec![], late: false, sources: None, person: None };
    let rt = runtime_of((1400.0, 900.0), |s| s.open.push(open));
    assert!(rt.presented("title-files").is_none(), "nothing to manage in this library");
    assert!(rt.presented("play-on").is_some(), "the linked device's pill is in the row");
    let line = title_action_line_h(&rt.state);
    let apart = at(&rt, "title-overview")[1] - at(&rt, "play")[1];
    assert!(apart < 2.0 * line, "an empty line was reserved above the overview: {apart} apart with {line}-high lines");
}

/// One title's room through the whole wait: no page, then files still coming, then the finished page. Its facts,
/// Watch together and overview stay put and Manage files never shows for either a streamed or a media-server title.
fn title_room_as_files_arrive(size: (f32, f32), name: &str, card: Card, finished: TitlePage) {
    let open = crate::Open { card: card.clone(), page: None, season: 1, downloaded_only: false, guide: vec![], late: true, sources: None, person: None };
    let mut rt = runtime_of(size, |s| s.open.push(open));
    let places = |rt: &Runtime<State>| ["title-facts", "title-overview", "watch-together"].map(|k| { let r = at(rt, k); (r[1].round(), k) });
    let before = places(&rt);
    assert!(rt.presented("title-files").is_none(), "{name}: no Manage files before the page");
    let waiting = TitlePage { card: card.clone(), coming: vec!["files".into()], ..Default::default() };
    rt.update(move |s, tx| { s.open[0].page = Some(waiting); tx.instant(); });
    frames(&mut rt, 30);
    assert_eq!(places(&rt), before, "{name}: moved while the files were still coming");
    assert!(rt.presented("title-files").is_none(), "{name}: no Manage files while waiting");
    rt.update(move |s, tx| { s.open[0].page = Some(finished); tx.instant(); });
    frames(&mut rt, 30);
    assert_eq!(places(&rt), before, "{name}: moved when the files arrived");
    assert!(rt.presented("title-files").is_none(), "{name}: nothing here to manage");
}

fn title_room_cases() -> [(&'static str, Card, TitlePage); 2] {
    let streamed = Card { key: "movie:7".into(), title: "A title".into(), tmdb: Some(7), overview: Some("Its story.".into()), ..Default::default() };
    let server = Card { key: "own-own:jf-1".into(), title: "A title".into(), tmdb: Some(7), mine: true, owned: true,
        overview: Some("Its story.".into()), ..Default::default() };
    [
        ("streamed", streamed.clone(), TitlePage { card: streamed.clone(), copies: vec![crate::model::Copy { media_key: "movie|p|1".into(), ..Default::default() }], ..Default::default() }),
        ("media server", server.clone(), TitlePage { card: server.clone(), own: vec![Episode { media_key: "own:jf-1".into(), label: "Film".into(), ..Default::default() }], ..Default::default() }),
    ]
}

/// On a 360pt phone a streamed-only and a Jellyfin/Plex/Emby title keep their room from no page through waiting files to
/// the finished page; the extra line Manage files used to reserve is gone.
#[test]
fn streamed_and_server_titles_keep_their_room_as_files_arrive_on_a_phone() {
    if !compact() { return; }
    for (name, card, finished) in title_room_cases() { title_room_as_files_arrive((360.0, 900.0), name, card, finished); }
}

/// The same on a linked computer near the action row's 980pt limit, where the Manage files line used to come and go.
#[cfg(linked)]
#[test]
fn streamed_and_server_titles_keep_their_room_as_files_arrive_on_a_linked_computer() {
    if !desktop_layout() { return; }
    crate::devices::pretend();
    for (name, card, finished) in title_room_cases() { title_room_as_files_arrive((1400.0, 900.0), name, card, finished); }
}

/// A long season builds only the rows near the screen. It looks as a short one does, and every episode can be reached, from
/// both ends.
#[test]
fn a_long_season_is_all_there() {
    let show = |count: i64| runtime(move |s| {
        let mut open = library_title(true);
        let page = open.page.as_mut().unwrap();
        page.own = (1..=count).map(|e| Episode { season: 1, episode: e, media_key: format!("own:{e}"), label: format!("S1 E{e}"), name: Some(if e % 5 == 0 { "A name that is long enough to need a second line in a tile as wide as this one is on a screen of any size at all".into() } else { format!("Day {e}") }),
            overview: (e % 3 != 0).then(|| "They go somewhere, and it isn't what they thought. ".repeat(4)), ..Default::default() }).collect();
        page.details = Some(Details { cast: (0..20).map(|id| crate::model::Person { id, name: format!("An Actor {id}"), ..Default::default() }).collect(), ..Default::default() });
        open.season = 1;
        s.open.push(open);
    });
    let last = EPISODES_AT_ONCE as i64 + 40;
    let (mut short, mut long) = (show(EPISODES_AT_ONCE as i64), show(last));
    let built = |rt: &Runtime<State>| (1..=last).filter(|e| rt.presented(&format!("ep-1-{e}")).is_some()).count();
    assert_eq!(built(&short), EPISODES_AT_ONCE);
    assert!(built(&long) < last as usize, "{} built", built(&long));
    for e in 1..=8 {
        let key = format!("ep-1-{e}");
        assert_eq!(at(&short, &key).map(f32::round), at(&long, &key).map(f32::round), "{key}");
    }
    // A mark on an episode shows on a tile that is already there.
    let marks = |rt: &Runtime<State>| rt.elements().iter().filter(|e| e.text.as_deref() == Some("Watched")).count();
    let before = marks(&long);
    for rt in [&mut short, &mut long] {
        rt.update(|s, _| s.open[0].page.as_mut().unwrap().own[1].position = Some(crate::model::Position { p: 100, d: 100, t: 1, ..Default::default() }));
        frames(rt, 5);
    }
    assert!(marks(&long) > before);
    assert_eq!(marks(&long), marks(&short));
    if !on_tv() { return; }
    let press = |rt: &mut Runtime<State>, key: rune::Key| {
        std::thread::sleep(std::time::Duration::from_millis(90)); // `tv_arrow_gate` goes by the wall clock
        rt.key(rune::KeyEvent { key: key.clone(), mods: Default::default() });
        rt.key_up(rune::KeyEvent { key, mods: Default::default() });
        frames(rt, 5);
        rt.core().focused_key().unwrap_or_default().to_string()
    };
    long.update(|_, tx| tx.focus_when_shown("ep-play-1-1", true));
    frames(&mut long, 30);
    for e in 2..=25 { assert_eq!(press(&mut long, rune::Key::Down), format!("ep-play-1-{e}")); }
    let r = at(&long, "ep-1-25");
    assert!(r[1] >= 0.0 && r[1] + r[3] <= size().1, "it is on screen: {r:?}");
    // From the seasons beside them as in a short one.
    for (rt, end) in [(&mut short, EPISODES_AT_ONCE as i64), (&mut long, last)] {
        rt.update(|_, tx| { tx.scroll_to_y("page", 0.0); tx.focus_when_shown("season-1", true); });
        frames(rt, 40);
        assert_eq!(press(rt, rune::Key::Down), "ep-play-1-2");
        rt.update(|_, tx| { tx.scroll_into_view_in("page", "cast-0"); tx.focus_when_shown("cast-0", true); });
        frames(rt, 1);
        assert_eq!(press(rt, rune::Key::Up), format!("ep-play-1-{end}"), "straight after a long way down");
    }
    // Back from an actor's page (`State::back`): the page goes to the cast at once, past all the episodes.
    long.update(|_, tx| { tx.scroll_into_view_in("page", "cast-0"); tx.focus_when_shown("cast-0", true); });
    frames(&mut long, 30);
    for e in [last, last - 1, last - 2, last - 3] { assert_eq!(press(&mut long, rune::Key::Up), format!("ep-play-1-{e}")); }
    for e in [last - 2, last - 1, last] { assert_eq!(press(&mut long, rune::Key::Down), format!("ep-play-1-{e}")); }
    let below = press(&mut long, rune::Key::Down);
    assert!(below.starts_with("cast-"), "then the cast: {below}");
}

/// A remote's Right on an episode goes to its Sources, and past the end of the line nowhere: not to the cast, far below.
#[test]
fn right_stops_at_the_end_of_an_episode() {
    if !on_tv() { return; }
    let mut rt = runtime(|s| {
        let mut open = library_title(true);
        let page = open.page.as_mut().unwrap();
        // The second episode has two copies.
        page.own = [1, 2, 2, 3].iter().enumerate().map(|(n, &e)| Episode { season: 1, episode: e, media_key: format!("own:{n}"), label: format!("S1 E{e}"), ..Default::default() }).collect();
        page.details = Some(Details { cast: (0..20).map(|id| crate::model::Person { id, name: format!("An Actor {id}"), ..Default::default() }).collect(), ..Default::default() });
        s.open.push(open);
    });
    rt.update(|_, tx| tx.focus_when_shown("ep-play-1-1", true));
    frames(&mut rt, 30);
    let mut go = |key: rune::Key| {
        std::thread::sleep(std::time::Duration::from_millis(90)); // `tv_arrow_gate` goes by the wall clock
        rt.key(rune::KeyEvent { key: key.clone(), mods: Default::default() });
        rt.key_up(rune::KeyEvent { key, mods: Default::default() });
        frames(&mut rt, 20);
        rt.core().focused_key().unwrap_or_default().to_string()
    };
    use rune::Key::{Down, Left, Right};
    assert_eq!([Right, Down, Right, Right, Left, Down, Right].map(&mut go),
        ["ep-play-1-1", "ep-play-1-2", "ep-sources-1-2", "ep-sources-1-2", "ep-play-1-2", "ep-play-1-3", "ep-play-1-3"]);
    assert!(go(Down).starts_with("cast-"), "and Down still leaves them");
}

/// The player's episodes of a long season are built near the screen only. They look as a short season's do, a remote starts on
/// the one that's playing, in sight, and gets to the others.
#[test]
fn the_players_episodes_of_a_long_season_are_all_there() {
    let most = EPISODES_AT_ONCE as i64;
    let built = |rt: &Runtime<State>| (1..=400).filter(|e| rt.presented(&format!("ep-1-{e}")).is_some()).count();
    let (mut short, mut long) = (episodes_open(most, 3, false), episodes_open(400, 3, false));
    for rt in [&mut short, &mut long] { frames(rt, 30); }
    assert_eq!(built(&short), most as usize);
    assert!(built(&long) < most as usize, "{} built", built(&long));
    for e in 1..=4 { let key = format!("ep-1-{e}"); assert_eq!(at(&short, &key).map(f32::round), at(&long, &key).map(f32::round), "{key}"); }
    assert_eq!(short.core().focused_key(), long.core().focused_key());
    let press = |rt: &mut Runtime<State>, key: rune::Key| {
        rt.key(rune::KeyEvent { key: key.clone(), mods: Default::default() });
        rt.key_up(rune::KeyEvent { key, mods: Default::default() });
        frames(rt, 12);
        rt.core().focused_key().unwrap_or_default().to_string()
    };
    for (count, playing) in [(most, 50), (400, 390), (400, 3)] {
        let mut rt = episodes_open(count, playing, true);
        frames(&mut rt, 60);
        let key = format!("ep-1-{playing}");
        assert_eq!(rt.core().focused_key().as_deref(), Some(key.as_str()));
        let (row, list) = (at(&rt, &key), at(&rt, "episode-list"));
        assert!(row[1] >= list[1] - 1.0 && row[1] + row[3] <= list[1] + list[3] + 1.0, "{key} of {count} is in sight: {row:?} in {list:?}");
        for e in [playing + 1, playing + 2, playing + 3] { assert_eq!(press(&mut rt, rune::Key::Down), format!("ep-1-{e}")); }
        for e in [playing + 2, playing + 1, playing] { assert_eq!(press(&mut rt, rune::Key::Up), format!("ep-1-{e}")); }
    }
}

/// A show of `count` episodes in one season, with number `at` playing and the player's episodes open.
fn episodes_open(count: i64, at: i64, keyboard: bool) -> Runtime<State> {
    let mut rt = runtime(|_| {});
    rt.update(move |s, _| {
        s.play(crate::Playing { media_key: format!("ep|p|{at}"), title: "A show".into(), tmdb: Some(7), show: true, season: Some(1), episode: Some(at), ..Default::default() }, vec![]);
        (s.player_episodes, s.player_episode_season) = (true, Some(1));
    });
    frames(&mut rt, 10);
    let mut page = library_title(true).page.unwrap();
    page.own = (1..=count).map(|e| Episode { season: 1, episode: e, media_key: format!("own:{e}"), label: format!("S1 E{e}"), name: Some(format!("Day {e}")), overview: Some("They go somewhere, and it isn't what they thought. ".repeat(3)), ..Default::default() }).collect();
    rt.update(move |s, tx| s.take_player_title(page, keyboard, tx));
    rt
}

/// A long show's episodes are merged once for its page, the player's episode sheet and an episode's Sources sheet, not rebuilt on every frame.
#[test]
fn a_long_shows_episodes_are_merged_once_across_frames() {
    let mut rt = runtime(|s| {
        let mut open = library_title(true);
        let page = open.page.as_mut().unwrap();
        page.own = (1..=240).map(|e| Episode { season: 1, episode: e, media_key: format!("own:{e}"), label: format!("S1 E{e}"), overview: Some("They go somewhere, and it isn't what they thought. ".repeat(4)), ..Default::default() }).collect();
        open.season = 1;
        s.open.push(open);
    });
    frames(&mut rt, 1);
    let _ = crate::model::take_merge_builds();
    frames(&mut rt, 10);
    assert_eq!(crate::model::take_merge_builds(), 0, "the title page rebuilt the show's merged episodes on every frame");
    let mut rt = episodes_open(240, 5, true);
    frames(&mut rt, 1);
    let _ = crate::model::take_merge_builds();
    frames(&mut rt, 10);
    assert_eq!(crate::model::take_merge_builds(), 0, "the player's episode sheet rebuilt the merged episodes on every frame");
    let mut rt = runtime(|s| {
        let mut open = library_title(true);
        let page = open.page.as_mut().unwrap();
        page.own = (1..=240).map(|e| Episode { season: 1, episode: e, media_key: format!("own:{e}"), label: format!("S1 E{e}"), overview: Some("They go somewhere, and it isn't what they thought. ".repeat(4)), ..Default::default() }).collect();
        open.season = 1;
        open.sources = Some(crate::SourcesSheet { episode: Some((1, 5)), expanded: false });
        s.open.push(open);
        // An answered sheet with no preferred copy reaches the merged episode's own key.
        s.sources = Some(("show|p|7".into(), Sources::default()));
    });
    frames(&mut rt, 1);
    let _ = crate::model::take_merge_builds();
    frames(&mut rt, 10);
    assert_eq!(crate::model::take_merge_builds(), 0, "the per-episode Sources sheet rebuilt the merged episodes on every frame");
}

/// What the player's episodes cost with 24 of them and 400. Run it as `title_page_cost`.
#[test]
#[ignore = "a measurement, not a check"]
fn episodes_panel_cost() {
    for (count, at) in [(24, 5), (400, 5), (400, 390)] {
        let mut rt = episodes_open(count, at, true);
        let timed = |rt: &mut Runtime<State>| { let t = std::time::Instant::now(); rt.frame(FRAME as _); t.elapsed().as_secs_f64() * 1e3 };
        let first = timed(&mut rt);
        frames(&mut rt, 60);
        let mut again: Vec<f64> = (0..20).map(|_| { rt.update(|_, _| {}); timed(&mut rt) }).collect();
        again.sort_by(f64::total_cmp);
        println!("PANEL {count} episodes, number {at} playing: opens in a frame of {first:.1} ms, built again {:.2}; {} elements; on {:?} at {:?}", again[10], rt.core().tree.iter_nodes().count(), rt.core().focused_key(), rt.presented(&format!("ep-1-{at}")).map(|r| r.0));
        crate::tests::held(&mut rt, "down the panel", rune::Key::Down, 3.0);
        let pointer = { let mut rt = episodes_open(count, at, false); frames(&mut rt, 60); (rt.core().focused_key(), rt.presented(&format!("ep-1-{at}")).map(|r| r.0)) };
        println!("PANEL with a pointer: {pointer:?}");
    }
}

/// What core has at hand is shown, the rest is asked for once, and a page that could not be had is asked for again.
#[test]
fn a_titles_page_comes_in_two_answers() {
    let mut rt = runtime(|s| {
        let mut open = library_title(true);
        (open.page, open.late) = (None, true);
        s.titles.push_back((5.0, open.clone()));
        s.open.push(open);
    });
    let s = &mut rt.state;
    let answer = |season, coming: &[&str]| TitlePage { own: (season > 0).then(|| Episode { season, episode: 1, media_key: "own:1".into(), ..Default::default() }).into_iter().collect(),
        coming: coming.iter().map(|c| c.to_string()).collect(), ..Default::default() };
    assert!(s.take_title(5.0, true, 7, true, Err("busy".into())), "an app without it at hand waits for the whole");
    assert!(s.page_retry.is_none() && s.titles.len() == 1);
    assert!(s.take_title(5.0, true, 7, true, Ok(answer(0, &["files", "details"]))));
    assert!(s.open[0].page.as_ref().is_some_and(|p| p.waits_for("files")));
    assert!(!s.take_title(5.0, true, 7, false, Ok(answer(3, &[]))));
    assert_eq!((s.open[0].season, s.titles[0].1.season), (3, 3), "the season is chosen once its episodes are known");
    s.open[0].season = 1;
    assert!(s.take_title(5.0, true, 7, true, Ok(answer(3, &["details"]))));
    assert!(!s.take_title(5.0, true, 7, false, Ok(answer(3, &[]))));
    assert_eq!(s.open[0].season, 1, "and what was chosen since stays");
    assert!(!s.take_title(5.0, true, 7, true, Ok(answer(3, &[]))), "all at hand: nothing more is asked");
    assert!(!s.take_title(5.0, true, 7, false, Err("gone".into())));
    assert!(s.page_retry.is_some() && s.titles.is_empty() && s.open[0].page.is_some(), "what is shown stays");
}

/// An anime's card has AniList's score alone, and the others only where AniList has none.
#[test]
fn an_animes_card_has_anilists_score() {
    let mut rt = runtime(|_| {});
    let anime = Card { key: "show:7".into(), title: "An anime".into(), show: true, tmdb: Some(7), year: Some(2020), rating: Some(8.4), genres: vec!["Animation".into()], original_language: Some("ja".into()), ..Default::default() };
    let film = Card { genres: vec!["Drama".into()], ..anime.clone() };
    rt.update(|s, _| {
        s.card_imdb_scores.insert((true, 7), Some("8.8".into()));
        s.anime_scores.insert((true, 7), Some(87));
    });
    assert_eq!(score_words(&rt.state, true, Some(7), Some(8.4)).as_deref(), Some("AniList 87%"));
    let drawn = |s: &State, c: &Card| format!("{:?}", card_scores(s, c, false).0.iter().map(|(n, v, _)| format!("{n} {v}")).collect::<Vec<_>>());
    assert_eq!(drawn(&rt.state, &anime), r#"["AniList 87%"]"#);
    assert_eq!(drawn(&rt.state, &film), r#"["TMDB 8.4", "IMDb 8.8"]"#);
    rt.update(|s, _| { s.anime_scores.insert((true, 7), None); });
    assert_eq!(drawn(&rt.state, &anime), r#"["TMDB 8.4", "IMDb 8.8"]"#);
    rt.update(|s, _| { s.anime_scores.clear(); });
    assert!(card_scores(&rt.state, &anime, false).1, "its room is kept while it isn't known");
}

/// The ratings are one line under the facts, whatever room there is beside them.
#[test]
fn a_titles_ratings_are_on_their_own_line() {
    let mut rt = runtime(|s| {
        let mut open = library_title(true);
        open.page.as_mut().unwrap().details = Some(Details { year: Some(2020), tmdb_score: Some(8.4), imdb: Some("tt1".into()), ..Default::default() });
        s.imdb_scores.insert("tt1".into(), Some("8.8".into()));
        s.anime_scores.insert((true, 7), Some(87));
        s.open.push(open);
    });
    frames(&mut rt, 20);
    let (all, ratings, last) = (at(&rt, "title-facts"), at(&rt, "title-ratings"), at(&rt, "anilist-score"));
    assert!(ratings[1] > all[1] + 10.0, "under the facts: {all:?} {ratings:?}");
    assert!(ratings[3] < 30.0 && last[1] >= ratings[1] && last[1] + last[3] <= ratings[1] + ratings[3] + 1.0, "one line: {ratings:?} {last:?}");
}

fn tap(rt: &mut Runtime<State>, key: &str, time: &mut f64) {
    let (x, y) = middle(at(rt, key));
    *time += 1.0;
    rt.touch(1, rune::TouchPhase::Started, x, y, *time);
    frames(rt, 2);
    rt.touch(1, rune::TouchPhase::Ended, x, y, *time + 0.07);
    frames(rt, 2);
}

/// A finger from `from` through each of `to`, with time between for each step to be felt.
fn slide(rt: &mut Runtime<State>, from: (f32, f32), to: impl Iterator<Item = (f32, f32)>, time: &mut f64) {
    *time += 1.0;
    let (mut t, mut last) = (*time, from);
    rt.touch(1, rune::TouchPhase::Started, from.0, from.1, t);
    for at in to {
        std::thread::sleep(std::time::Duration::from_millis(50));
        (t, last) = (t + 0.05, at);
        rt.touch(1, rune::TouchPhase::Moved, at.0, at.1, t);
        frames(rt, 3);
    }
    rt.touch(1, rune::TouchPhase::Ended, last.0, last.1, t + 0.05);
    frames(rt, 3);
    *time = t + 1.0;
}

/// On a phone each act says its one word and scrolling says none. The same done on a TV or a computer says nothing at all.
#[test]
fn a_finger_is_told_one_thing() {
    use crate::haptics::said;
    let phone = phone_layout();
    let told = |words: &[Feel]| if phone { words.to_vec() } else { vec![] };
    let mut time = 0.0;
    let mut rt = runtime_of((size().0, 1400.0), |s| {
        s.dest = Dest::Settings;
        s.settings_page = Some(settings::Page::Look);
        s.library = Some(Library::default());
    });
    said();

    tap(&mut rt, "toggle-reduce-motion", &mut time);
    assert!(rt.state.prefs.reduce_motion);
    assert_eq!(said(), told(&[Feel::On]));
    tap(&mut rt, "toggle-reduce-motion", &mut time);
    assert_eq!(said(), told(&[Feel::Off]));
    let x = size().0 / 2.0;
    slide(&mut rt, (x, 700.0), (1..12).map(|n| (x, 700.0 - n as f32 * 30.0)), &mut time);
    assert!(said().is_empty(), "scrolling");

    if phone {
        // The setting: silent, without the ticks, and all of it.
        frames(&mut rt, 120);
        for (n, on, tab) in [(0, vec![], vec![]), (1, vec![Feel::On], vec![]), (2, vec![Feel::On], vec![Feel::Tick])] {
            rt.update(|s, tx| s.show_settings_page(Some(settings::Page::Look), tx));
            frames(&mut rt, 60);
            tap(&mut rt, &format!("seg-haptics-{n}"), &mut time);
            assert_eq!((rt.state.prefs.haptics, said()), (n, on));
            tap(&mut rt, "nav-1", &mut time);
            assert_eq!(said(), tab, "level {n}");
            rt.update(|s, tx| s.select(Dest::Settings, tx));
            frames(&mut rt, 60);
        }
        rt.update(|s, tx| s.select(Dest::Home, tx));
        frames(&mut rt, 60);
        // A key's doing isn't a finger's.
        crate::haptics::keyed();
        tap(&mut rt, "nav-1", &mut time);
        assert!(said().is_empty());
    }

    rt.update(|s, _| s.pin_entry = Some(PinEntry { digits: String::new(), step: PinStep::Unlock, wrong: false }));
    frames(&mut rt, 30);
    for _ in 0..3 { tap(&mut rt, "pin-1", &mut time); assert_eq!(said(), told(&[Feel::Key])); }
    tap(&mut rt, "pin-1", &mut time);
    assert!(rt.state.pin_entry.as_ref().unwrap().wrong);
    assert_eq!(said(), told(&[Feel::Key, Feel::Refused]), "the key as it went down, and the answer");
}

#[test]
fn a_held_finger_is_told_its_menu_opened() {
    let mut rt = runtime(|s| {
        s.open.push(library_title(true));
        s.show_sources = Some(serde_json::from_value(serde_json::json!({ "sources": [], "seasons": [{ "season": 1, "episodes": [{ "season": 1, "episode": 2, "name": "Two", "sources": 3 }] }] })).unwrap());
        (s.show_sources_open, s.show_sources_season) = (true, 1);
    });
    crate::haptics::said();
    open_menu(&mut rt, "show-src-ep-1-2", 1.0);
    assert!(rt.presented("ctx-0").is_some());
    assert_eq!(crate::haptics::said(), if phone_layout() { vec![Feel::Hold] } else { vec![] });
}

#[test]
fn a_finger_along_the_seek_bar_is_told_its_steps_and_its_end() {
    let mut rt = film();
    let [x, y, w, h] = at(&rt, "seek");
    let y = y + h / 2.0;
    crate::haptics::said();
    let mut time = 1.0;
    slide(&mut rt, (x + w * 0.3, y), (1..=6).map(|n| (x + w * (0.3 + 0.03 * n as f32), y)), &mut time);
    let steps = crate::haptics::said();
    assert!(rt.state.play.as_ref().unwrap().time() > 2000.0, "it sought");
    slide(&mut rt, (x + w * 0.9, y), [(x + w * 0.97, y), (x + w + 6.0, y), (x + w + 12.0, y)].into_iter(), &mut time);
    let end = crate::haptics::said();
    if !phone_layout() { assert!(steps.is_empty() && end.is_empty()); return; }
    assert!((2..=6).contains(&steps.len()) && steps.iter().all(|w| *w == Feel::Tick), "{steps:?}");
    assert_eq!(end.last(), Some(&Feel::Edge), "{end:?}");
    assert_eq!(end.iter().filter(|w| **w == Feel::Edge).count(), 1, "said once, however far past it: {end:?}");
}

#[cfg(linked)]
#[test]
fn every_key_of_the_remote_is_told_and_ok_is_firmer() {
    crate::devices::pretend();
    let mut rt = runtime(|s| crate::devices::sample(s, false, false, Some("tv")));
    if rt.presented("remote-key-23").is_none() { assert!(!phone_layout()); return; }
    crate::haptics::said();
    let mut time = 0.0;
    for (code, word) in [(19, Feel::Key), (22, Feel::Key), (23, Feel::Press), (4, Feel::Key)] {
        tap(&mut rt, &format!("remote-key-{code}"), &mut time);
        // The first word only: there is no device here to answer, and what's lost is told after.
        assert_eq!(crate::haptics::said().first().copied(), phone_layout().then_some(word), "{code}");
    }
}

/// A key is only offered on a button where it can be pressed: the player's On now says its key on a computer, and just
/// its words on a phone or a TV.
#[test]
fn on_now_names_its_key_only_where_there_is_one() {
    let mut rt = runtime(|_| {});
    rt.update(|s, _| {
        s.play(crate::Playing { media_key: "live|p|1".into(), title: "A channel".into(), ..Default::default() }, vec![]);
    });
    frames(&mut rt, 5);
    let help = rt.elements().into_iter().find_map(|e| if e.key.as_deref() == Some("player-on-now") { e.help } else { None })
        .expect("the On now button");
    assert_eq!(help, if desktop_layout() { "On now (C)" } else { "On now" });
}

/// A button names a keyboard key only on a computer: the player's Back, pause, full screen and mute, a title's Back and a
/// sheet's Close say just their words on a phone and a TV.
#[test]
fn keys_are_named_only_where_there_is_one() {
    let help = |rt: &Runtime<State>, key: &str| rt.elements().into_iter().find_map(|e| if e.key.as_deref() == Some(key) { e.help } else { None });
    let wants = |words: &str, what: shortcuts::Do| Some(if desktop_layout() { format!("{words} ({})", shortcuts::key_of(what)) } else { words.to_string() });
    let mut rt = film();
    assert_eq!(help(&rt, "player-back"), wants("Back", shortcuts::Do::Close));
    assert_eq!(help(&rt, "rewind"), Some(shortcuts::hint("Back 10 s", shortcuts::Do::Seek(-10))));
    assert_eq!(help(&rt, "forward"), Some(shortcuts::hint("Forward 10 s", shortcuts::Do::Seek(10))));
    let volume = |muted: bool, arrows: bool| {
        let words = if muted { "Unmute" } else { "Mute" };
        let mute = if desktop_layout() { format!("{words} ({})", shortcuts::key_of(shortcuts::Do::Mute)) } else { words.to_string() };
        if desktop_layout() && arrows { format!("{mute} · 100% ({}/{})", shortcuts::key_of(shortcuts::Do::Volume(1)), shortcuts::key_of(shortcuts::Do::Volume(-1))) }
        else { format!("{mute} · 100%") }
    };
    if desktop_layout() { assert_eq!(help(&rt, "player-mute"), Some(volume(false, true))); }
    if !phone_layout() { assert_eq!(help(&rt, "pause"), wants("Play or pause", shortcuts::Do::Pause)); }
    // Wide enough that the volume slider is in the row, as a tablet or a landscape phone has it.
    let mut wide = runtime_of((1200.0, 600.0), |_| {});
    wide.update(|s, _| {
        s.play(crate::Playing { media_key: "movie|p|1".into(), title: "A film".into(), start: Some(600_000), ..Default::default() }, vec![]);
        s.play.as_mut().unwrap().duration = 6000.0;
        s.seek_to(600.0);
    });
    frames(&mut wide, 5);
    if !on_tv() { assert_eq!(help(&wide, "player-mute"), Some(volume(false, true))); }
    rt.update(|s, _| if let Some(p) = &mut s.play { p.player_more = true; });
    frames(&mut rt, 5);
    assert_eq!(help(&rt, "more-fullscreen"), wants("Fullscreen", shortcuts::Do::FullScreen));
    assert_eq!(help(&rt, "more-volume-mute"), Some(volume(false, false)));
    if phone_layout() {
        // Upright, the sound button is behind More and opens its sheet instead; on its side the volume menu still hangs over it.
        let mut rt = runtime_of((800.0, 450.0), |s| {
            s.play(crate::Playing { media_key: "movie|p|1".into(), title: "A film".into(), start: Some(600_000), ..Default::default() }, vec![]);
            s.play.as_mut().unwrap().duration = 6000.0;
            s.seek_to(600.0);
        });
        frames(&mut rt, 5);
        rt.update(|s, _| if let Some(p) = &mut s.play { (p.player_menu, p.volume, p.muted) = (Some(crate::PlayerMenu::Volume), 0.0, true); });
        frames(&mut rt, 5);
        assert_eq!(help(&rt, "volume-menu-mute"), wants("Unmute", shortcuts::Do::Mute));
    }
    rt.update(|s, _| { s.play = None; s.open.push(library_title(true)); });
    frames(&mut rt, 20);
    let back = if on_tv() { "title-back" } else if desktop_layout() { "header-back" } else { "back" };
    assert_eq!(help(&rt, back), wants("Back", shortcuts::Do::Close));
    rt.update(|s, _| {
        s.show_sources_open = true;
        s.show_sources = Some(serde_json::from_value(serde_json::json!({ "sources": [], "seasons": [{ "season": 1, "episodes": [{ "season": 1, "episode": 2, "name": "Two", "sources": 3 }] }] })).unwrap());
    });
    frames(&mut rt, 20);
    assert_eq!(help(&rt, "close-show-sources"), wants("Close", shortcuts::Do::Close));
    // The setup and sign-in Back controls are named like the other back controls too.
    rt.update(|s, _| { s.show_sources_open = false; s.open.clear(); s.setup = Some(crate::ui::setup::Step::Playlist); });
    frames(&mut rt, 20);
    assert_eq!(help(&rt, "setup-back"), wants("Back", shortcuts::Do::Close));
    rt.update(|s, _| { s.setup = None; s.show_sign_in = true; });
    frames(&mut rt, 20);
    assert_eq!(help(&rt, "signin-back"), wants("Back", shortcuts::Do::Close));
}

/// The More sheet's buttons are the row's buttons: the same words and the same keys where there is a keyboard.
#[test]
fn the_more_sheet_names_the_same_keys_as_the_row() {
    let mut rt = runtime(|_| {});
    rt.update(|s, _| {
        let item = crate::Playing { media_key: "ep|p|1".into(), title: "An episode".into(), tmdb: Some(7), show: true, season: Some(1), episode: Some(1), ..Default::default() };
        let next = crate::Playing { media_key: "ep|p|2".into(), title: "Another".into(), tmdb: Some(7), show: true, season: Some(1), episode: Some(2), ..Default::default() };
        s.play(item, vec![next]);
        s.play.as_mut().unwrap().player_more = true;
    });
    frames(&mut rt, 10);
    let help = |rt: &Runtime<State>, key: &str| rt.elements().into_iter().find_map(|e| if e.key.as_deref() == Some(key) { e.help } else { None });
    let wants = |words: &str, what: shortcuts::Do| Some(if desktop_layout() { format!("{words} ({})", shortcuts::key_of(what)) } else { words.to_string() });
    assert_eq!(help(&rt, "more-next"), wants("Next episode", shortcuts::Do::Next));
    assert_eq!(help(&rt, "more-sources"), wants("Sources", shortcuts::Do::Copies));
    assert_eq!(help(&rt, "more-episodes"), wants("Episodes", shortcuts::Do::Episodes));
    #[cfg(linked)]
    {
        crate::devices::pretend();
        // Linked devices are read at build time: redraw the sheet now the test has them.
        rt.update(|_, tx| tx.instant());
        frames(&mut rt, 5);
        assert_eq!(help(&rt, "more-devices"), wants("Play on another device", shortcuts::Do::Devices));
    }
}

/// The More sheet's keys do its rows' work: the sheet closes and the thing the row names opens, or the setting changes.
#[test]
fn the_more_sheets_keys_do_what_its_rows_do() {
    if !on_computer() { return; }
    let chord = |rt: &mut Runtime<State>, text: &str, mods: rune::Mods| {
        let ev = rune::KeyEvent { key: rune::Key::Text(text.to_string()), mods };
        rt.key(ev.clone());
        rt.key_up(ev);
        frames(rt, 5);
    };
    let key = |rt: &mut Runtime<State>, text: &str| chord(rt, text, Default::default());
    let film = |rt: &mut Runtime<State>, tmdb: Option<i64>, show: bool, queue: Vec<crate::Playing>| {
        rt.update(move |s, _| {
            s.play(crate::Playing { media_key: "movie|p|1".into(), title: "A film".into(), tmdb, show, ..Default::default() }, queue);
            if let Some(p) = &mut s.play { p.player_more = true; }
        });
        frames(rt, 5);
    };
    let sheet_closed = |rt: &Runtime<State>| !rt.state.play.as_ref().unwrap().player_more;

    let mut rt = runtime(|_| {});
    film(&mut rt, Some(7), false, vec![]);
    key(&mut rt, "s");
    assert!(rt.state.player_sources && sheet_closed(&rt), "Sources (S)");

    let mut rt = runtime(|_| {});
    film(&mut rt, Some(7), true, vec![]);
    key(&mut rt, "e");
    assert!(rt.state.player_episodes && sheet_closed(&rt), "Episodes (E)");

    let mut rt = runtime(|_| {});
    let next = crate::Playing { media_key: "movie|p|2".into(), title: "Another".into(), ..Default::default() };
    film(&mut rt, Some(7), true, vec![next]);
    key(&mut rt, "n");
    assert_eq!(rt.state.play.as_ref().unwrap().item.media_key, "movie|p|2", "Next episode (N)");
    assert!(!rt.state.play.as_ref().unwrap().player_more, "Next episode closes the sheet");

    let mut rt = runtime(|_| {});
    film(&mut rt, Some(7), true, vec![]);
    key(&mut rt, "m");
    assert!(rt.state.play.as_ref().unwrap().muted, "Mute (M)");

    let mut rt = runtime(|_| {});
    film(&mut rt, Some(7), true, vec![]);
    key(&mut rt, "f");
    assert!(rt.state.fullscreen && sheet_closed(&rt), "Fullscreen (F)");

    if crate::small::possible() {
        let mut rt = runtime(|_| {});
        film(&mut rt, Some(7), true, vec![]);
        key(&mut rt, "p");
        assert!(rt.state.small && sheet_closed(&rt), "Small player (P)");
    }

    #[cfg(linked)]
    {
        crate::devices::pretend();
        let mut rt = runtime(|_| {});
        film(&mut rt, Some(7), true, vec![]);
        chord(&mut rt, "d", rune::Mods { cmd: true, ..Default::default() });
        assert!(rt.state.devices.open && sheet_closed(&rt), "Play on another device ({})", shortcuts::key_of(shortcuts::Do::Devices));
    }

    #[cfg(engine)]
    {
        let mut rt = runtime(|_| {});
        film(&mut rt, Some(7), true, vec![]);
        assert!(rt.state.play.as_ref().is_some_and(|p| p.video.is_some()), "the engine is open");
        key(&mut rt, "a");
        assert!(matches!(rt.state.play.as_ref().unwrap().player_menu, Some(crate::PlayerMenu::Tracks)), "Audio & subtitles (A)");
        assert!(sheet_closed(&rt), "Tracks closes the sheet");
    }

    // Without an engine the span a live game can be moved in is made up.
    #[cfg(not(engine))]
    {
    crate::HELD.set(Some((100.0, 400.0)));
    let mut rt = runtime(|_| {});
    rt.update(|s, _| {
        live::watch_these(s, live::Offer { title: "A game".into(), ways: vec![("One".into(), vec!["p|1".into(), "p|2".into()])], ..Default::default() });
        if let Some(p) = &mut s.play { p.player_more = true; }
    });
    frames(&mut rt, 5);
    key(&mut rt, "c");
    assert!(rt.state.play.as_ref().is_some_and(|p| p.streams_open && !p.player_more) && live::on_now_open(&rt.state), "On now (C)");

    let mut rt = runtime(|_| {});
    rt.update(|s, _| {
        live::watch_these(s, live::Offer { title: "A game".into(), ways: vec![("One".into(), vec!["p|1".into(), "p|2".into()])], ..Default::default() });
        if let Some(p) = &mut s.play { p.player_more = true; }
    });
    frames(&mut rt, 5);
    key(&mut rt, "s");
    assert!(rt.state.play.as_ref().is_some_and(|p| p.streams_open && !p.player_more) && !live::on_now_open(&rt.state), "Streams (S)");
    crate::HELD.set(None);
    }
}

/// A TV's keyboard edits a folder path in the folder field, on its keys and from another device, and not in search.
#[test]
fn a_tv_types_a_folder_path_into_the_folder_field() {
    if !on_tv() { return; }
    let mut rt = runtime(|s| { s.manage.path = TextEdit::new(""); s.query = TextEdit::new(""); });
    rt.update(|s, _| { s.open_tv_keyboard("folder-path"); s.tv_keyboard_system = true; });
    frames(&mut rt, 30);
    rt.ime(rune::Ime::Commit("D".into()));
    frames(&mut rt, 2);
    assert_eq!((rt.state.manage.path.text.as_str(), rt.state.query.text.as_str()), ("D", ""), "the system keyboard types the folder path");
    rt.update(|s, _| { s.tv_keyboard_system = false; s.tv_keyboard_char(':'); });
    assert_eq!(rt.state.manage.path.text, "D:", "and so do the on-screen keys");
    assert_eq!(rt.state.tv_field_text("folder-path"), "D:");
    rt.update(|s, _| s.tv_set_field_text("E".into()));
    assert_eq!(rt.state.manage.path.text, "E", "text sent from another device");
    rt.update(|s, _| s.tv_keyboard_system = true);
    frames(&mut rt, 10);
    assert!(rt.presented("tv-kb-input").is_some(), "the system field is shown for it");
    assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some(r"D:\Movies or \\nas\movies")), "and the keyboard names the folder field");
    assert_eq!(rt.state.query.text, "", "search is left alone");
}

/// The TV keyboard's field hints name the server fields as their open form does.
#[test]
fn the_tv_keyboard_names_server_fields_as_their_form_does() {
    if !on_tv() { return; }
    let texts = |rt: &Runtime<State>| rt.elements().into_iter().filter_map(|e| e.text).collect::<Vec<String>>();
    let mut rt = runtime(|s| {
        s.dest = Dest::Settings;
        s.settings_page = Some(settings::Page::Sources);
        s.settings_form = Some("silo");
        s.server_kind = crate::model::ServerKind::Jellyfin;
    });
    frames(&mut rt, 10);
    rt.update(|s, _| s.open_tv_keyboard("server-user"));
    frames(&mut rt, 10);
    let shown = texts(&rt);
    assert!(shown.iter().any(|t| t == "Username # profile"), "{shown:?}");
    assert!(!shown.iter().any(|t| t == "Username"), "the keyboard follows the open Silo form, not a stale kind: {shown:?}");
    rt.update(|s, _| s.open_tv_keyboard("server-address"));
    frames(&mut rt, 10);
    let shown = texts(&rt);
    assert!(shown.iter().any(|t| t == "https://silo.example"), "{shown:?}");
    assert!(!shown.iter().any(|t| t == "http://server:8096"), "{shown:?}");

    let mut rt = runtime(|s| {
        s.dest = Dest::Settings;
        s.settings_page = Some(settings::Page::Sources);
        s.settings_form = Some("jellyfin");
        s.server_kind = crate::model::ServerKind::Jellyfin;
    });
    frames(&mut rt, 10);
    for (field, want, old) in [("jellyfin-user", "Username", "Jellyfin username"), ("jellyfin-password", "Password", "Jellyfin password")] {
        let name = field;
        rt.update(move |s, _| s.open_tv_keyboard(name));
        frames(&mut rt, 10);
        let shown = texts(&rt);
        assert!(shown.iter().any(|t| t == want), "{field}: {shown:?}");
        assert!(!shown.iter().any(|t| t == old), "{field}: {shown:?}");
    }
}

/// The TV keyboard names the other fields as the forms that open it do, in every layout's form.
#[test]
fn the_tv_keyboard_names_every_field_as_its_form_does() {
    fn check(field: &'static str, fill: impl FnOnce(&mut State), want: &str, old: &str) {
        let mut rt = runtime(|s| {
            fill(s);
            // Rune hides even the label of a secure input. Use empty plain edits to read the form's words.
            if !on_tv() {
                match field {
                    "omdb-key" => s.omdb_key_edit = TextEdit::new(""),
                    "server-secret" => s.server_secret_edit = TextEdit::new(""),
                    "pl-pass" => s.pl_pass = TextEdit::new(""),
                    _ => {}
                }
            }
        });
        // The open form may sit below the page's fold, where Rune leaves its rows unmounted until scrolled to.
        rt.update(|_, tx| { tx.instant(); tx.scroll_into_view(field); });
        frames(&mut rt, 10);
        let texts = |rt: &Runtime<State>| rt.elements().into_iter().filter_map(|e| e.text).collect::<Vec<String>>();
        let shows = |rt: &Runtime<State>, word: &str| rt.elements().iter().any(|e| [e.text.as_deref(), e.label.as_deref(), e.accessible_name.as_deref()].into_iter().flatten().any(|t| t == word));
        let shown = texts(&rt);
        let label = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(field)).and_then(|e| e.label);
        assert_eq!(label.as_deref(), Some(want), "{field}: the form says {want}: {shown:?}");
        assert!(!shows(&rt, old), "{field}: the form still says {old}: {shown:?}");
        if !on_tv() { return; }
        rt.update(|s, _| s.open_tv_keyboard(field));
        frames(&mut rt, 20);
        let shown = texts(&rt);
        assert!(shown.iter().filter(|t| *t == want).count() >= 2, "{field}: the TV keyboard names the field {want}: {shown:?}");
        assert!(!shows(&rt, old), "{field}: the TV keyboard still says {old}: {shown:?}");
    }
    check("omdb-key", |s| { (s.dest, s.settings_page, s.settings_form) = (Dest::Settings, Some(settings::Page::Sources), Some("omdb")); }, "Paste your OMDb key", "Paste your OMDB key");
    check("server-secret", |s| { (s.dest, s.settings_page, s.settings_form) = (Dest::Settings, Some(settings::Page::Server), Some("server")); }, "Access secret", "Access secret (manual only)");
    check("approve-code", |s| {
        s.account = Some(crate::Account { account: "signed_in".into(), ..Default::default() });
        (s.dest, s.settings_page) = (Dest::Settings, Some(settings::Page::Account));
    }, "Type its code", "Sign-in code from the other device");
    check("pl-user", |s| s.setup = Some(setup::Step::Playlist), "Xtream username", "Username");
    check("pl-pass", |s| s.setup = Some(setup::Step::Playlist), "Xtream password", "Password");
}

/// A page field has the same name for a screen reader on every layout, not what was typed or the keyboard's hint.
#[test]
fn a_pages_fields_are_named_for_a_screen_reader() {
    let mut rt = runtime(|s| {
        (s.dest, s.settings_page, s.playlists, s.adding_playlist) = (Dest::Settings, Some(settings::Page::Sources), Some(Vec::new()), true);
        s.pl_name = TextEdit::new("My list");
    });
    frames(&mut rt, 20);
    let field = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("pl-name")).expect("the name field");
    assert_eq!(field.accessible_name.as_deref(), Some("Name (optional)"));
}

/// Add-ons with torrents only say where they play without calling this computer a PC on a Mac or Linux.
#[test]
fn torrent_only_addons_say_computer_not_pc() {
    let mut rt = runtime(|s| {
        let mut open = library_title(false);
        open.sources = Some(crate::SourcesSheet { episode: None, expanded: false });
        s.open.push(open);
        s.sources = Some(("movie|p|1".into(), Sources { addons: "done".into(), torrent_addons: vec!["An add-on".into()], ..Default::default() }));
    });
    frames(&mut rt, 20);
    let said = rt.elements().into_iter().filter_map(|e| e.text).find(|t| t.contains("only has torrents"));
    assert_eq!(said.as_deref(), Some("An add-on only has torrents for this. They play on your computer, or through a home server."));
}

struct ReadyForTest;
impl ReadyForTest {
    fn new(on: bool) -> Self { crate::startup::set_ready_for_test(Some(on)); ReadyForTest }
}
impl Drop for ReadyForTest { fn drop(&mut self) { crate::startup::set_ready_for_test(None); } }

#[cfg(not(any(windows, target_arch = "wasm32", target_os = "android")))]
static GLANCE_VIEWS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(not(any(windows, target_arch = "wasm32", target_os = "android")))]
static GLANCE_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[cfg(not(any(windows, target_arch = "wasm32", target_os = "android")))]
fn glance_view(_: &State, _: &mut rune::Cx<State>) -> El {
    GLANCE_VIEWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    rune::el().key("glance-root")
}

/// On a Mac or Linux computer the poll asks for core's glance, on a thread of its own; its answer comes through
/// `pc_came`, and an unchanged answer rebuilds nothing.
#[cfg(not(any(windows, target_arch = "wasm32", target_os = "android")))]
#[test]
fn a_computer_hears_its_glance() {
    let _serial = GLANCE_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let _ready = ReadyForTest::new(true);
    let size = (160.0, 100.0);
    let app = App::new(AppSpec::without_init("t", size, glance_view));
    let handle = app.handle();
    let mut s = crate::first_state(handle.clone(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
    let shared = serde_json::json!({ "shared": true });
    s.pc = Some(shared.clone());
    s.library = Some(Library::default());
    s.rec.made_up = true;
    (s.dest, s.settings_page, s.account_at, s.asked.at) = (Dest::Settings, Some(settings::Page::About), 1e9, 1e9);
    let mut rt = app.with_state(s).headless_runtime(size, rune::Env::new(true, 1.0));
    for _ in 0..3 { rt.frame(FRAME as _); }
    GLANCE_VIEWS.store(0, std::sync::atomic::Ordering::Relaxed);
    let spawned = || crate::PC_GLANCE_SPAWNS.with(|c| c.get());
    let first = spawned();
    let main = std::thread::current().id();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
    let read_seen = seen.clone();
    let same = shared.clone();
    crate::pc_glance_read_for_test(move || {
        *read_seen.lock().unwrap() = Some(std::thread::current().id());
        Some(same)
    });
    let _ = rt.update_if(|s, tx| { let _ = crate::poll(s, 100.0, tx); false });
    assert_eq!(rt.state.pc_at, 100.0, "the poll asked for core's glance");
    assert_eq!(spawned(), first + 1, "the poll spawned a glance thread");
    let join = crate::pc_glance_join_for_test().expect("the glance thread to join");
    join.join().unwrap();
    assert_ne!(seen.lock().unwrap().unwrap(), main, "glance was read on the poll thread");
    assert_eq!(rt.state.pc, Some(shared.clone()), "the answer is not applied inline");
    rt.frame(FRAME as _);
    assert_eq!(rt.state.pc, Some(shared.clone()));
    assert_eq!(GLANCE_VIEWS.load(std::sync::atomic::Ordering::Relaxed), 0, "an unchanged glance rebuilt the view");

    let _ = rt.update_if(|s, tx| { let _ = crate::poll(s, 101.0, tx); false });
    assert_eq!(rt.state.pc_at, 100.0, "not asked again within the interval");
    assert_eq!(spawned(), first + 1, "no second glance within the interval");
    assert!(crate::pc_glance_join_for_test().is_none(), "no thread was spawned within the interval");

    let changed = serde_json::json!({ "shared": false });
    let next = changed.clone();
    crate::pc_glance_read_for_test(move || Some(next));
    let _ = rt.update_if(|s, tx| { let _ = crate::poll(s, 106.0, tx); false });
    assert_eq!(rt.state.pc_at, 106.0, "asked again after it");
    assert_eq!(spawned(), first + 2, "and spawned a second glance thread");
    let join = crate::pc_glance_join_for_test().expect("the second glance thread");
    join.join().unwrap();
    assert_eq!(rt.state.pc, Some(shared), "the new answer waits for the frame");
    rt.frame(FRAME as _);
    assert_eq!(rt.state.pc, Some(changed), "the answer reached State::pc through pc_came");
    assert!(GLANCE_VIEWS.load(std::sync::atomic::Ordering::Relaxed) > 0, "a changed glance rebuilds the view");
}

/// Before the first picture the glance is not asked: it reads core's media library, and the first picture must not wait for it.
#[cfg(not(any(windows, target_arch = "wasm32", target_os = "android")))]
#[test]
fn a_computer_waits_for_the_first_picture_before_its_glance() {
    let _serial = GLANCE_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let size = (160.0, 100.0);
    let app = App::new(AppSpec::without_init("t", size, glance_view));
    let handle = app.handle();
    let mut s = crate::first_state(handle, crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
    let old = serde_json::json!({ "shared": true });
    s.pc = Some(old.clone());
    let mut rt = app.with_state(s).headless_runtime(size, rune::Env::new(true, 1.0));
    for _ in 0..3 { rt.frame(FRAME as _); }
    let spawned = || crate::PC_GLANCE_SPAWNS.with(|c| c.get());
    let first = spawned();
    {
        let _ready = ReadyForTest::new(false);
        assert!(crate::startup::glance_ready(true), "a tray with no window has no first picture to wait for");
        assert!(!crate::startup::glance_ready(false), "a window waits for its first picture");
        let at = rt.state.pc_at;
        let _ = rt.update_if(|s, tx| { assert!(!s.follow_pc(100.0, tx), "nothing is asked before the first picture"); false });
        assert_eq!(rt.state.pc_at, at, "the first look is not due before the first picture");
        assert_eq!(rt.state.pc, Some(old.clone()), "the old glance stays when no new one is asked");
        assert_eq!(spawned(), first, "no glance thread spawned before the first picture");
        assert!(crate::pc_glance_join_for_test().is_none());
    }
    let _ready = ReadyForTest::new(true);
    let changed = serde_json::json!({ "shared": false });
    let next = changed.clone();
    crate::pc_glance_read_for_test(move || Some(next));
    let _ = rt.update_if(|s, tx| { assert!(!s.follow_pc(100.0, tx), "the look starts on its thread"); false });
    assert_eq!(rt.state.pc_at, 100.0, "the first look after the picture is due");
    assert_eq!(spawned(), first + 1, "one glance thread spawned once the picture is there");
    let join = crate::pc_glance_join_for_test().expect("the glance thread to join");
    join.join().unwrap();
    assert_eq!(rt.state.pc, Some(old), "the answer comes through pc_came, not inline");
    rt.frame(FRAME as _);
    assert_eq!(rt.state.pc, Some(changed), "the spawned glance reached State::pc through update_if");
}

/// A read that panics still clears the running mark, so the next glance is not lost.
#[cfg(not(any(windows, target_arch = "wasm32", target_os = "android")))]
#[test]
fn a_panicking_glance_lets_the_next_one_start() {
    let _serial = GLANCE_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let _ready = ReadyForTest::new(true);
    let size = (160.0, 100.0);
    let app = App::new(AppSpec::without_init("t", size, glance_view));
    let handle = app.handle();
    let mut s = crate::first_state(handle.clone(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
    let old = serde_json::json!({ "shared": true });
    s.pc = Some(old.clone());
    let mut rt = app.with_state(s).headless_runtime(size, rune::Env::new(true, 1.0));
    for _ in 0..3 { rt.frame(FRAME as _); }
    let spawned = || crate::PC_GLANCE_SPAWNS.with(|c| c.get());
    let first = spawned();
    crate::pc_glance_read_for_test(|| panic!("test glance read"));
    crate::pc_glance(handle.clone());
    assert_eq!(spawned(), first + 1, "the panicking glance was spawned");
    let join = crate::pc_glance_join_for_test().expect("the panicking glance thread");
    assert!(join.join().is_err(), "the read panicked on its thread");
    rt.frame(FRAME as _);
    assert_eq!(rt.state.pc, Some(old), "a panicking glance changed nothing");

    let changed = serde_json::json!({ "shared": false });
    let next = changed.clone();
    crate::pc_glance_read_for_test(move || Some(next));
    crate::pc_glance(handle);
    assert_eq!(spawned(), first + 2, "the running mark was cleared after the panic");
    let join = crate::pc_glance_join_for_test().expect("the next glance thread");
    join.join().unwrap();
    rt.frame(FRAME as _);
    assert_eq!(rt.state.pc, Some(changed), "the next glance reached State::pc through update_if");
}

/// Windows' tray poll and its first menu go through the same gate: no core glance before a window has its first
/// picture, but a tray with no window has none to wait for.
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
#[test]
fn a_windows_tray_waits_for_the_first_picture_before_its_glance() {
    let asked = || crate::tray_gate::glances();
    {
        let _ready = ReadyForTest::new(false);
        let before = asked();
        assert!(crate::tray_gate::follow_glance(false).is_none(), "the tray poll waits for the window's first picture");
        assert_eq!(asked(), before, "it asks core no glance before then");
        assert!(crate::tray_gate::follow_glance(true).is_some(), "a tray with no window has none to wait for");
        assert_eq!(asked(), before + 1, "and asks core's glance");

        let before = asked();
        assert!(crate::tray_gate::show_glance(false).is_none(), "show before the first picture has no glance for its first menu");
        assert_eq!(asked(), before, "show before the first picture asks no glance");
        let _ = crate::tray_gate::show_glance(true);
        assert_eq!(asked(), before + 1, "show with no window asks at once");
    }
    let _ready = ReadyForTest::new(true);
    let before = asked();
    assert!(crate::tray_gate::follow_glance(false).is_some(), "after the first picture the poll asks core");
    assert_eq!(asked(), before + 1, "one glance for it");
    let _ = crate::tray_gate::show_glance(false);
    assert_eq!(asked(), before + 2, "and show asks once the picture is there");
}

/// The tray's real poll and first menu call that tested gate, not core's glance themselves.
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
#[test]
fn the_windows_tray_calls_its_glance_gate() {
    let tray = include_str!("../tray.rs");
    assert!(tray.contains("let Some(g) = crate::tray_gate::follow_glance(asleep()) else"), "follow calls the tested gate");
    assert!(tray.contains("let g = crate::tray_gate::show_glance(asleep());"), "show calls the tested gate");
    assert!(!tray.contains("jasktv_core::glance"), "the tray asks core only through the gate");
}

/// A TV's Settings opens another device only the way every layout does, by the Devices button in the bar; the old
/// settings card there was from before the TV bar had one.
#[cfg(linked)]
#[test]
fn a_tv_has_no_second_way_to_devices_in_settings() {
    let mut rt = runtime(|s| {
        s.account = Some(crate::Account { account: "signed_in".into(), ..Default::default() });
        s.dest = Dest::Settings;
        s.settings_page = Some(settings::Page::Account);
    });
    frames(&mut rt, 20);
    assert!(rt.presented("nav-settings").is_some() || rt.presented("settings-list").is_some(), "Settings is up");
    assert!(rt.presented("open-devices").is_none(), "only the header's Devices opens them");
}

/// A phone shows a title's genres only when they fit on its facts line; long ones would wrap, so they stay off.
#[test]
fn a_phones_title_page_shows_genres_only_when_they_fit_one_line() {
    if !phone_layout() { return; }
    // Four, of which the facts line has three: the page's own list of them, further down, has them all.
    let mut rt = runtime(|s| {
        let mut open = library_title(false);
        open.card.year = Some(2020);
        let page = open.page.as_mut().unwrap();
        page.details = Some(Details { runtime: Some(100), age_rating: Some("PG".into()), genres: ["Drama", "War", "Crime", "Music"].map(String::from).into(), ..Default::default() });
        s.open.push(open);
    });
    frames(&mut rt, 20);
    assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some("Drama, War, Crime")), "short genres are on the facts line");
    rt.update(|s, _| { s.open[0].page.as_mut().unwrap().details.as_mut().unwrap().genres = ["Science Fiction", "Documentary", "Thriller", "Music"].map(String::from).into(); });
    frames(&mut rt, 20);
    assert!(!rt.elements().iter().any(|e| e.text.as_deref() == Some("Science Fiction, Documentary, Thriller")), "long genres would wrap the line");
}

/// Watch alongside is only offered where Multiview can open: the website has no engine and hides it instead of a dead button.
#[test]
fn watch_alongside_is_offered_only_where_it_can_open() {
    let mut rt = runtime(|_| {});
    rt.update(|s, _| s.play(crate::Playing { media_key: "movie|p|1".into(), title: "A film".into(), ..Default::default() }, vec![]));
    frames(&mut rt, 5);
    let keys = |rt: &Runtime<State>| rt.elements().iter().filter_map(|e| e.key.clone()).collect::<Vec<String>>();
    let directly = keys(&rt).iter().any(|k| k == "player-alongside");
    assert_eq!(directly, cfg!(engine) && desktop_layout(), "Watch alongside is on a computer's toolbar only with an engine");
    rt.update(|s, _| if let Some(p) = &mut s.play { p.player_more = true; });
    frames(&mut rt, 5);
    let sheet_key = if desktop_layout() { "more-alongside" } else { "player-alongside" };
    let in_sheet = keys(&rt).iter().any(|k| k == sheet_key);
    assert_eq!(in_sheet, cfg!(engine), "the More sheet offers Watch alongside as {sheet_key} only with an engine");
}

/// Every source origin core can send has its own plain label, and the show source counts read all of them.
#[test]
fn every_origin_has_its_own_label() {
    let got: Vec<String> = ["server", "jellyfin", "emby", "silo", "plex", "playlist", "addon", "torrent", "elsewhere"].iter().map(|o| origin_label(o)).collect();
    assert_eq!(got, ["Your server", "Jellyfin", "Emby", "Silo", "Plex", "Playlists", "Add-ons", "Torrents", "elsewhere"]);
    let c: ShowOriginCounts = serde_json::from_value(serde_json::json!({ "server": 1, "jellyfin": 2, "emby": 3, "silo": 4, "plex": 5, "playlist": 6 })).unwrap();
    assert_eq!((c.server, c.jellyfin, c.emby, c.silo, c.plex, c.playlist), (1, 2, 3, 4, 5, 6));
}

/// A TV shows a pairing code as it is typed, as the other layouts do; its field preview and keyboard mask the same fields.
#[test]
fn a_tv_keyboard_shows_a_pairing_code_as_typed() {
    let mut rt = runtime(|s| {
        s.dest = Dest::Settings;
        s.settings_page = Some(settings::Page::Server);
        s.settings_form = Some("server");
        s.pair_code_edit = TextEdit::new("ABCD23");
    });
    frames(&mut rt, 20);
    if !on_tv() { return; }
    rt.update(|s, _| s.open_tv_keyboard("pair-code"));
    frames(&mut rt, 20);
    let shown = rt.elements().iter().filter_map(|e| e.text.clone()).collect::<Vec<_>>().join("\n");
    assert!(shown.contains("ABCD23"), "the pairing code is drawn as typed: {shown}");
    assert!(!shown.contains(&"•".repeat(6)), "the TV keyboard does not mask a pairing code the other layouts show");
}

/// A TV's keyboard edits the debrid key on its own keys, the system keyboard and another device, and masks it.
#[test]
fn a_tv_types_the_debrid_key_and_masks_it() {
    let mut rt = runtime(|s| {
        s.dest = Dest::Settings;
        s.settings_page = Some(settings::Page::Sources);
        s.ext.debrid = Some(crate::model::DebridStatus { active: None, services: vec![crate::model::DebridService { service: "torbox".into(), set: false }] });
        s.ext.debrid_service = Some("torbox".into());
        s.ext.debrid_key = TextEdit::new("tb-secret").secure();
    });
    frames(&mut rt, 20);
    let shown = rt.elements().iter().filter_map(|e| e.text.clone()).collect::<Vec<_>>().join("\n");
    assert!(!shown.contains("tb-secret"), "the debrid key is not drawn in the clear");
    if !on_tv() { return; }
    assert!(shown.contains(&"•".repeat(9)), "the TV shows bullets for the debrid key");
    rt.update(|s, _| { s.ext.debrid_key = TextEdit::new("").secure(); });
    let key = "debrid-key";
    assert_ne!(tv::field_hint(&rt.state, key), "Text", "{key} has its own hint");
    rt.update(|s, _| { s.open_tv_keyboard(key); s.tv_keyboard_system = false; s.tv_keyboard_char('q'); });
    assert_eq!(rt.state.tv_field_text(key), "q", "{key} takes the on-screen key");
    rt.update(|s, _| { s.tv_set_field_text("r".into()); });
    assert_eq!(rt.state.tv_field_text(key), "r", "{key} takes text sent from another device");
    rt.update(|s, _| { s.tv_set_field_text(String::new()); s.open_tv_keyboard(key); s.tv_keyboard_system = true; });
    frames(&mut rt, 20);
    // A secure field takes no IME composition; the system keyboard's commit arrives as typed text (Rune's commit_secure_text).
    rt.key(rune::KeyEvent { key: rune::Key::Text("w".into()), mods: Default::default() });
    frames(&mut rt, 2);
    assert_eq!(rt.state.tv_field_text(key), "w", "{key} takes the system keyboard, not search");
    assert_eq!(rt.state.query.text, "", "search is left alone");
}

fn guest_room_state(s: &mut State) { guest_room_state_playing(s, true); }

fn guest_room_state_playing(s: &mut State, room_playing: bool) {
    s.clock = 1.0;
    s.play(crate::Playing { media_key: "movie|tmdb|1".into(), title: "Dune".into(), tmdb: Some(1), ..Default::default() }, vec![]);
    if let Some(p) = &mut s.play { p.duration = 6000.0; p.shown_until = 10.0; }
    let snap: crate::rooms::Snapshot = serde_json::from_value(serde_json::json!({
        "open": true, "role": "guest", "you": "g", "state": "joined", "code": "ABCD2345", "rev": 1,
        "view": { "id": "r", "title": "Dune", "code": "ABCD2345",
            "members": [
                { "id": "h", "name": "Sam", "host": true, "here": true, "has": "own", "device": "pc" },
                { "id": "g", "name": "Ada", "host": false, "here": true, "has": "own", "device": "phone" }
            ],
            "playback": { "media": { "kind": "movie", "title": "Dune" }, "playing": room_playing, "atMs": 0, "hostMs": 0, "seq": 2, "by": "h", "what": "played" },
            "hostOnly": false, "sharing": { "on": false, "upBps": 0, "fits": true }, "seq": 2 }
    })).unwrap();
    crate::rooms::adopt(s, snap);
    crate::rooms::clear_sent();
}

fn small_guest_view(s: &State, cx: &mut Cx<State>) -> El {
    let (w, h) = cx.window_size();
    match &s.play { Some(p) => super::small::player(s, p, w, h), None => el().key("none") }
}

/// Pausing through the shortcut, another device's remote, the remote's media commands or the small player's button
/// tells an open room, as the full player's own button does.
#[test]
fn a_pause_from_every_other_control_tells_the_room() {
    let told = |rt: &Runtime<State>| crate::rooms::sent_log().iter().any(|(p, _)| p == "/api/room/play" || p == "/api/room/jump");
    let mut rt = runtime(guest_room_state);
    rt.update(|s, tx| {
        let ev = rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() };
        let _ = super::shortcuts::act(s, super::shortcuts::Do::Pause, 0, &ev, tx);
    });
    assert!(told(&rt), "the pause shortcut tells the room: {:?}", crate::rooms::sent_log());

    let mut rt = runtime(guest_room_state);
    rt.update(|s, tx| { s.devices.focused = true; crate::devices::receive(s, tx, serde_json::json!({ "type": "key", "key": 85 })); });
    assert!(told(&rt), "a remote's play/pause key tells the room: {:?}", crate::rooms::sent_log());

    let mut rt = runtime(guest_room_state);
    rt.update(|s, tx| crate::devices::receive(s, tx, serde_json::json!({ "type": "playPause" })));
    assert!(told(&rt), "a play/pause command from another device tells the room: {:?}", crate::rooms::sent_log());

    let app = App::new(AppSpec::without_init("t", (360.0, 240.0), small_guest_view));
    let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
    s.library = Some(Library::default());
    guest_room_state(&mut s);
    let mut rt = Runtime::new(s, small_guest_view, (360.0, 240.0), rune::Env::new(true, 1.0));
    frames(&mut rt, 10);
    let at = rt.presented("pause").expect("the small player's pause").0;
    rt.pointer_down(at[0] + at[2] / 2.0, at[1] + at[3] / 2.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(at[0] + at[2] / 2.0, at[1] + at[3] / 2.0);
    frames(&mut rt, 2);
    assert!(told(&rt), "the small player's pause tells the room: {:?}", crate::rooms::sent_log());
}

/// The phone's media controls pause a film and tell an open room too, as its notification and TV voice ask.
#[test]
fn a_pause_from_the_media_controls_tells_the_room() {
    let mut rt = runtime(guest_room_state);
    rt.update(|s, tx| crate::outside::media_button(s, tx, 1, 0));
    assert!(crate::rooms::sent_log().iter().any(|(p, _)| p == "/api/room/play" || p == "/api/room/jump"),
        "the media controls' pause tells the room: {:?}", crate::rooms::sent_log());
}

/// A media pause tells the room `playing:false` without waiting for the engine to publish the pause: its visible
/// state may still show the snapshot from before.
#[cfg(engine)]
#[test]
fn a_media_pause_tells_the_room_paused_when_the_engine_snapshot_lags() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use crate::backend::{self, Backend};
    use rune::NativeSurface;

    struct Lagging { surface: NativeSurface, playing: Arc<AtomicBool>, shown: std::sync::Mutex<bool>, at: f64 }
    impl Lagging {
        fn new(playing: Arc<AtomicBool>, at: f64) -> Lagging {
            Lagging { surface: NativeSurface::new(), playing, shown: std::sync::Mutex::new(true), at }
        }
    }
    impl Backend for Lagging {
        fn surface(&self) -> &NativeSurface { &self.surface }
        fn failed(&self) -> Option<String> { None }
        fn loading(&self) -> bool { false }
        fn ended(&self) -> bool { false }
        fn playing(&self) -> bool { *self.shown.lock().unwrap() }
        fn time(&self) -> f64 { self.at }
        fn duration(&self) -> f64 { 6000.0 }
        fn speed(&self) -> f64 { 1.0 }
        fn set_playing(&self, play: bool) { self.playing.store(play, Ordering::Relaxed); }
        fn seek(&self, _: f64) {}
        fn set_speed(&self, _: f64) {}
        fn set_volume(&self, _: f32) {}
        fn tracks(&self) -> Arc<[backend::Track]> { Vec::new().into() }
        fn audio_track(&self) -> i32 { -1 }
        fn select_audio(&self, _: i32) {}
        fn subtitle_track(&self) -> i32 { -1 }
        fn select_subtitle(&self, _: i32) {}
        fn subtitles(&self, _: f64) -> crate::subs::Subtitles { Default::default() }
        fn set_subtitles(&self, _: crate::subs::How) {}
        fn badge(&self) -> Option<String> { None }
        fn reading(&self) -> Option<backend::Reading> { None }
        fn facts(&self, _: f64) -> Vec<(&'static str, String)> { Vec::new() }
    }

    let playing = Arc::new(AtomicBool::new(true));
    let engine_playing = playing.clone();
    let mut rt = runtime(move |s| {
        crate::test_backend(Box::new(Lagging::new(engine_playing, 42.0)));
        guest_room_state(s);
    });
    crate::rooms::clear_sent();
    rt.update(|s, tx| crate::outside::media_button(s, tx, 1, 0));
    assert!(!playing.load(Ordering::Relaxed), "the media pause paused the engine");
    let log = crate::rooms::sent_log();
    let plays: Vec<_> = log.iter().filter(|(p, _)| p == "/api/room/play").collect();
    assert_eq!(plays.len(), 1, "the media pause tells the room it paused: {log:?}");
    let body: serde_json::Value = serde_json::from_str(&plays[0].1).expect("the room play body is JSON");
    assert_eq!(body["playing"], serde_json::Value::Bool(false), "the room is told the phone paused: {body}");
}

/// A media play tells a paused room `playing:true` even while the engine is still opening and its playing reads false.
#[cfg(engine)]
#[test]
fn a_media_play_tells_the_room_playing_while_the_engine_is_still_opening() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use crate::backend::{self, Backend};
    use rune::NativeSurface;

    /// Stands in for Exo while a film opens: no current-generation snapshot is live yet, so playing() stays false.
    struct Opening { surface: NativeSurface, asked: Arc<AtomicBool> }
    impl Backend for Opening {
        fn surface(&self) -> &NativeSurface { &self.surface }
        fn failed(&self) -> Option<String> { None }
        fn loading(&self) -> bool { true }
        fn ended(&self) -> bool { false }
        fn playing(&self) -> bool { false }
        fn time(&self) -> f64 { 42.0 }
        fn duration(&self) -> f64 { 6000.0 }
        fn speed(&self) -> f64 { 1.0 }
        fn set_playing(&self, play: bool) { self.asked.store(play, Ordering::Relaxed); }
        fn seek(&self, _: f64) {}
        fn set_speed(&self, _: f64) {}
        fn set_volume(&self, _: f32) {}
        fn tracks(&self) -> Arc<[backend::Track]> { Vec::new().into() }
        fn audio_track(&self) -> i32 { -1 }
        fn select_audio(&self, _: i32) {}
        fn subtitle_track(&self) -> i32 { -1 }
        fn select_subtitle(&self, _: i32) {}
        fn subtitles(&self, _: f64) -> crate::subs::Subtitles { Default::default() }
        fn set_subtitles(&self, _: crate::subs::How) {}
        fn badge(&self) -> Option<String> { None }
        fn reading(&self) -> Option<backend::Reading> { None }
        fn facts(&self, _: f64) -> Vec<(&'static str, String)> { Vec::new() }
    }

    let asked = Arc::new(AtomicBool::new(false));
    let engine_asked = asked.clone();
    let mut rt = runtime(move |s| {
        crate::test_backend(Box::new(Opening { surface: NativeSurface::new(), asked: engine_asked }));
        guest_room_state_playing(s, false);
    });
    crate::rooms::clear_sent();
    rt.update(|s, tx| crate::outside::media_button(s, tx, 0, 0));
    assert!(asked.load(Ordering::Relaxed), "the media play asked the engine to play");
    let log = crate::rooms::sent_log();
    let plays: Vec<_> = log.iter().filter(|(p, _)| p == "/api/room/play").collect();
    assert_eq!(plays.len(), 1, "the media play tells the paused room it is playing: {log:?}");
    let body: serde_json::Value = serde_json::from_str(&plays[0].1).expect("the room play body is JSON");
    assert_eq!(body["playing"], serde_json::Value::Bool(true), "the room is told the phone is playing: {body}");
}

/// Without an engine the media pause goes through the browser's player, which tells the room itself; the button must
/// not tell the room a second time.
#[cfg(not(engine))]
#[test]
fn a_media_button_pause_without_an_engine_tells_the_room_once() {
    let mut rt = runtime(guest_room_state);
    rt.update(|s, _| {
        if let Some(play) = &mut s.play {
            let player = rune::Player::url("about:blank");
            player.play();
            play.player = Some(player);
        }
    });
    assert!(rt.state.play.as_ref().unwrap().playing(), "the browser's player is playing");
    crate::rooms::clear_sent();
    rt.update(|s, tx| crate::outside::media_button(s, tx, 1, 0));
    assert!(!rt.state.play.as_ref().unwrap().playing(), "the media pause paused the browser's player");
    let plays: Vec<_> = crate::rooms::sent_log().into_iter().filter(|(path, _)| path == "/api/room/play").collect();
    assert_eq!(plays.len(), 1, "one pause is told to the room once: {:?}", crate::rooms::sent_log());
}
