//! Every line of the table is pressed as Windows sends it, where it holds, and what it does is looked at.

use super::*;
use crate::{Card, Home, Library, Playing, Shelf, Watching};
use rune::{KeyPlatform, Mods};
use std::cell::Cell;
use std::sync::Arc;

pub(in crate::ui) type Rt = rune::Runtime<State>;

pub(in crate::ui) fn frames(rt: &mut Rt, n: usize) { for _ in 0..n { rt.frame(1.0 / 60.0); } }
pub(in crate::ui) fn focused(rt: &Rt) -> String { rt.core().focused_key().unwrap_or_default().to_string() }

fn card(i: usize) -> Card { Card { key: format!("movie:{i}"), title: format!("Film {i}"), tmdb: Some(i as i64), year: Some(2000), ..Default::default() } }

fn going(i: usize, updated_at: i64) -> Watching {
    Watching { key: format!("w{i}"), card: card(i), name: format!("Film {i}"), identity: format!("tmdb:{i}"), updated_at, progress: 0.4,
        play: Some(Playing { media_key: format!("movie|w|{i}"), title: format!("Film {i}"), start: Some(60_000), ..Default::default() }), ..Default::default() }
}

/// Movies, with three rows of films. What was watched last is second in Continue watching.
pub(in crate::ui) fn runtime() -> Rt {
    #[cfg(linked)]
    crate::devices::pretend();
    let size = (1440.0, 900.0);
    let app = rune::App::new(rune::AppSpec::without_init("t", size, crate::ui::view));
    let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
    let shelf = |n: usize| Shelf { id: format!("s{n}"), title: format!("Shelf {n}"), items: (0..20).map(|i| card(n * 100 + i)).collect::<Vec<_>>().into(), ..Default::default() };
    s.homes[0] = Some(Home { shelves: (0..3).map(shelf).collect(), catalogue_ready: true, ..Default::default() });
    s.library = Some(Library::default());
    s.watching = vec![going(901, 10), going(902, 20)];
    s.dest = Dest::Movies;
    let mut rt = rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0));
    rt.hooks.on_key_capture = Some(crate::on_key);
    rt.hooks.on_key_up_capture = Some(crate::on_key_up);
    frames(&mut rt, 20);
    rt
}

/// A chord as Rune's keys.rs hands it over on Windows.
fn sent(chord: &Chord) -> KeyEvent {
    let ctrl = chord.has(ChordMod::Primary);
    let mut mods = Mods { ctrl, cmd: ctrl, alt: chord.has(ChordMod::Alt), shift: chord.has(ChordMod::Shift), ..Default::default() };
    let key = match chord.key() {
        ChordKey::Char(c) if ctrl => Key::Command(c),
        ChordKey::Char(c) => { mods.shift |= "?<>".contains(c); Key::Text(if chord.has(ChordMod::Shift) { c.to_ascii_uppercase() } else { c }.to_string()) }
        ChordKey::Enter => Key::Enter, ChordKey::Escape => Key::Escape, ChordKey::Home => Key::Home, ChordKey::End => Key::End,
        ChordKey::PageUp => Key::PageUp, ChordKey::PageDown => Key::PageDown,
        ChordKey::Left => Key::Left, ChordKey::Right => Key::Right, ChordKey::Up => Key::Up, ChordKey::Down => Key::Down,
        ChordKey::Function(n) => Key::Function(n), ChordKey::ContextMenu => Key::ContextMenu,
        ChordKey::BrowserBack => Key::BrowserBack, ChordKey::BrowserForward => Key::BrowserForward,
        key => panic!("say how {key:?} is sent"),
    };
    KeyEvent { key, mods }
}

fn hit(rt: &mut Rt, chord: &Chord) {
    let ev = sent(chord);
    rt.key(ev.clone());
    rt.key_up(ev);
    frames(rt, 12);
}
pub(in crate::ui) fn press(rt: &mut Rt, keys: &str) { hit(rt, &Chord::parse(keys).unwrap()); }

pub(in crate::ui) fn film(rt: &mut Rt) {
    let item = Playing { media_key: "movie|x|1".into(), title: "Pilot".into(), subtitle: Some("A show".into()), tmdb: Some(5), show: true, season: Some(1), episode: Some(1), ..Default::default() };
    let next = Playing { media_key: "movie|x|2".into(), episode: Some(2), ..item.clone() };
    rt.update(move |s, _| {
        s.play(item, vec![next]);
        let p = s.play.as_mut().unwrap();
        (p.duration, p.offset, p.volume, p.opened) = (1000.0, 300.0, 0.5, true);
    });
    frames(rt, 5);
}

pub(in crate::ui) fn live(rt: &mut Rt) {
    crate::HELD.set(Some((100.0, 400.0)));
    rt.update(|s, _| {
        live::watch_these(s, live::Offer { title: "A game".into(), ways: vec![("One".into(), vec!["p|1".into(), "p|2".into()])], ..Default::default() });
        let p = s.play.as_mut().unwrap();
        (p.offset, p.volume, p.opened) = (300.0, 0.5, true);
    });
    frames(rt, 5);
}

/// A film's engine, which only says what it was told.
pub(in crate::ui) struct Stand {
    pub speed: Cell<f64>,
    pub subtitle: Cell<i32>,
    /// What is up at every moment, what it was told of subtitles, and the shape of its picture.
    pub up: std::cell::RefCell<crate::subs::Subtitles>,
    pub how: Cell<crate::subs::How>,
    pub aspect: Cell<Option<f32>>,
}
impl Backend for Stand {
    fn speed(&self) -> f64 { self.speed.get() }
    fn set_speed(&self, speed: f64) { self.speed.set(speed) }
    fn tracks(&self) -> Arc<[Track]> {
        let t = |index, kind, label: &str, english, forced| Track { index, kind, label: label.into(), english, forced, picture: index == 5, readable: index != 6 };
        vec![t(1, 1, "English", true, false), t(6, 2, "English", true, false), t(2, 2, "French", false, false), t(3, 2, "Forced", true, true), t(4, 2, "English", true, false), t(5, 2, "German", false, false)].into()
    }
    fn subtitle_track(&self) -> i32 { self.subtitle.get() }
    fn select_subtitle(&self, index: i32) { self.subtitle.set(index) }
    fn subtitles(&self, _: f64) -> crate::subs::Subtitles { self.up.borrow().clone() }
    fn set_subtitles(&self, how: crate::subs::How) { self.how.set(how) }
    fn frame_aspect(&self) -> Option<f32> { self.aspect.get() }
}
pub(in crate::ui) fn engine() -> &'static Stand {
    let stand: &'static Stand = Box::leak(Box::new(Stand { speed: Cell::new(1.0), subtitle: Cell::new(-1), up: Default::default(), how: Default::default(), aspect: Cell::new(None) }));
    stand_in::VIDEO.set(Some(stand));
    stand
}

/// Presses `chord` where it holds and says what's wrong with what it did.
fn check(what: Do, at: Place, chord: &Chord, nth: usize) {
    let engine = engine();
    let mut rt = runtime();
    let rt = &mut rt;
    match at { Place::Film => film(rt), Place::Live => live(rt), _ => {} }
    let why = format!("{what:?} by {chord} on {at:?}");
    let time = |rt: &Rt| rt.state.play.as_ref().unwrap().offset;
    let play = |rt: &Rt| rt.state.play.as_ref().map(|p| p.item.media_key.clone()).unwrap_or_default();
    // Opens something, and closes it again.
    let mut toggles = |rt: &mut Rt, open: &dyn Fn(&State) -> bool| {
        hit(rt, chord);
        assert!(open(&rt.state), "{why}: opens");
        hit(rt, chord);
        assert!(!open(&rt.state), "{why}: closes");
    };
    let on_card = |rt: &mut Rt, key: &'static str| { rt.update(move |_, tx| tx.focus(key, true)); frames(rt, 10); assert_eq!(focused(rt), key); };
    match what {
        Do::Page(d) => { hit(rt, chord); assert_eq!((rt.state.dest, focused(rt).as_str()), (d, ""), "{why}"); }
        Do::Search => { hit(rt, chord); assert_eq!((focused(rt).as_str(), rt.state.query.text.as_str()), ("search", ""), "{why}"); }
        Do::Guide => { hit(rt, chord); assert_eq!((rt.state.dest, rt.state.live.route().as_str()), (Dest::Live, "guide"), "{why}"); }
        Do::Resume => { hit(rt, chord); assert_eq!(play(rt), "movie|w|902", "{why}: the one watched last"); }
        // Only an app with other devices has them (`linked` in build.rs), and there its line is.
        #[cfg(linked)]
        Do::Devices => toggles(rt, &|s| s.devices.open),
        #[cfg(not(linked))]
        Do::Devices => unreachable!(),
        Do::Downloads => toggles(rt, &|s| s.downloads_open),
        Do::Account => toggles(rt, &|s| s.account_open),
        Do::List => toggles(rt, &|s| s.keys.list),
        Do::Back | Do::Forward | Do::Close => {
            rt.update(|s, tx| s.open_card(card(7), tx));
            frames(rt, 5);
            if what != Do::Forward { hit(rt, chord); } else { press(rt, "alt+left"); }
            assert!(rt.state.open.is_empty(), "{why}: the title is closed");
            if what == Do::Forward { hit(rt, chord); assert_eq!(rt.state.open.last().map(|o| o.card.key.as_str()), Some("movie:7"), "{why}: and open again"); }
        }
        Do::Arrows => {
            rt.update(|s, _| s.watching.clear());
            frames(rt, 30);
            hit(rt, chord);
            assert_eq!(focused(rt), "s0-0", "{why}: the first poster");
            press(rt, "right");
            assert_eq!(focused(rt), "s0-1", "{why}: and on from there");
            press(rt, "down");
            assert!(focused(rt).starts_with("s1-"), "{why}: the next row, not {}", focused(rt));
        }
        Do::Open => { on_card(rt, "s0-1"); hit(rt, chord); assert_eq!(rt.state.open.last().map(|o| o.card.key.as_str()), Some("movie:1"), "{why}"); }
        Do::Play => {
            rt.update(|s, _| s.watching.push(going(1, 5)));
            on_card(rt, "s0-1");
            hit(rt, chord);
            assert_eq!(play(rt), "movie|w|1", "{why}: where it was left");
        }
        Do::Watchlist => { on_card(rt, "s0-1"); rt.key(sent(chord));
            rt.frame(1.0 / 60.0);
            // There's no core here to say yes.
            assert!(rt.state.watchlist_pending || rt.state.watchlist_note.is_some(), "{why}");
        }
        Do::Sources => {
            on_card(rt, "s0-1");
            hit(rt, chord);
            assert!(rt.state.open.last().is_some_and(|o| o.card.key == "movie:1" && o.sources.is_some()), "{why}");
        }
        Do::Options => { on_card(rt, "s0-1"); hit(rt, chord); assert_eq!(rt.state.tv_context.as_ref().map(|c| c.trigger.as_str()), Some("s0-1"), "{why}"); }
        Do::Results => {
            press(rt, "mod+f");
            for c in ["f", "i", "l", "m"] { press(rt, c); }
            // As `poll_search` leaves it while core looks.
            let polled = |rt: &mut Rt| { rt.update(|s, tx| { let now = s.clock; poll(s, now, tx); }); frames(rt, 20); };
            rt.update(|s, _| { s.searched = "film".into(); s.search_whole = false; s.results = Some(vec![card(8)]); });
            polled(rt);
            hit(rt, chord);
            polled(rt);
            assert_eq!(focused(rt), "search", "{why}: nothing is found yet");
            rt.update(|s, _| { s.search_whole = true; s.results = Some(vec![card(3), card(4)]); s.bump_listing_rev(); });
            polled(rt);
            assert_eq!(focused(rt), "search-0-movie:3", "{why}: there as soon as it is");
        }
        Do::Pause => {
            rt.update(|s, _| s.play.as_mut().unwrap().error = Some("Gone".into()));
            rt.key(sent(chord));
            rt.frame(1.0 / 60.0);
            assert!(rt.state.play.as_ref().unwrap().retry_requested, "{why}: play, where there's no film, is to try again");
        }
        Do::Seek(by) => { hit(rt, chord); assert!((time(rt) - (300.0 + by as f64)).abs() < 1.0, "{why}: {}", time(rt)); }
        Do::Tenth => { hit(rt, chord); assert_eq!(time(rt), if nth > 9 { 0.0 } else { nth as f64 * 100.0 }, "{why}"); }
        Do::Volume(by) => { hit(rt, chord); assert!((rt.state.play.as_ref().unwrap().volume - (0.5 + by as f32 * 0.05)).abs() < 0.001, "{why}"); }
        Do::Mute => { hit(rt, chord); assert!(rt.state.play.as_ref().unwrap().muted, "{why}"); }
        Do::FullScreen => toggles(rt, &|s| s.fullscreen),
        Do::Small => {
            toggles(rt, &|s| s.small);
            // What it has no room for opens in the full window, never out of sight.
            hit(rt, chord);
            press(rt, "?");
            assert!(!rt.state.small && rt.state.keys.list, "{why}: the list is in the full window");
        }
        Do::Fill => toggles(rt, &|s| s.play.as_ref().unwrap().fill),
        Do::Subtitles => {
            hit(rt, chord);
            assert_eq!(engine.subtitle.get(), 4, "{why}: English, and not the forced ones");
            assert_eq!(rt.state.play.as_ref().unwrap().note.as_ref().map(|n| n.0.as_str()), Some("Subtitles: English"));
            hit(rt, chord);
            assert_eq!(engine.subtitle.get(), -1, "{why}");
            engine.subtitle.set(2);
            hit(rt, chord);
            hit(rt, chord);
            assert_eq!(engine.subtitle.get(), 2, "{why}: the ones that were on");
        }
        Do::Tracks => toggles(rt, &|s| s.play.as_ref().unwrap().player_menu == Some(PlayerMenu::Tracks)),
        Do::Timing => {
            hit(rt, chord);
            assert_eq!(rt.state.prefs.subtitle_timing.len(), 0, "{why}: with none on there's nothing to move");
            engine.subtitle.set(4);
            hit(rt, chord);
            hit(rt, chord);
            let to = if nth == 1 { 200 } else { -200 };
            assert_eq!((rt.state.subtitle_timing(rt.state.play.as_ref().unwrap()), engine.how.get().later_ms), (to, to), "{why}");
        }
        Do::Letters => {
            engine.subtitle.set(4);
            hit(rt, chord);
            assert_eq!(rt.state.prefs.subtitle_size, if nth == 1 { 2 } else { 0 }, "{why}");
        }
        Do::Speed(by) => {
            hit(rt, chord);
            assert_eq!(engine.speed.get(), 1.0 + by as f64 * 0.25, "{why}");
            for _ in 0..9 { hit(rt, chord); }
            assert_eq!(engine.speed.get(), if by > 0 { 2.0 } else { 0.5 }, "{why}: no further");
        }
        Do::Next => { hit(rt, chord); assert_eq!(play(rt), "movie|x|2", "{why}"); hit(rt, chord); assert_eq!(play(rt), "movie|x|2", "{why}: the last one goes on"); }
        Do::Skip => {
            rt.update(|s, _| s.play.as_mut().unwrap().item.intro = Some([290.0, 350.0]));
            hit(rt, chord);
            assert_eq!(time(rt), 350.0, "{why}");
        }
        Do::Episodes => toggles(rt, &|s| s.player_episodes),
        Do::Copies => toggles(rt, &|s| s.player_sources),
        // Without an engine its panel doesn't show, so it can't be seen closing here.
        Do::Info => { hit(rt, chord); assert!(rt.state.play.as_ref().unwrap().stats_open, "{why}"); }
        Do::OnNow | Do::Streams => {
            hit(rt, chord);
            assert!(rt.state.play.as_ref().unwrap().streams_open, "{why}: opens");
            assert_eq!(live::on_now_open(&rt.state), what == Do::OnNow, "{why}: the right one");
            hit(rt, chord);
            assert!(!rt.state.play.as_ref().unwrap().streams_open, "{why}: closes");
        }
        Do::GoLive => {
            hit(rt, chord);
            assert_eq!(time(rt), 400.0, "{why}: the newest there is");
        }
        Do::Out => { hit(rt, chord); assert!(rt.state.play.is_none(), "{why}"); }
        Do::Leave => {
            press(rt, "f");
            hit(rt, chord);
            assert!(!rt.state.fullscreen && rt.state.play.is_some(), "{why}: out of full screen");
            hit(rt, chord);
            assert!(rt.state.play.is_none(), "{why}: and out of the player");
        }
    }
    crate::HELD.set(None);
    stand_in::VIDEO.set(None);
}

#[test]
fn every_shortcut_does_what_it_says() {
    let _lock = crate::i18n::lock_locale();
    if !on_computer() { return; }
    let mut all = vec![];
    for (k, keys) in TABLE.iter() {
        assert!(!keys.chords().is_empty() && !k.holds.is_empty(), "{:?} can't be pressed", k.does);
        for at in k.holds { for (nth, chord) in keys.chords().iter().enumerate() { all.push((k.does, *at, *chord, nth)); } }
    }
    // Each in an app of its own, which takes a while one after another.
    let share = all.len().div_ceil(8);
    std::thread::scope(|scope| for some in all.chunks(share) { scope.spawn(move || for (what, at, chord, nth) in some { check(*what, *at, chord, *nth); }); });
}

/// Which of two shortcuts a key is never depends on their order, whatever the computer; and the list has them all.
#[test]
fn no_two_hold_in_one_place_and_the_list_shows_them_all() {
    let _lock = crate::i18n::lock_locale();
    let holds = |k: &Shortcut, chord: &Chord, at: Place| k.holds.contains(&at) || at == Place::Search && k.holds.contains(&Place::Page) && !types(chord);
    for platform in [KeyPlatform::Windows, KeyPlatform::Mac] {
        for at in [Place::Page, Place::Search, Place::Film, Place::Live] {
            let all: Vec<_> = TABLE.iter().flat_map(|(k, keys)| keys.chords().iter().map(move |c| (*k, c))).filter(|(k, c)| holds(k, c, at)).collect();
            for (i, (a, x)) in all.iter().enumerate() {
                for (b, y) in &all[i + 1..] {
                    assert!(!x.same_keys(y, platform), "{x} is both {:?} and {:?} on {at:?}", a.does, b.does);
                    assert!(!y.matches_on(&sent(x), KeyPlatform::Windows), "{x} is taken for {y} on {at:?}");
                }
            }
        }
    }
    if !on_computer() { return; }
    let mut rt = runtime();
    press(&mut rt, "?");
    // All of it is in sight in the window the app opens with, and no name is cut short.
    let panel = rt.presented("shortcuts").expect("the list").0;
    let foot = rt.elements().iter().filter(|e| e.path.contains("shortcuts/") && e.text.is_some()).map(|e| e.rect[1] + e.rect[3]).fold(0.0, f32::max);
    assert!(panel[1] >= 0.0 && foot <= panel[1] + panel[3], "it ends at {foot}, in {panel:?}");
    for e in rt.elements().iter().filter(|e| e.path.contains("shortcuts-shade")) {
        let Some(text) = &e.text else { continue };
        assert_eq!(rt.element_details(&e.path).expect("what it shows").displayed_text(), Some(text.as_str()), "cut short");
    }
    let said: String = rt.elements().iter().filter(|e| e.path.contains("shortcuts-shade")).filter_map(|e| e.text.clone()).collect::<Vec<_>>().join("\n");
    for (k, _) in TABLE.iter() {
        // One that is there twice has its name once, with the keys of both.
        assert!(said.contains(k.name) || GROUPS.iter().any(|(_, all)| all.iter().any(|x| x.does == k.does && said.contains(x.name))), "{:?} isn't in the list", k.does);
        for keys in keys_shown(k) { assert!(said.lines().any(|l| l == keys), "{keys} isn't in the list"); }
    }
}

/// The arrows go on from what the pointer is over, or from the first card in sight, whatever was clicked in the sidebar.
#[test]
fn the_arrows_begin_where_someone_looks() {
    if !on_computer() { return; }
    let at = |rt: &Rt, key: &str| rt.presented(key).unwrap_or_else(|| panic!("{key} isn't there")).0;
    let mut rt = runtime();
    press(&mut rt, "down");
    assert!(focused(&rt).starts_with("watching-") && focused(&rt).ends_with("-poster"), "Continue watching is first: {}", focused(&rt));
    // A line of the sidebar that was clicked isn't where the arrows begin.
    let mut rt = runtime();
    let r = at(&rt, "nav-1");
    rt.pointer_move(r[0] + 20.0, r[1] + 10.0);
    rt.pointer_down(r[0] + 20.0, r[1] + 10.0);
    rt.pointer_up(r[0] + 20.0, r[1] + 10.0);
    frames(&mut rt, 10);
    press(&mut rt, "down");
    assert!(focused(&rt).starts_with("watching-"), "not {}", focused(&rt));
    // From the one under the pointer, down.
    let mut rt = runtime();
    rt.update(|s, _| s.watching.clear());
    frames(&mut rt, 30);
    let r = at(&rt, "s0-2");
    rt.pointer_move(r[0] + 40.0, r[1] + 60.0);
    frames(&mut rt, 10);
    press(&mut rt, "down");
    assert!(focused(&rt).starts_with("s1-"), "the row under it, not {}", focused(&rt));
}

/// W, S, O and Enter are for the poster under the pointer when nothing has the keyboard, and on a title's page for the title.
#[test]
fn the_card_under_the_pointer_is_the_one_meant() {
    if !on_computer() { return; }
    let over = |rt: &mut Rt| {
        let r = rt.presented("s0-2").expect("the third poster").0;
        rt.pointer_move(r[0] + 40.0, r[1] + 60.0);
        frames(rt, 40);
    };
    let mut rt = runtime();
    over(&mut rt);
    press(&mut rt, "o");
    assert_eq!(rt.state.tv_context.as_ref().map(|c| c.title.as_str()), Some("Film 2"));
    press(&mut rt, "escape");
    assert!(rt.state.tv_context.is_none());
    rt.pointer_move(5.0, 5.0);
    let mut rt = runtime();
    over(&mut rt);
    press(&mut rt, "enter");
    assert_eq!(rt.state.open.last().map(|o| o.card.key.as_str()), Some("movie:2"));
    press(&mut rt, "s");
    assert!(rt.state.open.len() == 1, "no other title is opened from its page");
    // Playing something needs its page: that is asked for, and it plays when it comes.
    let mut rt = runtime();
    over(&mut rt);
    press(&mut rt, "p");
    assert!(rt.state.play.is_none() && rt.state.open.last().is_some_and(|o| o.card.key == "movie:2"));
    let page: TitlePage = serde_json::from_value(serde_json::json!({ "copies": [{ "mediaKey": "movie|p|2" }] })).unwrap();
    rt.update(move |s, _| s.open.last_mut().unwrap().page = Some(page));
    rt.update(|s, tx| { let now = s.clock; poll(s, now, tx); });
    assert_eq!(rt.state.play.as_ref().map(|p| p.item.media_key.as_str()), Some("movie|p|2"));
}

/// Letters are typed in a text field, and nothing gets past a list that's open.
#[test]
fn typing_and_open_lists_keep_their_keys() {
    if !on_computer() { return; }
    let mut rt = runtime();
    press(&mut rt, "/");
    for c in ["g", "w", "p", "?", "/", "o"] { press(&mut rt, c); }
    assert_eq!(rt.state.query.text, "gwp?/o", "every letter is typed, the slash that opened it isn't");
    assert!(!rt.state.keys.list && rt.state.dest == Dest::Movies);
    press(&mut rt, "mod+/");
    assert!(rt.state.keys.list, "one with Ctrl works from there");
    for c in ["g", "mod+1", "mod+j", "w"] { press(&mut rt, c); }
    assert!(rt.state.keys.list && rt.state.dest == Dest::Movies && !rt.state.downloads_open, "the list has the keys");
    press(&mut rt, "escape");
    assert!(!rt.state.keys.list);
    let mut rt = runtime();
    film(&mut rt);
    press(&mut rt, "?");
    press(&mut rt, "j");
    press(&mut rt, "n");
    assert!(rt.state.keys.list && rt.state.play.as_ref().unwrap().item.media_key == "movie|x|1", "over a film too");
    press(&mut rt, "escape");
    assert!(!rt.state.keys.list && rt.state.play.is_some(), "and closing it stays in the film");
    for c in ["mod+1", "mod+r", "g", "w"] { press(&mut rt, c); }
    assert!(rt.state.play.is_some() && rt.state.dest == Dest::Movies, "a page's keys do nothing over a film");
}

/// Back closes what's open, then goes to the page before with the title it was on; Forward undoes it, until something else
/// is gone to. The mouse's two buttons are the same.
#[test]
fn back_and_forward_go_through_the_pages() {
    if !on_computer() { return; }
    let title = |rt: &Rt| rt.state.open.last().map(|o| o.card.key.clone());
    let mouse = |rt: &mut Rt, button| { rt.button_down(700.0, 500.0, button); rt.button_up(700.0, 500.0, button); frames(rt, 10); };
    let mut rt = runtime();
    rt.update(|s, tx| s.open_card(card(7), tx));
    frames(&mut rt, 5);
    press(&mut rt, "mod+1");
    assert_eq!((rt.state.dest, title(&rt)), (Dest::Home, None));
    press(&mut rt, "alt+left");
    assert_eq!((rt.state.dest, title(&rt).as_deref()), (Dest::Movies, Some("movie:7")), "the title is open again");
    press(&mut rt, "alt+left");
    assert_eq!((rt.state.dest, title(&rt)), (Dest::Movies, None));
    press(&mut rt, "alt+left");
    assert_eq!(rt.state.dest, Dest::Movies, "that is where it began");
    press(&mut rt, "alt+right");
    assert_eq!(title(&rt).as_deref(), Some("movie:7"));
    press(&mut rt, "alt+right");
    assert_eq!((rt.state.dest, title(&rt)), (Dest::Home, None));
    mouse(&mut rt, rune::PointerButton::Back);
    assert_eq!((rt.state.dest, title(&rt).as_deref()), (Dest::Movies, Some("movie:7")), "the mouse's Back");
    mouse(&mut rt, rune::PointerButton::Forward);
    assert_eq!(rt.state.dest, Dest::Home, "the mouse's Forward");
    press(&mut rt, "alt+left");
    press(&mut rt, "mod+3");
    press(&mut rt, "alt+right");
    assert_eq!(rt.state.dest, Dest::Shows, "nothing is ahead of a page just gone to");
    // A search is come back to as well.
    rt.update(|s, _| s.query = TextEdit::new("dune"));
    frames(&mut rt, 3);
    press(&mut rt, "alt+left");
    assert_eq!((rt.state.query.text.as_str(), rt.state.dest), ("", Dest::Shows));
    press(&mut rt, "alt+right");
    assert_eq!(rt.state.query.text, "dune");
    // Over a film the mouse's Back leaves it, and over an open list it closes that.
    film(&mut rt);
    press(&mut rt, "?");
    mouse(&mut rt, rune::PointerButton::Back);
    assert!(!rt.state.keys.list, "the list closes");
    assert!(rt.state.play.is_some(), "and nothing else");
    mouse(&mut rt, rune::PointerButton::Back);
    assert!(rt.state.play.is_none());
}

/// Held down, a shortcut is done once, and what is to go on goes on. A phone and a TV have only the pages and the search.
#[test]
fn a_held_key_and_the_other_layouts() {
    if on_computer() {
        let mut rt = runtime();
        for _ in 0..3 { rt.key(sent(&Chord::parse("mod+j").unwrap())); rt.frame(1.0 / 60.0); }
        assert!(rt.state.downloads_open, "not opened and closed while it's held");
        let mut rt = runtime();
        film(&mut rt);
        for _ in 0..3 { rt.key(sent(&Chord::parse("l").unwrap())); rt.frame(1.0 / 60.0); }
        assert!((rt.state.play.as_ref().unwrap().offset - 330.0).abs() < 1.0);
        return;
    }
    let mut rt = runtime();
    for keys in ["g", "w", "p", "?", "mod+j", "mod+/", "mod+r"] { press(&mut rt, keys); }
    assert!(!rt.state.keys.list && !rt.state.downloads_open && rt.state.play.is_none() && rt.state.dest == Dest::Movies);
    press(&mut rt, "mod+3");
    assert_eq!(rt.state.dest, Dest::Shows);
    press(&mut rt, "mod+,");
    assert_eq!(rt.state.dest, Dest::Settings);
}

/// A title's page can be up before all that can be played is known: P waits for that, or it could play another copy.
#[test]
fn play_waits_until_a_titles_files_are_known() {
    if !on_computer() { return; }
    let mut rt = runtime();
    rt.update(|s, tx| s.open_card(card(7), tx));
    let copy = crate::model::Copy { media_key: "movie|made|7".into(), ..Default::default() };
    let page = |coming: &[&str]| crate::model::TitlePage { copies: vec![copy.clone()], coming: coming.iter().map(|c| c.to_string()).collect(), ..Default::default() };
    rt.state.open[0].page = Some(page(&["files"]));
    assert!(!play_open_title(&mut rt.state) && rt.state.play.is_none());
    title_sources(&mut rt.state);
    assert!(rt.state.open[0].sources.is_none());
    rt.state.open[0].page = Some(page(&["details"]));
    assert!(play_open_title(&mut rt.state) && rt.state.play.is_some());
}
