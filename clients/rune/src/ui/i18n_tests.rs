//! Cross-layout checks that every language reaches representative screens, and that subtitle timing reaches the player
//! backend and moves the cue on PC, phone and TV. Run as PC, phone and TV by tools/dev/apptests.sh.

use crate::i18n::{install, lock_locale, LanguagePref};
use crate::{Dest, State};
use rune::Runtime;

struct English;
impl English {
    fn guard() -> Self { install(LanguagePref::En); Self }
}
impl Drop for English { fn drop(&mut self) { install(LanguagePref::En); } }

fn settings_runtime(page: crate::ui::settings::Page, pref: LanguagePref) -> Runtime<State> {
    crate::ui::downloads::testkit::view(move |s| {
        s.library = Some(Default::default());
        s.prefs.language = pref.code().to_owned();
        s.dest = Dest::Settings;
        s.settings_page = Some(page);
    }, crate::ui::view)
}

fn says(rt: &Runtime<State>, what: &str) -> bool {
    rt.elements().iter().any(|e| [e.text.as_deref(), e.label.as_deref(), e.accessible_name.as_deref()].into_iter().flatten().any(|s| s.contains(what)))
}

/// Settings > Playback and Settings > Appearance show each language's own words and Rune's own Close label follows
/// the same choice.
#[test]
fn every_language_reaches_the_settings_screens_in_its_own_words() {
    let _locale = lock_locale();
    let _rune = rune::labels::test_lock();
    let _english = English::guard();
    let cases = [
        (LanguagePref::En, "en", "Playback", "Picture quality", "Subtitle style", "I said not now.", "Appearance", "Interface size", "Reduce motion", "Close"),
        (LanguagePref::Es, "es", "Reproducción", "Calidad de imagen", "Estilo de subtítulos", "Dije que no ahora.", "Apariencia", "Tamaño de la interfaz", "Reducir movimiento", "Cerrar"),
        (LanguagePref::Fr, "fr", "Lecture", "Qualité d’image", "Style des sous-titres", "Je t’ai dit pas maintenant.", "Apparence", "Taille de l’interface", "Réduire les animations", "Fermer"),
        (LanguagePref::De, "de", "Wiedergabe", "Bildqualität", "Untertitel-Stil", "Ich sagte, nicht jetzt.", "Darstellung", "Größe der Oberfläche", "Bewegung reduzieren", "Schließen"),
        (LanguagePref::PtBr, "pt-BR", "Reprodução", "Qualidade da imagem", "Estilo das legendas", "Eu disse para não agora.", "Aparência", "Tamanho da interface", "Reduzir movimento", "Fechar"),
    ];
    for (pref, tag, playback, quality, style, sample, look, size, motion, close) in cases {
        install(pref);
        assert_eq!(crate::i18n::tag(), tag, "the catalogue is active in {tag}");
        assert_eq!(rune::labels::label(rune::Label::Close), close, "{tag}: Rune's Close label follows the language");
        let rt = settings_runtime(crate::ui::settings::Page::Playback, pref);
        crate::ui::a11y_tests::check_screen(&rt, "settings-playback");
        for expected in [playback, quality, style, sample] {
            assert!(says(&rt, expected), "{tag}: Playback does not show {expected:?}");
        }
        let rt = settings_runtime(crate::ui::settings::Page::Look, pref);
        crate::ui::a11y_tests::check_screen(&rt, "settings-appearance");
        for expected in [look, size, motion] {
            assert!(says(&rt, expected), "{tag}: Appearance does not show {expected:?}");
        }
    }
}

/// A personal collection's back control is named in the chosen language as the other layouts name theirs.
#[test]
fn a_collections_back_control_is_named_in_the_chosen_language_on_every_layout() {
    let _locale = lock_locale();
    let _rune = rune::labels::test_lock();
    let _english = English::guard();
    install(LanguagePref::Fr);
    let back = crate::t!("Back");
    assert_ne!(back, "Back", "the catalogue is French");
    let rt = crate::ui::downloads::testkit::view(|s| {
        s.dest = Dest::Home;
        s.personal_collection = Some(crate::PersonalCollection::Watching);
    }, crate::ui::view);
    let key = if crate::ui::desktop_layout() { "header-back" } else { "collection-back" };
    let control = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("{key} is drawn"));
    let words: Vec<&str> = [control.label.as_deref(), control.help.as_deref(), control.accessible_name.as_deref()].into_iter().flatten().collect();
    assert!(words.iter().any(|w| w.contains(back)), "{key} is named {back:?}: {words:?}");
    assert!(!words.iter().any(|w| w.contains("Back")), "{key} kept its English name: {words:?}");
}

/// A key added from a phone on a TV is noted in the chosen language, as one saved on this device is.
#[test]
fn a_phone_saved_mdblist_key_is_noted_in_the_chosen_language() {
    let _locale = lock_locale();
    let _rune = rune::labels::test_lock();
    let _english = English::guard();
    install(LanguagePref::Fr);
    let saved = crate::t!("MDBList key saved.");
    assert_ne!(saved, "MDBList key saved.", "the catalogue is French");
    let mut rt = crate::ui::downloads::testkit::view(|s| {
        s.dest = Dest::Settings;
        s.settings_page = Some(crate::ui::settings::Page::Sources);
        s.settings_form = Some("mdblist");
    }, crate::ui::view);
    rt.update(|s, tx| {
        let generation = s.phone_form_gen;
        let answer = serde_json::json!({ "open": true, "qr": [], "added": { "what": "mdblist", "form": "mdblist" } });
        assert!(s.phone_form_reply("mdblist", generation, Ok(answer), tx), "the phone's key is accepted");
    });
    assert_eq!(rt.state.settings_form, None, "the key form closes");
    assert_eq!(rt.state.account_note.as_deref(), Some(saved), "the note is in French, as when saved here");
}

/// A live broadcast that has ended shows its translated line at once, not the internal English marker, on every
/// layout.
#[test]
fn a_finished_live_broadcast_shows_its_translated_line() {
    let _locale = lock_locale();
    let _rune = rune::labels::test_lock();
    let _english = English::guard();
    install(LanguagePref::De);
    let rt = crate::ui::downloads::testkit::view(|s| {
        s.play(crate::Playing { media_key: "live|p|1".into(), title: "News".into(), ..Default::default() }, vec![]);
        let p = s.play.as_mut().expect("a channel was opened");
        p.error = Some(crate::BROADCAST_ENDED.into());
        p.retry_at = 1.0;
    }, crate::ui::view);
    assert!(says(&rt, "Die Live-Übertragung ist zu Ende."), "the player names the end in German");
    assert!(!says(&rt, crate::BROADCAST_ENDED), "the marker does not reach the screen");
}

#[cfg(not(engine))]
#[test]
fn subtitle_timing_reaches_the_backend_and_shifts_the_cue_in_every_layout() {
    use crate::ui::shortcuts::tests::{engine, frames, press};
    use std::sync::Arc;
    let _locale = lock_locale();
    let _rune = rune::labels::test_lock();
    let _english = English::guard();
    for picture in [false, true] {
        let engine = engine();
        engine.subtitle.set(if picture { 5 } else { 4 });
        let track = crate::found_subs::Track::of(&serde_json::json!({
            "meta": { "file": 7, "language": "en" },
            "cues": [[0.5, 1.5, "0,0,Default,,0,0,0,,Who is there?"]]
        })).expect("a found subtitle track");
        let mut rt = crate::ui::downloads::testkit::view(move |s| {
            s.play(crate::Playing { media_key: "movie|x|1".into(), title: "Pilot".into(), ..Default::default() }, vec![]);
            let until = s.clock + 60.0;
            let p = s.play.as_mut().expect("a film was opened");
            (p.duration, p.offset, p.volume, p.opened) = (1000.0, 2.0, 0.5, true);
            p.shown_until = until;
            p.found = crate::found_subs::Found { of: p.item.media_key.clone(), on: Some(Arc::new(track)), ..Default::default() };
        }, crate::ui::view);
        rt.hooks.on_key_capture = Some(crate::on_key);
        rt.hooks.on_key_up_capture = Some(crate::on_key_up);
        assert!(!says(&rt, "Who is there?"), "picture={picture}: the cue at 0.5–1.5s is not up at 2.0s");
        rt.update(|s, tx| crate::ui::subs::open_panel(s, tx));
        frames(&mut rt, 12);
        assert!(rt.elements().iter().any(|e| e.key.as_deref() == Some("subtitles-later-more")), "picture={picture}: the Subtitles panel is mounted");
        assert!(says(&rt, &crate::subs::timing_words(0)), "picture={picture}: the panel starts at the file's time");
        rt.update(|_, tx| tx.focus("subtitles-later-more", true));
        frames(&mut rt, 4);
        press(&mut rt, "enter");
        frames(&mut rt, 5);
        assert_eq!(engine.how.get().later_ms, 1000, "picture={picture}: the panel sent +1s to the backend");
        let timing = rt.state.play.as_ref().map(|p| rt.state.subtitle_timing(p));
        assert_eq!(timing, Some(1000), "picture={picture}: the panel moved the timing by +1s");
        assert!(says(&rt, &crate::subs::timing_words(1000)), "picture={picture}: the panel shows the new timing");
        assert!(says(&rt, "Who is there?"), "picture={picture}: with +1s the cue at 0.5–1.5s is up at 2.0s");
    }
}

#[cfg(not(engine))]
#[test]
fn the_browser_has_no_subtitle_panel_without_an_engine() {
    use crate::ui::shortcuts::tests::frames;
    let _locale = lock_locale();
    let _rune = rune::labels::test_lock();
    let _english = English::guard();
    let mut rt = crate::ui::downloads::testkit::view(|s| {
        s.play(crate::Playing { media_key: "movie|x|1".into(), title: "Pilot".into(), ..Default::default() }, vec![]);
        let until = s.clock + 60.0;
        let p = s.play.as_mut().expect("a film was opened");
        (p.duration, p.offset, p.volume, p.opened) = (1000.0, 2.0, 0.5, true);
        p.shown_until = until;
    }, crate::ui::view);
    rt.update(|s, _| {
        let p = s.play.as_ref().expect("a film is open");
        assert!(crate::ui::shortcuts::video(p).is_none(), "the browser has no player backend");
        assert!(crate::ui::subs::panel(s, p, 412.0, 915.0, 0.0, 0.0, 0.0).is_none(), "there is no timing panel without a backend");
    });
    rt.update(|s, tx| crate::ui::subs::open_panel(s, tx));
    frames(&mut rt, 12);
    assert!(!rt.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| matches!(k, "subtitles-panel" | "subtitles-later" | "subtitles-later-more"))),
        "the browser path must not mount subtitle timing controls without a backend");
}
