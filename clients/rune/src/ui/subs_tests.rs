//! Subtitles over a film, and the panel and the settings for them, on whatever screen the run is for (apptests.sh runs all
//! three). They play on the stand-in engine of the shortcuts' tests.
use super::*;
use super::super::shortcuts::tests::{Rt, engine, film, focused, frames, live, press, runtime};
use crate::subs::{Cue, Subtitles};

fn said(words: &str) -> Subtitles { Subtitles { cues: vec![Cue { from: 0.0, to: 9.0, event: format!("0,0,Default,,0,0,0,,{words}") }], ..Default::default() } }

/// The box of the text that says `words`: x, y, w, h.
fn rect(rt: &Rt, words: &str) -> Option<[f32; 4]> { rt.elements().iter().find(|e| e.text.as_deref() == Some(words)).map(|e| e.rect) }
fn says(rt: &Rt, words: &str) -> bool { rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains(words))) }
fn has(rt: &Rt, key: &str) -> bool { rt.elements().iter().any(|e| e.path.split('/').any(|k| k == key)) }
fn open(rt: &mut Rt) { rt.update(|s, tx| open_panel(s, tx)); frames(rt, 12); rt.update(|_, tx| tx.focus("subtitles-later", true)); frames(rt, 5); }

#[test]
fn a_line_stands_on_the_picture_and_clear_of_the_controls() {
    let _lock = crate::i18n::lock_locale();
    let engine = engine();
    engine.subtitle.set(4);
    *engine.up.borrow_mut() = said("Who is there?");
    let mut rt = runtime();
    let rt = &mut rt;
    film(rt);
    let show = |rt: &mut Rt, on: bool| { rt.update(move |s, _| { let clock = s.clock; let p = s.play.as_mut().unwrap(); (p.shown_until, p.controls_pinned, p.tv_controls_hidden, p.was_shown) = (if on { clock + 60.0 } else { clock - 1.0 }, on, !on, on); }); frames(rt, 15); };
    show(rt, true);
    let over = rect(rt, "Who is there?").expect("the line, with the controls up");
    let seek = rt.presented("seek").expect("the seek bar").0;
    assert!(over[1] + over[3] <= seek[1], "{over:?} is on the seek bar, {seek:?}");
    // A wide film: on its picture, not in the bar under it, unless that's what was asked for.
    engine.aspect.set(Some(2.4));
    let f = |height: u8| Frame::of(1440.0, 900.0, Some(2.4), 0.0, 0.0).bottom(height, 0.05);
    let bar = (900.0 - 1440.0 / 2.4) / 2.0;
    assert!(f(0) < bar && f(1) > bar && f(2) > f(1), "{} {} {}", f(0), f(1), f(2));
    // None of them can be put under the controls.
    assert!((0..3).all(|h| Frame::of(1440.0, 900.0, None, 0.0, 200.0).bottom(h, 0.05) >= 200.0));
    // Off is off.
    engine.subtitle.set(-1);
    rt.update(|_, tx| tx.instant());
    frames(rt, 5);
    assert_eq!(rect(rt, "Who is there?"), None);
}

#[test]
fn a_second_language_goes_under_the_first() {
    let size = (900.0, 500.0);
    let mut rt = rune::Runtime::new((), |_: &(), _: &mut rune::Cx<()>| {
        let line = Line { second: Some("Wer ist da?".into()), ..plain("Who is there?") };
        el().w_full().h_full().child(draw(&[line], &Style::default(), 24.0, 1, &Frame::of(900.0, 500.0, None, 0.0, 0.0)))
    }, size, rune::Env::new(true, 1.0));
    for _ in 0..3 { rt.frame(1.0 / 60.0); }
    let at = |words: &str| rt.elements().iter().find(|e| e.text.as_deref() == Some(words)).map(|e| e.rect).unwrap_or_else(|| panic!("no {words}"));
    let (first, second) = (at("Who is there?"), at("Wer ist da?"));
    assert!(first[1] + first[3] <= second[1] + 1.0 && second[1] + second[3] <= 500.0, "{first:?} {second:?}");
}

#[test]
fn reading_the_subtitle_timing_at_each_poll_copies_no_key() {
    let _lock = crate::i18n::lock_locale();
    let mut rt = runtime();
    film(&mut rt);
    rt.state.prefs.subtitle_timing = vec![crate::subs::Timing { key: "movie|x|1".into(), ms: 250 }];
    super::TIMED_KEYS.with(|c| c.set(0));
    for _ in 0..60 {
        assert_eq!(rt.state.subtitle_timing(rt.state.play.as_ref().unwrap()), 250);
    }
    assert_eq!(super::TIMED_KEYS.with(|c| c.get()), 0, "poll copied the subtitle timing's key every tick");
}

/// With subtitles off and none from outside, drawing the player every frame reads no subtitle timing.
#[test]
fn a_film_with_subtitles_off_reads_no_timing_while_drawing() {
    let _lock = crate::i18n::lock_locale();
    let engine = engine();
    engine.subtitle.set(-1);
    let mut rt = runtime();
    let rt = &mut rt;
    film(rt);
    rt.update(|s, _| { let clock = s.clock; if let Some(p) = s.play.as_mut() { p.shown_until = clock + 60.0; } });
    super::TIMING_READS.with(|c| c.set(0));
    let mut drawn = 0;
    for _ in 0..20 {
        rt.update(|_, tx| tx.instant());
        rt.frame(1.0 / 60.0);
        if has(rt, "seek") { drawn += 1; }
    }
    assert!(drawn > 0, "the player was drawn with its controls up");
    assert_eq!(super::TIMING_READS.with(|c| c.get()), 0, "drawing a film with subtitles off read the timing every frame");
}

/// A cue that stays up is parsed once, not again on every frame; a new cue is parsed once for itself.
#[test]
fn an_unchanged_cue_is_parsed_once_across_frames() {
    let _lock = crate::i18n::lock_locale();
    let engine = engine();
    engine.subtitle.set(4);
    *engine.up.borrow_mut() = said("Who is there?");
    let mut rt = runtime();
    let rt = &mut rt;
    film(rt);
    rt.update(|s, _| { let clock = s.clock; if let Some(p) = s.play.as_mut() { p.shown_until = clock + 60.0; } });
    let _ = crate::subs::take_lines_built();
    let mut drawn = 0;
    for _ in 0..20 {
        rt.update(|_, tx| tx.instant());
        rt.frame(1.0 / 60.0);
        if rect(rt, "Who is there?").is_some() { drawn += 1; }
    }
    assert!(drawn > 0, "the subtitle was drawn");
    assert_eq!(crate::subs::take_lines_built(), 1, "the same cue was parsed on every frame");
    *engine.up.borrow_mut() = said("Someone else");
    for _ in 0..5 {
        rt.update(|_, tx| tx.instant());
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(crate::subs::take_lines_built(), 1, "a new cue is parsed once");
    assert!(rect(rt, "Someone else").is_some(), "the new cue is drawn");
}

/// With the controls hidden, drawing the player does not plan its control row; showing them plans it.
#[test]
fn a_hidden_player_does_not_plan_its_control_row() {
    let _lock = crate::i18n::lock_locale();
    let mut rt = runtime();
    film(&mut rt);
    rt.update(|s, _| { s.play.as_mut().unwrap().tv_controls_hidden = true; });
    let _ = crate::ui::take_dense_plans();
    for _ in 0..5 { rt.update(|_, tx| tx.instant()); rt.frame(1.0 / 60.0); }
    assert_eq!(crate::ui::take_dense_plans(), 0, "the hidden player planned its control row every frame");
    rt.update(|s, _| { let p = s.play.as_mut().unwrap(); p.tv_controls_hidden = false; p.controls_pinned = true; });
    for _ in 0..3 { rt.update(|_, tx| tx.instant()); rt.frame(1.0 / 60.0); }
    assert!(crate::ui::take_dense_plans() > 0, "a shown player still plans its control row");
}

/// With subtitles off and none from outside, polling a film reads no subtitle timing; turning one on reads it again.
#[test]
fn a_film_with_subtitles_off_reads_no_timing_while_polling() {
    let _lock = crate::i18n::lock_locale();
    let engine = engine();
    engine.subtitle.set(-1);
    let mut rt = runtime();
    let rt = &mut rt;
    film(rt);
    rt.update(|s, _| {
        s.rec.made_up = true;
        let p = s.play.as_mut().unwrap();
        p.found.of = p.item.media_key.clone();
    });
    super::TIMING_READS.with(|c| c.set(0));
    for _ in 0..12 {
        rt.update(|s, tx| { let now = s.clock + 0.25; crate::poll(s, now, tx); });
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(super::TIMING_READS.with(|c| c.get()), 0, "polling a film with subtitles off read the timing every tick");
    engine.subtitle.set(4);
    rt.update(|s, tx| { let now = s.clock + 0.25; crate::poll(s, now, tx); });
    assert!(super::TIMING_READS.with(|c| c.get()) > 0, "with subtitles on the poll reads the timing");
}

/// The subtitles shortcut turns a track on and hands the engine the saved timing and the look
/// changed while they were off in the same press, not on the next poll.
#[test]
fn the_subtitles_shortcut_hands_the_engine_the_look_at_once() {
    let _lock = crate::i18n::lock_locale();
    let engine = engine();
    engine.subtitle.set(-1);
    let mut rt = runtime();
    let rt = &mut rt;
    rt.state.prefs.subtitle_timing = vec![crate::subs::Timing { key: "movie|x|1".into(), ms: 250 }];
    film(rt);
    rt.update(|s, tx| { s.size_subtitles(1, tx); s.style_subtitles(|st| st.ink = 1, tx); });
    assert_eq!((engine.how.get().later_ms, engine.how.get().scale, engine.how.get().ink), (250, 1.0, 0), "while off the engine keeps the look from opening");
    press(rt, "c");
    assert_eq!(engine.subtitle.get(), 4, "the shortcut turns the English track on");
    let how = engine.how.get();
    assert_eq!((how.later_ms, how.scale, how.ink), (250, 1.25, 1), "the shortcut hands the engine the look at once");
}

/// A film that opens with an embedded track already chosen gets the saved timing and look from
/// its first line, without waiting for a poll.
#[test]
fn a_film_opening_with_subtitles_on_hands_the_engine_the_look_at_once() {
    let _lock = crate::i18n::lock_locale();
    let engine = engine();
    engine.subtitle.set(4);
    let mut rt = runtime();
    let rt = &mut rt;
    rt.state.prefs.subtitle_timing = vec![crate::subs::Timing { key: "movie|x|1".into(), ms: 250 }];
    rt.state.prefs.subtitle_style.ink = 1;
    film(rt);
    let how = engine.how.get();
    assert_eq!((how.later_ms, how.ink), (250, 1), "the opening track starts with the saved timing and look");
}

#[test]
fn the_panel_sets_the_time_and_the_size() {
    let _lock = crate::i18n::lock_locale();
    let engine = engine();
    engine.subtitle.set(4);
    let mut rt = runtime();
    let rt = &mut rt;
    film(rt);
    open(rt);
    assert_eq!(focused(rt), "subtitles-later");
    assert!(rect(rt, "Subtitles look like this").is_some(), "with nobody speaking there's still something to look at");
    press(rt, "enter");
    press(rt, "enter");
    assert_eq!(engine.how.get().later_ms, 200);
    let timed = rt.state.prefs.subtitle_timing.clone();
    assert_eq!((timed.len(), timed[0].key.as_str(), timed[0].ms), (1, "movie|x|1", 200));
    // The next film has its own.
    rt.update(|s, tx| s.next(tx));
    frames(rt, 40);
    engine.subtitle.set(4);
    rt.update(|s, _| s.tell_subtitles());
    assert_eq!((rt.state.play.as_ref().unwrap().item.media_key.as_str(), engine.how.get().later_ms), ("movie|x|2", 0));
    film(rt);
    rt.update(|s, _| s.tell_subtitles());
    assert_eq!(engine.how.get().later_ms, 200, "and the first still has it");
    rt.update(|s, tx| { s.time_subtitles(None, tx); s.size_subtitles(1, tx); });
    assert_eq!((engine.how.get().later_ms, engine.how.get().scale, rt.state.prefs.subtitle_size), (0, 1.25, 2));
    rt.update(|s, tx| { s.style_subtitles(|st| { st.ink = 1; st.back = subs::BOX; st.strength = 2; st.weight = 2; st.own = false; }, tx); s.raise_subtitles(2, tx); });
    assert_eq!((engine.how.get().ink, engine.how.get().back, engine.how.get().strength, engine.how.get().weight, engine.how.get().own, engine.how.get().height), (1, subs::BOX, 2, 2, false, 2));
}


#[test]
fn mpv_only_shows_subtitle_style_choices_it_can_apply() {
    assert_eq!(super::mpv_style_choices(false, subs::BOX), (true, true));
    assert_eq!(super::mpv_style_choices(true, subs::BOX), (false, false), "no three weights and no box strength on mpv");
    assert_eq!(super::mpv_style_choices(true, subs::OUTLINE), (false, true), "outline strength is supported");
    assert_eq!(super::mpv_style_choices(true, subs::NO_BACK), (false, false));
}

#[test]
fn mpv_settings_leave_out_the_style_choices_it_cannot_apply() {
    let _lock = crate::i18n::lock_locale();
    fn mpv_view(s: &State, _: &mut rune::Cx<State>) -> rune::El { super::settings_with(s, true) }
    let app = rune::App::new(rune::AppSpec::without_init("t", (520.0, 900.0), mpv_view));
    let style = subs::Style { back: subs::BOX, ..Default::default() };
    let prefs = crate::prefs::Prefs { welcomed: true, subtitle_style: style, ..Default::default() };
    let s = crate::first_state(app.handle(), prefs, None, true, true);
    let mut rt = rune::Runtime::new(s, mpv_view, (520.0, 900.0), rune::Env::new(true, 1.0));
    for _ in 0..20 { rt.frame(1.0 / 60.0); }
    assert!(has(&rt, "seg-subtitle-back-3") && !has(&rt, "seg-subtitle-weight") && !has(&rt, "seg-subtitle-strength-0"), "mpv has no weights and no box strength");
    rt.update(|s, _| s.prefs.subtitle_style.back = subs::OUTLINE);
    for _ in 0..20 { rt.frame(1.0 / 60.0); }
    assert!(!has(&rt, "seg-subtitle-weight") && has(&rt, "seg-subtitle-strength-0"), "outline strength is still shown");
}

/// Every control of it, with the arrows alone.
#[test]
fn a_remote_reaches_all_of_the_panel() {
    let _lock = crate::i18n::lock_locale();
    for picture in [false, true] {
        let engine = engine();
        engine.subtitle.set(if picture { 5 } else { 4 });
        let mut rt = runtime();
        let rt = &mut rt;
        film(rt);
        open(rt);
        let mut met = std::collections::BTreeSet::new();
        // Down it, and along each row both ways.
        for _ in 0..12 {
            for key in ["left", "left", "left", "left", "left", "right", "right", "right", "right", "right"] { met.insert(focused(rt)); press(rt, key); }
            met.insert(focused(rt));
            press(rt, "down");
        }
        let mut wanted = vec!["subtitles-earlier-more", "subtitles-earlier", "subtitles-later", "subtitles-later-more", "subtitles-in-time", "subtitles-smaller", "subtitles-larger", "seg-subtitle-height-0", "seg-subtitle-height-1"];
        let words = ["seg-subtitle-height-2", "seg-subtitle-preset-0", "seg-subtitle-preset-1", "seg-subtitle-preset-2", "toggle-subtitle-own"];
        if !picture { wanted.extend(words); }
        for key in wanted { assert!(met.contains(key), "{key} can't be reached: {met:?}"); }
        if picture { for key in words { assert!(!has(rt, key), "{key} does nothing to a picture"); } }
        press(rt, "escape");
        assert!(rt.state.play.as_ref().is_some_and(|p| p.player_menu.is_none()), "Back closes the panel and not the film");
    }
}

#[test]
fn a_look_is_the_profiles_and_a_size_the_devices() {
    let _lock = crate::i18n::lock_locale();
    let mut rt = runtime();
    let of = |on: &str, sam: serde_json::Value| serde_json::json!({ "profiles": [
        { "id": "main", "name": "", "colour": 0, "active": on == "main", "subtitles": null }, { "id": "sam", "name": "Sam", "colour": 1, "active": on == "sam", "subtitles": sam }] });
    let boxed = subs::PRESETS[2];
    let (main, sam, late) = (of("main", serde_json::json!(boxed)), of("sam", serde_json::json!(boxed)), of("sam", serde_json::json!(boxed)));
    rt.update(move |s, tx| {
        s.prefs.subtitle_size = 3;
        s.take_profiles(main.clone(), tx);
        assert_eq!(s.subtitle_style(), Style::default());
        s.take_profiles(sam, tx);
        assert_eq!((s.subtitle_style(), s.prefs.subtitle_size), (boxed, 3), "Sam's look, at this screen's size");
        // Chosen here and still on its way: an answer from before doesn't undo it.
        s.style_subtitles(|st| st.ink = 1, tx);
        assert!(s.subtitle_style_sent.is_some());
        s.take_profiles(late, tx);
        assert_eq!(s.subtitle_style().ink, 1);
        s.take_profiles(main, tx);
        assert_eq!(s.subtitle_style(), Style::default(), "and back, without Sam's");
    });
    assert!(!crate::prefs::ENROLLED_KEYS.iter().any(|k| k.contains("ubtitleS")), "neither is the whole account's");
}

#[test]
fn a_live_stream_can_have_them_set_too() {
    let _lock = crate::i18n::lock_locale();
    let engine = engine();
    engine.subtitle.set(4);
    *engine.up.borrow_mut() = said("And it’s a goal");
    let mut rt = runtime();
    let rt = &mut rt;
    live(rt);
    frames(rt, 10);
    assert!(rect(rt, "And it’s a goal").is_some());
    open(rt);
    assert!(has(rt, "subtitles-later"));
    crate::HELD.set(None);
}

#[test]
fn settings_show_a_line_as_it_will_be() {
    let _lock = crate::i18n::lock_locale();
    let mut rt = runtime();
    let rt = &mut rt;
    rt.update(|s, tx| { s.select(Dest::Settings, tx); s.settings_page = Some(super::super::settings::Page::Playback); });
    frames(rt, 20);
    assert!(has(rt, "subtitle-sample") && has(rt, "seg-subtitle-back-3") && has(rt, "seg-subtitle-strength-0"));
    rt.update(|s, tx| s.style_subtitles(|st| st.back = subs::NO_BACK, tx));
    frames(rt, 10);
    assert!(!has(rt, "seg-subtitle-strength-0"), "there's nothing for it to be the strength of");
}

#[test]
fn timing_controls_shift_by_a_tenth_and_a_second_and_reset_for_text_and_picture_subtitles() {
    let _lock = crate::i18n::lock_locale();
    for picture in [false, true] {
        let engine = engine();
        engine.subtitle.set(if picture { 5 } else { 4 });
        let mut rt = runtime();
        let rt = &mut rt;
        film(rt);
        open(rt);
        let tap = |rt: &mut Rt, key: &'static str| {
            rt.update(move |_, tx| tx.focus(key, true));
            frames(rt, 4);
            assert_eq!(focused(rt), key);
            press(rt, "enter");
        };
        tap(rt, "subtitles-later");
        assert_eq!(engine.how.get().later_ms, 100);
        tap(rt, "subtitles-later-more");
        assert_eq!(engine.how.get().later_ms, 1100);
        tap(rt, "subtitles-earlier");
        assert_eq!(engine.how.get().later_ms, 1000);
        tap(rt, "subtitles-earlier-more");
        assert_eq!(engine.how.get().later_ms, 0);
        tap(rt, "subtitles-earlier-more");
        assert_eq!(engine.how.get().later_ms, -1000);
        tap(rt, "subtitles-later-more");
        assert_eq!(engine.how.get().later_ms, 0);
        tap(rt, "subtitles-later");
        tap(rt, "subtitles-later-more");
        assert_eq!(engine.how.get().later_ms, 1100);
        tap(rt, "subtitles-in-time");
        assert_eq!(engine.how.get().later_ms, 0);
        assert_eq!(rt.state.prefs.subtitle_timing.len(), 0, "reset leaves nothing to put back");
    }
}

struct RestoreEnglish;

impl RestoreEnglish {
    fn new() -> Self { crate::i18n::install(crate::i18n::LanguagePref::En); RestoreEnglish }
}

impl Drop for RestoreEnglish {
    fn drop(&mut self) { crate::i18n::install(crate::i18n::LanguagePref::En); }
}

#[test]
fn subtitles_speak_each_language_while_the_cue_text_stays_as_it_was() {
    let _lock = crate::i18n::lock_locale();
    let _rune = rune::labels::test_lock();
    let _en = RestoreEnglish::new();
    use crate::i18n::{install, LanguagePref};
    let cue = Cue { from: 0.0, to: 9.0, event: "0,0,Default,,0,0,0,,{\\i1}Who is there?".into() };
    let cases = [
        (LanguagePref::En, "Timing", "Medium", "Reset", "As in the file", "Subtitles are off", "1.2 s earlier", "Subtitles: 0.1 s earlier", "Made for this file"),
        (LanguagePref::Es, "Sincronización", "Mediano", "Restablecer", "Igual que el archivo", "Los subtítulos están desactivados", "1.2 s antes", "Subtítulos: 0.1 s antes", "Hecho para este archivo"),
        (LanguagePref::Fr, "Synchronisation", "Moyen", "Réinitialiser", "Comme dans le fichier", "Les sous-titres sont désactivés", "1.2 s plus tôt", "Sous-titres : 0.1 s plus tôt", "Fait pour ce fichier"),
        (LanguagePref::De, "Zeitversatz", "Mittel", "Zurücksetzen", "Wie in der Datei", "Untertitel sind aus", "1.2 s früher", "Untertitel: 0.1 s früher", "Für diese Datei gemacht"),
        (LanguagePref::PtBr, "Sincronia", "Médio", "Redefinir", "Como no arquivo", "As legendas estão desligadas", "1.2 s mais cedo", "Legendas: 0.1 s mais cedo", "Feita para este arquivo"),
    ];
    let ev = rune::KeyEvent { key: rune::Key::Down, mods: Default::default() };
    for (pref, timing, size, reset, file, off, earlier, earlier_note, mark) in cases {
        install(pref);
        let lines = subs::lines(&Subtitles { language: "eng".into(), cues: vec![cue.clone()], ..Default::default() }, true);
        assert_eq!((lines.len(), lines[0].words.as_str(), lines[0].second.is_none()), (1, "Who is there?", true), "cue text is never translated");
        assert_eq!(subs::timing_words(-1200), earlier);
        assert_eq!(crate::found_subs::Meta { exact: true, ..Default::default() }.marks(), vec![mark]);
        let engine = engine();
        engine.subtitle.set(-1);
        let mut rt = runtime();
        film(&mut rt);
        rt.update(|s, tx| { super::super::shortcuts::act(s, super::super::shortcuts::Do::Timing, 0, &ev, tx); });
        assert_eq!(rt.state.play.as_ref().unwrap().note.as_ref().map(|n| n.0.as_str()), Some(off), "the shortcut says it is off in this language");
        engine.subtitle.set(4);
        rt.update(|s, tx| { super::super::shortcuts::act(s, super::super::shortcuts::Do::Timing, 0, &ev, tx); });
        assert_eq!(rt.state.play.as_ref().unwrap().note.as_ref().map(|n| n.0.as_str()), Some(earlier_note));
        assert_eq!(engine.how.get().later_ms, -100);
        let mut rt = runtime();
        film(&mut rt);
        open(&mut rt);
        assert!(says(&rt, timing) && says(&rt, size) && says(&rt, reset) && says(&rt, file), "panel words are {timing}, {size}, {reset}, {file}");
    }
}
