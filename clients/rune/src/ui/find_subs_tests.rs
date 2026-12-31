//! "Find more subtitles" on whatever screen the run is for, over the stand-in engine of the shortcuts' tests. Nothing here
//! asks core, let alone OpenSubtitles: what it would have answered is put in place.
use super::*;
use super::super::shortcuts::tests::{Rt, engine, film, focused, frames, press, runtime};

fn has(rt: &Rt, key: &str) -> bool { rt.elements().iter().any(|e| e.path.split('/').any(|k| k == key)) }
fn says(rt: &Rt, words: &str) -> bool { rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains(words))) }
fn status(on: bool) -> Option<Status> { Some(Status { available: true, on, languages: vec!["en".into()], ..Default::default() }) }
fn meta(file: i64) -> Meta { Meta { file, language: "en".into(), name: format!("Pilot.1080p.{file}"), ..Default::default() } }
fn track(file: i64, words: &str) -> Track {
    Track::of(&serde_json::json!({ "meta": meta(file), "cues": [[0.0, 2000.0, format!("0,0,Default,,0,0,0,,{words}")]] })).unwrap()
}

/// A film that plays, and core's answer that there is nothing here for it.
fn playing(rt: &mut Rt, on: bool) {
    film(rt);
    rt.update(move |s, _| {
        s.found_service.status = status(on);
        let p = s.play.as_mut().unwrap();
        p.found = Found { of: p.item.media_key.clone(), ..Default::default() };
    });
    frames(rt, 5);
}
fn open(rt: &mut Rt) { rt.update(|s, tx| open_panel(s, tx)); frames(rt, 12); rt.update(|_, tx| tx.focus(TOP, true)); frames(rt, 5); }

#[test]
fn one_from_outside_is_drawn_in_place_of_the_films_own() {
    let engine = engine();
    engine.subtitle.set(4);
    let mut rt = runtime();
    let rt = &mut rt;
    playing(rt, true);
    rt.update(|s, tx| { s.time_subtitles(Some(500), tx); s.show_found_subtitles(track(7, "From outside")); });
    frames(rt, 10);
    assert_eq!(engine.subtitle.get(), -1, "the engine's are off");
    assert!(says(rt, "From outside"));
    let timing = |rt: &Rt| rt.state.subtitle_timing(rt.state.play.as_ref().unwrap());
    assert_eq!(timing(rt), 0, "the film's own were late, not these");
    rt.update(|s, tx| s.time_subtitles(Some(-100), tx));
    assert_eq!(timing(rt), -100);
    // An engine that chooses its own once it has the film is put right.
    engine.subtitle.set(4);
    rt.update(|s, _| s.tend_found_subtitles());
    assert_eq!(engine.subtitle.get(), -1);
    rt.update(|s, tx| { s.drop_found_subtitles(false); tx.instant(); });
    engine.subtitle.set(4);
    frames(rt, 5);
    assert!(!says(rt, "From outside"));
    assert_eq!(timing(rt), 500);
}

#[test]
fn the_next_copy_begins_without_them() {
    engine();
    let mut rt = runtime();
    let rt = &mut rt;
    playing(rt, true);
    rt.update(|s, tx| { s.show_found_subtitles(track(7, "From outside")); s.next(tx); });
    frames(rt, 40);
    rt.update(|s, _| s.tend_found_subtitles());
    let p = rt.state.play.as_ref().unwrap();
    assert_eq!((p.found.of.as_str(), p.found.on.is_none(), p.found.have.len()), ("movie|x|2", true, 0));
}

#[test]
fn c_turns_them_off_and_on_again() {
    // A computer's key: a phone and a TV have none.
    if !desktop_layout() { return; }
    let engine = engine();
    let mut rt = runtime();
    let rt = &mut rt;
    playing(rt, true);
    rt.update(|s, _| s.show_found_subtitles(track(7, "From outside")));
    let note = |rt: &Rt| rt.state.play.as_ref().unwrap().note.as_ref().map(|n| n.0.clone()).unwrap_or_default();
    let on = |rt: &Rt| rt.state.play.as_ref().unwrap().found.on.is_some();
    press(rt, "c");
    assert_eq!((on(rt), note(rt).as_str()), (false, "Subtitles off"));
    press(rt, "c");
    assert_eq!((on(rt), note(rt).as_str(), engine.subtitle.get()), (true, "Subtitles: English", -1));
    // The film's own chosen instead: C is about those.
    rt.update(|s, _| s.drop_found_subtitles(false));
    press(rt, "c");
    assert_eq!((on(rt), engine.subtitle.get()), (false, 4));
}

/// Every control of it, with the arrows alone, and what it says of each.
#[test]
fn a_remote_reaches_all_of_the_panel() {
    engine();
    let mut rt = runtime();
    let rt = &mut rt;
    playing(rt, true);
    let found = vec![Meta { exact: true, ..meta(1) }, Meta { hearing: true, ..meta(2) }, Meta { made: "machine".into(), ..meta(3) }];
    rt.update(move |s, _| s.play.as_mut().unwrap().found.rows = Some(found));
    open(rt);
    assert_eq!(focused(rt), TOP);
    for words in [credit_words(), "Made for this file", "For the hard of hearing", "Machine translated"] { assert!(says(rt, words), "{words}"); }
    for file in 1..=3 { press(rt, "down"); assert_eq!(focused(rt), format!("found-{file}")); }
    press(rt, "enter");
    // Nobody answers here, and how soon that shows is chance.
    let f = &rt.state.play.as_ref().unwrap().found;
    assert!(f.getting == Some(3) || f.trouble.is_some());
    // The languages, in the same place.
    for _ in 0..3 { press(rt, "up"); }
    assert_eq!(focused(rt), TOP);
    press(rt, "enter");
    assert!(has(rt, "language-fr") && says(rt, "Done"));
    press(rt, "down");
    assert_eq!(focused(rt), "language-af");
    press(rt, "enter");
    assert_eq!(rt.state.play.as_ref().unwrap().found.choosing.as_deref(), Some(&["en".to_string(), "af".into()][..]));
    press(rt, "escape");
    assert!(rt.state.play.as_ref().is_some_and(|p| p.player_menu.is_none()), "Back closes the panel and not the film");
}

#[test]
fn what_went_wrong_is_said() {
    engine();
    let mut rt = runtime();
    let rt = &mut rt;
    playing(rt, true);
    rt.update(|s, _| { let f = &mut s.play.as_mut().unwrap().found; (f.rows, f.trouble) = (Some(vec![]), None); });
    open(rt);
    assert!(says(rt, "There are none in this language"));
    rt.update(|s, _| { let f = &mut s.play.as_mut().unwrap().found; f.rows = None; f.trouble = Some(("limit-sign-in".into(), "Today’s free downloads are used up.".into())); });
    frames(rt, 5);
    assert!(says(rt, "Today’s free downloads are used up.") && says(rt, "Settings, Playback"));
    press(rt, "down");
    assert_eq!(focused(rt), "find-subtitles-again");
}

#[test]
fn it_says_what_is_told_before_it_is_on_and_is_nowhere_without_a_key() {
    engine();
    let mut rt = runtime();
    let rt = &mut rt;
    playing(rt, false);
    open(rt);
    assert!(says(rt, told_words()) && says(rt, "Turn on") && !says(rt, "Looking…"));
    assert!(!rt.state.play.as_ref().unwrap().found.looking, "nothing is asked while it's off");
    let listed = |rt: &Rt| rows(&rt.state, rt.state.play.as_ref().unwrap()).len();
    assert_eq!(listed(rt), 1);
    rt.update(|s, _| { s.play.as_mut().unwrap().found.have = vec![meta(1)]; s.found_service.status = Some(Status::default()); });
    frames(rt, 60);
    assert!(!has(rt, "find-subtitles-panel"));
    assert_eq!(listed(rt), 1, "what is here already still is");
}

/// The Subtitles menu's own row and the note when found subtitles are turned off both follow the catalogue.
#[test]
fn the_subtitles_menu_and_its_off_note_speak_the_chosen_language() {
    let _lock = crate::i18n::lock_locale();
    let _rune = rune::labels::test_lock();
    let _restore = crate::i18n::install(crate::i18n::LanguagePref::En);
    crate::i18n::install(crate::i18n::LanguagePref::Fr);
    super::wire::take();
    reset_offers();
    let mut s = addon_state();
    s.found_service.status = status(true);
    let mut rt = rune::Runtime::new(s, addon_view, (900.0, 700.0), rune::Env::new(true, 1.0));
    frames(&mut rt, 2);
    let row = crate::t!("Find more subtitles");
    assert_ne!(row, "Find more subtitles", "the catalogue is French");
    assert!(says(&rt, row), "the menu row is in French");
    assert!(!says(&rt, "Find more subtitles"), "the menu row kept its English words");
    let mut s = addon_state();
    s.play.as_mut().unwrap().found.on = Some(Arc::new(track(7, "From outside")));
    let off = crate::t!("Subtitles off");
    assert_ne!(off, "Subtitles off", "the note has a French translation");
    assert_eq!(s.flip_found_subtitles().as_deref(), Some(off));
    crate::i18n::install(crate::i18n::LanguagePref::En);
}

#[test]
fn settings_have_the_switch_and_the_login() {
    let mut rt = runtime();
    let rt = &mut rt;
    rt.update(|s, tx| { s.select(Dest::Settings, tx); s.settings_page = Some(super::super::settings::Page::Playback); });
    frames(rt, 20);
    assert!(!has(rt, "toggle-found-subtitles"), "not in a build without the key");
    rt.update(|s, _| s.found_service.status = status(false));
    frames(rt, 10);
    assert!(has(rt, "toggle-found-subtitles") && says(rt, told_words()) && says(rt, credit_words()) && !has(rt, "open-subtitles-account"));
    rt.update(|s, _| { s.found_service.status = status(true); s.settings_form = Some("subtitles-account"); });
    frames(rt, 10);
    assert!(has(rt, "opensubtitles-user") && has(rt, "opensubtitles-password") && has(rt, "subtitles-sign-in"));
    rt.update(|s, _| s.found_service.status = Some(Status { username: "sam".into(), left: Some(18), ..status(true).unwrap() }));
    frames(rt, 10);
    assert!(says(rt, "sam · 18 downloads left today") && has(rt, "subtitles-sign-out") && !has(rt, "opensubtitles-password"));
}

fn addon_view(s: &State, _: &mut rune::Cx<State>) -> rune::El {
    match s.play.as_ref() {
        Some(p) if p.player_menu == Some(PlayerMenu::Tracks) => rune::col().w_full().children(super::rows(s, p)),
        _ => rune::el(),
    }
}

/// A film ready to play, with its Subtitles menu open, and the next episode queued.
fn addon_state() -> State {
    let size = (900.0, 700.0);
    let app = rune::App::new(rune::AppSpec::without_init("t", size, crate::ui::view));
    let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
    let item = crate::Playing { media_key: "movie|x|1".into(), title: "Pilot".into(), tmdb: Some(5), ..Default::default() };
    let next = crate::Playing { media_key: "movie|x|2".into(), title: "Pilot".into(), tmdb: Some(5), episode: Some(2), ..Default::default() };
    s.play(item, vec![next]);
    let p = s.play.as_mut().unwrap();
    p.player_menu = Some(PlayerMenu::Tracks);
    p.found = Found { of: p.item.media_key.clone(), ..Default::default() };
    s
}

fn reset_offers() { super::ADDON_OFFERS.with(|a| *a.borrow_mut() = super::AddonOffers::default()); }

fn answer(rt: &mut Rt, req: super::wire::Sent, result: Result<serde_json::Value, String>) {
    rt.update(move |s, tx| req.answer(s, tx, result));
    frames(rt, 2);
}

fn click(rt: &mut Rt, key: &str) {
    let [x, y, w, h] = rt.presented(key).unwrap_or_else(|| panic!("positioned {key}")).0;
    rt.pointer_down(x + w / 2.0, y + h / 2.0); rt.frame(1.0 / 60.0);
    rt.pointer_up(x + w / 2.0, y + h / 2.0); rt.frame(1.0 / 60.0);
}

#[test]
fn add_on_subtitles_are_asked_for_only_when_the_menu_opens_and_hidden_when_none_offered() {
    super::wire::take();
    reset_offers();
    let mut s = addon_state();
    s.play.as_mut().unwrap().player_menu = None;
    let mut rt = rune::Runtime::new(s, addon_view, (900.0, 700.0), rune::Env::new(true, 1.0));
    frames(&mut rt, 2);
    assert!(super::wire::take().is_empty(), "nothing is asked before the Subtitles menu is opened");
    rt.update(|s, _| s.play.as_mut().unwrap().player_menu = Some(PlayerMenu::Tracks));
    frames(&mut rt, 2);
    let reqs = super::wire::take();
    assert_eq!(reqs.len(), 1);
    let req = reqs.into_iter().next().unwrap();
    assert_eq!((req.method, req.path.as_str()), ("GET", "/api/subtitles/addons?k=movie%7Cx%7C1"));
    assert!(!says(&rt, "Add-on subtitles"), "nothing to show while asking");
    answer(&mut rt, req, Ok(serde_json::json!({ "offers": [], "silent": [] })));
    assert!(!says(&rt, "Add-on subtitles"), "hidden when no add-on offered anything");
    assert!(super::wire::take().is_empty(), "asked once, not on every frame");
}

#[test]
fn drawing_the_add_on_offers_does_not_copy_the_whole_list_every_frame() {
    super::wire::take();
    reset_offers();
    let mut rt = rune::Runtime::new(addon_state(), addon_view, (900.0, 700.0), rune::Env::new(true, 1.0));
    frames(&mut rt, 2);
    let req = super::wire::take().into_iter().next().expect("offers asked");
    answer(&mut rt, req, Ok(serde_json::json!({ "offers": [
        { "id": "o1", "language": "en", "name": "Pilot.en.srt", "addon": "Subs" },
        { "id": "o2", "language": "fr", "name": "Pilot.fr.srt", "addon": "Subs" },
    ], "silent": [] })));
    assert!(says(&rt, "Pilot.en.srt") && says(&rt, "Pilot.fr.srt"));
    super::OFFER_CLONES.with(|c| c.set(0));
    for _ in 0..5 { let _ = super::rows(&rt.state, rt.state.play.as_ref().unwrap()); }
    assert_eq!(super::OFFER_CLONES.with(|c| c.get()), 0, "drawing the menu copied the offer rows on every frame");
    click(&mut rt, "addon-offer-o2");
    let req = super::wire::take().into_iter().next().expect("the second offer fetched");
    assert_eq!(req.json(), serde_json::json!({ "k": "movie|x|1", "offer": "o2" }));
}

#[test]
fn a_failed_add_on_fetch_keeps_the_track_that_was_on_and_a_good_one_replaces_it() {
    super::wire::take();
    reset_offers();
    let mut s = addon_state();
    let on = Arc::new(track(7, "From outside"));
    s.play.as_mut().unwrap().found.on = Some(on);
    let mut rt = rune::Runtime::new(s, addon_view, (900.0, 700.0), rune::Env::new(true, 1.0));
    frames(&mut rt, 2);
    let req = super::wire::take().into_iter().next().expect("offers asked");
    answer(&mut rt, req, Ok(serde_json::json!({ "offers": [{ "id": "o1", "language": "en", "name": "Pilot.en.srt", "addon": "Subs" }], "silent": [] })));
    assert!(says(&rt, "Add-on subtitles") && says(&rt, "Subs") && says(&rt, "Pilot.en.srt"));
    click(&mut rt, "addon-offer-o1");
    let req = super::wire::take().into_iter().next().expect("the chosen one fetched");
    assert_eq!((req.method, req.path.as_str()), ("POST", "/api/subtitles/addons/get"));
    assert_eq!(req.json(), serde_json::json!({ "k": "movie|x|1", "offer": "o1" }));
    frames(&mut rt, 2);
    assert!(says(&rt, "Fetching…"));
    answer(&mut rt, req, Ok(serde_json::json!({ "error": "Subtitle file couldn’t be read." })));
    assert!(says(&rt, "Subtitle file couldn’t be read.") && !says(&rt, "Fetching…"));
    let kept = rt.state.play.as_ref().unwrap().found.on.clone().expect("the track that was on stays on");
    assert_eq!(kept.meta.file, 7, "a failed fetch leaves the current track alone");
    click(&mut rt, "addon-offer-o1");
    let req = super::wire::take().into_iter().next().expect("fetched again");
    assert_eq!(req.json(), serde_json::json!({ "k": "movie|x|1", "offer": "o1" }));
    let good = serde_json::json!({ "track": { "meta": { "file": 0, "language": "en", "name": "Pilot.en.srt" }, "cues": [[0.0, 2000.0, "0,0,Default,,0,0,0,,Hello"]] } });
    answer(&mut rt, req, Ok(good));
    let now = rt.state.play.as_ref().unwrap().found.on.clone().expect("the fetched track is on");
    assert_eq!((now.meta.file, now.meta.name.as_str()), (0, "Pilot.en.srt"));
    assert!(!says(&rt, "Subtitle file couldn’t be read."));
}

#[test]
fn an_add_on_reply_for_the_episode_just_left_does_not_land_on_the_next() {
    super::wire::take();
    reset_offers();
    let mut rt = rune::Runtime::new(addon_state(), addon_view, (900.0, 700.0), rune::Env::new(true, 1.0));
    frames(&mut rt, 2);
    let req = super::wire::take().into_iter().next().expect("offers asked");
    answer(&mut rt, req, Ok(serde_json::json!({ "offers": [{ "id": "o1", "language": "en", "name": "Pilot.en.srt", "addon": "Subs" }], "silent": [] })));
    click(&mut rt, "addon-offer-o1");
    let fetch = super::wire::take().into_iter().next().expect("the chosen one fetched");
    rt.update(|s, tx| s.next(tx));
    frames(&mut rt, 3);
    rt.update(|s, _| s.tend_found_subtitles());
    let p = rt.state.play.as_ref().unwrap();
    assert_eq!((p.item.media_key.as_str(), p.found.of.as_str()), ("movie|x|2", "movie|x|2"));
    let good = serde_json::json!({ "track": { "meta": { "file": 0, "language": "en", "name": "Pilot.en.srt" }, "cues": [[0.0, 2000.0, "0,0,Default,,0,0,0,,Hello"]] } });
    answer(&mut rt, fetch, Ok(good));
    let p = rt.state.play.as_ref().unwrap();
    assert!(p.found.on.is_none(), "the episode 1 track must not be put on episode 2");
}

#[test]
fn offers_are_asked_again_once_their_tokens_are_old_or_an_offer_has_expired() {
    let t = rune::time::Instant::now();
    assert!(super::asked_fresh(true, Some(t), t));
    assert!(!super::asked_fresh(true, Some(t), t + std::time::Duration::from_secs(120)), "two minutes old is not fresh");
    assert!(!super::asked_fresh(false, Some(t), t));
    super::wire::take();
    reset_offers();
    let mut rt = rune::Runtime::new(addon_state(), addon_view, (900.0, 700.0), rune::Env::new(true, 1.0));
    frames(&mut rt, 2);
    let req = super::wire::take().into_iter().next().expect("offers asked");
    answer(&mut rt, req, Ok(serde_json::json!({ "offers": [{ "id": "o1", "language": "en", "name": "Pilot.en.srt", "addon": "Subs" }], "silent": [] })));
    assert!(says(&rt, "Pilot.en.srt"));
    // No timestamp counts as stale, so the next draw asks again rather than keeping expired tokens forever.
    super::ADDON_OFFERS.with(|a| a.borrow_mut().asked_at = None);
    rt.update(|_, _| {});
    frames(&mut rt, 2);
    let req = super::wire::take().into_iter().next().expect("old offers asked again");
    assert_eq!((req.method, req.path.as_str()), ("GET", "/api/subtitles/addons?k=movie%7Cx%7C1"));
    answer(&mut rt, req, Ok(serde_json::json!({ "offers": [{ "id": "o2", "language": "en", "name": "Fresh.srt", "addon": "Subs" }], "silent": [] })));
    assert!(says(&rt, "Fresh.srt"));
    // Selecting an expired token clears the answer and asks core for fresh offers.
    click(&mut rt, "addon-offer-o2");
    let fetch = super::wire::take().into_iter().next().expect("the chosen one fetched");
    answer(&mut rt, fetch, Ok(serde_json::json!({ "error": "That subtitle offer has expired. Look again." })));
    let req = super::wire::take().into_iter().next().expect("expired offers asked again");
    assert_eq!((req.method, req.path.as_str()), ("GET", "/api/subtitles/addons?k=movie%7Cx%7C1"));
    answer(&mut rt, req, Ok(serde_json::json!({ "offers": [{ "id": "o3", "language": "en", "name": "Again.srt", "addon": "Subs" }], "silent": [] })));
    assert!(says(&rt, "Again.srt") && !says(&rt, "expired"));
}

#[test]
fn choosing_an_offer_while_a_stale_offer_get_is_out_still_lets_offers_be_asked_again() {
    super::wire::take();
    reset_offers();
    let mut rt = rune::Runtime::new(addon_state(), addon_view, (900.0, 700.0), rune::Env::new(true, 1.0));
    frames(&mut rt, 2);
    let req = super::wire::take().into_iter().next().expect("offers asked");
    answer(&mut rt, req, Ok(serde_json::json!({ "offers": [
        { "id": "o1", "language": "en", "name": "Old.srt", "addon": "Subs" },
    ], "silent": [] })));
    assert!(says(&rt, "Old.srt"));
    // The tokens are two minutes old, so a refresh is asked while the old rows stay clickable.
    super::ADDON_OFFERS.with(|a| a.borrow_mut().asked_at = None);
    rt.update(|_, _| {});
    frames(&mut rt, 2);
    let refresh = super::wire::take().into_iter().next().expect("stale offers asked again");
    assert_eq!((refresh.method, refresh.path.as_str()), ("GET", "/api/subtitles/addons?k=movie%7Cx%7C1"));
    click(&mut rt, "addon-offer-o1");
    let fetch = super::wire::take().into_iter().next().expect("the old offer fetched");
    assert_eq!((fetch.method, fetch.path.as_str()), ("POST", "/api/subtitles/addons/get"));
    // The refresh lands while the fetch is still out.
    answer(&mut rt, refresh, Ok(serde_json::json!({ "offers": [
        { "id": "o2", "language": "en", "name": "Fresh.srt", "addon": "Subs" },
    ], "silent": [] })));
    assert!(says(&rt, "Fresh.srt"), "the refresh's answer is used, not dropped");
    answer(&mut rt, fetch, Ok(serde_json::json!({ "error": "That subtitle offer has expired. Look again." })));
    assert!(!super::ADDON_OFFERS.with(|a| a.borrow().asking), "a finished ask does not stay marked as in flight");
    let again = super::wire::take().into_iter().next().expect("expired offers asked again");
    assert_eq!((again.method, again.path.as_str()), ("GET", "/api/subtitles/addons?k=movie%7Cx%7C1"));
    answer(&mut rt, again, Ok(serde_json::json!({ "offers": [
        { "id": "o3", "language": "en", "name": "Again.srt", "addon": "Subs" },
    ], "silent": [] })));
    assert!(says(&rt, "Again.srt") && !says(&rt, "expired"));
}

#[test]
fn a_failed_offer_ask_says_why_and_tries_again_rather_than_hiding_for_two_minutes() {
    let t = rune::time::Instant::now();
    assert!(super::retrying(Some(t), t));
    assert!(!super::retrying(Some(t), t + std::time::Duration::from_secs(5)), "a failed ask is tried again after the short wait");
    assert!(!super::retrying(None, t));
    super::wire::take();
    reset_offers();
    let mut rt = rune::Runtime::new(addon_state(), addon_view, (900.0, 700.0), rune::Env::new(true, 1.0));
    frames(&mut rt, 2);
    let req = super::wire::take().into_iter().next().expect("offers asked");
    answer(&mut rt, req, Ok(serde_json::json!({ "error": "The add-ons couldn’t be reached." })));
    assert!(says(&rt, "Add-on subtitles") && says(&rt, "The add-ons couldn’t be reached."), "a refusal says why instead of hiding the section");
    assert!(!super::ADDON_OFFERS.with(|a| a.borrow().asked), "a failed ask is not remembered as fresh for two minutes");
    frames(&mut rt, 5);
    assert!(super::wire::take().is_empty(), "the short wait keeps a redrawn menu from asking every frame");
    super::ADDON_OFFERS.with(|a| a.borrow_mut().failed_at = None);
    rt.update(|_, _| {});
    frames(&mut rt, 2);
    let retry = super::wire::take().into_iter().next().expect("asked again after the wait");
    assert_eq!((retry.method, retry.path.as_str()), ("GET", "/api/subtitles/addons?k=movie%7Cx%7C1"));
    // An offers answer of the wrong shape is a failure too, not an empty list kept as good.
    answer(&mut rt, retry, Ok(serde_json::json!({ "offers": "none" })));
    assert!(says(&rt, "That didn’t work. Try again.") && !super::ADDON_OFFERS.with(|a| a.borrow().asked));
    super::ADDON_OFFERS.with(|a| a.borrow_mut().failed_at = None);
    rt.update(|_, _| {});
    frames(&mut rt, 2);
    let retry = super::wire::take().into_iter().next().expect("asked again after a bad shape");
    answer(&mut rt, retry, Ok(serde_json::json!({ "offers": [
        { "id": "o1", "language": "en", "name": "Now.srt", "addon": "Subs" },
    ], "silent": [] })));
    assert!(says(&rt, "Now.srt") && !says(&rt, "That didn’t work. Try again."));
}
