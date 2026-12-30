//! The app's side of the language choice: a profile's language comes from core with the other profile fields and wins
//! while that profile is active. This device's own choice stays in Prefs.language (written only by set_language), while
//! profile languages are cached by id in Prefs for first paint and offline use. A change applies at once and is sent to
//! the profile through the existing /api/profiles route.

use serde_json::Value;

use crate::i18n::{self, Key, LanguagePref};
use crate::State;

impl State {
    /// Applies the active profile's language from an /api/profiles answer, caching an explicit choice by profile id
    /// for startup; Auto, an old core and a dropped profile record clear that entry and resolve from this device's own
    /// choice in Prefs, which a profile never overwrites. Deleted profiles' cached entries are dropped too.
    pub(crate) fn apply_profile_language(&mut self, v: &Value, tx: &mut rune::Tx) {
        let active = v["profiles"].as_array().and_then(|all| all.iter().find(|p| p["active"] == true));
        let explicit = active
            .and_then(|p| p["language"].as_str())
            .and_then(LanguagePref::parse)
            .filter(|pref| *pref != LanguagePref::Auto);
        let id = active.and_then(|p| p["id"].as_str()).unwrap_or("main");
        let mut changed = false;
        if let Some(all) = v["profiles"].as_array() {
            let ids: Vec<&str> = all.iter().filter_map(|p| p["id"].as_str()).collect();
            if ids.len() == all.len() && !ids.is_empty() {
                let before = self.prefs.profile_languages.len();
                self.prefs.profile_languages.retain(|profile, _| ids.contains(&profile.as_str()));
                changed |= self.prefs.profile_languages.len() != before;
            }
        }
        if active.is_some() {
            changed |= self.prefs.remember_profile_language(id, explicit.unwrap_or(LanguagePref::Auto));
        }
        if changed {
            self.save_prefs_checked();
        }
        let pref = explicit.unwrap_or_else(|| LanguagePref::parse(&self.prefs.language).unwrap_or_default());
        if i18n::install(pref) {
            tx.instant();
        }
    }

    /// Chooses the language at once for this device, caches it in Prefs and writes it to the active profile in core.
    /// Older cores refuse the new body: the local choice stays and a short note says it did not reach the profile.
    pub(crate) fn set_language(&mut self, pref: LanguagePref, tx: &mut rune::Tx) {
        let id = self.profile().map_or_else(|| "main".to_owned(), |p| p.id.clone());
        self.prefs.language = pref.code().to_owned();
        self.prefs.remember_profile_language(&id, pref);
        self.save_prefs_checked();
        i18n::install(pref);
        let body = serde_json::json!({ "id": id, "language": pref.code() }).to_string();
        crate::net::post_then(&self.handle, "/api/profiles", body, |s: &mut State, r, tx| {
            s.take_language_reply(r);
            tx.instant();
        });
        tx.instant();
    }

    /// A failed profile write keeps the local choice; a known core code is shown in the active language, an old core's
    /// English error as the catalogue's short "Failed" note.
    fn take_language_reply(&mut self, r: Result<Value, String>) {
        let note = match r {
            Ok(v) if v["error"].is_null() => None,
            Ok(v) if v["code"].is_string() => core_message(&v).or_else(|| Some(crate::t!("Failed").to_owned())),
            Ok(_) | Err(_) => Some(crate::t!("Failed").to_owned()),
        };
        if let Some(note) = note {
            self.prefs_note = Some(note);
        }
    }
}

/// A core message in the active language by its stable code, walking to English for an untranslated key; an unknown or
/// missing code falls back to the English "error" text core sent beside it.
pub(crate) fn core_message(v: &Value) -> Option<String> {
    if let Some(code) = v["code"].as_str().filter(|code| !code.is_empty()) {
        let name = format!("core.{code}");
        if rune_i18n::find(crate::i18n::KEYS, &name).is_some() {
            return Some(i18n::text(Key::named(crate::i18n::KEYS, &name)).to_owned());
        }
    }
    v["error"].as_str().filter(|error| !error.is_empty()).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefs::Prefs;
    use rune::{App, AppSpec};

    struct RestoreEnglish;

    impl RestoreEnglish {
        fn new() -> Self {
            crate::i18n::install(LanguagePref::En);
            RestoreEnglish
        }
    }

    impl Drop for RestoreEnglish {
        fn drop(&mut self) { crate::i18n::install(LanguagePref::En); }
    }

    /// Points net posts at a refused port and holds net's test lock until the manual server is cleared.
    struct ManualOffline { _lock: std::sync::MutexGuard<'static, ()> }

    impl ManualOffline {
        fn new() -> Self {
            let lock = crate::net::test_lock();
            crate::net::set_manual_here("http://127.0.0.1:1".into(), String::new());
            ManualOffline { _lock: lock }
        }
    }

    impl Drop for ManualOffline {
        fn drop(&mut self) { crate::net::clear_manual_here(); }
    }

    fn runtime(pref: &str, fill: impl FnOnce(&mut State)) -> rune::Runtime<State> {
        let size = (900.0, 700.0);
        let app = App::new(AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), Prefs { welcomed: true, language: pref.into(), ..Default::default() }, None, true, true);
        fill(&mut s);
        rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0))
    }

    fn fresh_runtime(prefs: Prefs) -> rune::Runtime<State> {
        crate::i18n::install(prefs.startup_language());
        let size = (900.0, 700.0);
        let app = App::new(AppSpec::without_init("t", size, crate::ui::view));
        let s = crate::first_state(app.handle(), prefs, None, true, true);
        rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0))
    }

    #[test]
    fn an_explicit_profile_language_wins_while_active_and_a_dropped_record_falls_back_to_device_prefs() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        let _restore = RestoreEnglish::new();
        let mut rt = runtime("es", |_| {});
        rt.update(|s, tx| {
            s.apply_profile_language(&serde_json::json!({ "profiles": [{ "id": "main", "active": true, "language": "fr" }] }), tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("es", "fr"), "the profile wins without rewriting the device choice");
        });
        assert_eq!(crate::t!("Close"), "Fermer", "the visible strings follow the profile");
        rt.update(|s, tx| {
            // A dropped "pr" record reads Auto from core; the device's own choice takes over again.
            s.apply_profile_language(&serde_json::json!({ "profiles": [{ "id": "main", "active": true, "language": "auto" }] }), tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("es", "es"));
            s.apply_profile_language(&serde_json::json!({ "profiles": [{ "id": "main", "active": true, "language": "fr" }] }), tx);
            // An older core sends no language field at all: the same fallback.
            s.apply_profile_language(&serde_json::json!({ "profiles": [{ "id": "main", "active": true }] }), tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("es", "es"));
        });
        assert_eq!(crate::t!("Close"), "Cerrar");
    }

    #[test]
    fn switching_to_an_auto_profile_returns_to_the_device_choice() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        let _restore = RestoreEnglish::new();
        // A German phone on Auto (its resolved device choice is "de").
        let mut rt = runtime("de", |_| {});
        rt.update(|s, tx| {
            s.apply_profile_language(&serde_json::json!({ "profiles": [
                { "id": "a", "active": true, "language": "fr" },
                { "id": "b", "active": false, "language": "auto" }
            ] }), tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("de", "fr"));
        });
        assert_eq!(crate::t!("Close"), "Fermer");
        rt.update(|s, tx| {
            s.apply_profile_language(&serde_json::json!({ "profiles": [
                { "id": "a", "active": false, "language": "fr" },
                { "id": "b", "active": true, "language": "auto" }
            ] }), tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("de", "de"), "an Auto profile follows the device's own choice");
        });
        assert_eq!(crate::t!("Close"), "Schließen");
    }

    #[test]
    fn an_auto_device_choice_returns_after_a_profile_on_an_explicit_language() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        let _restore = RestoreEnglish::new();
        crate::i18n::install(LanguagePref::Auto);
        let device = crate::i18n::tag();
        let mut rt = runtime("auto", |_| {});
        rt.update(|s, tx| {
            s.apply_profile_language(&serde_json::json!({ "profiles": [
                { "id": "a", "active": true, "language": "fr" },
                { "id": "b", "active": false, "language": "auto" }
            ] }), tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("auto", "fr"));
            s.apply_profile_language(&serde_json::json!({ "profiles": [
                { "id": "a", "active": false, "language": "fr" },
                { "id": "b", "active": true, "language": "auto" }
            ] }), tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("auto", device));
        });
    }

    #[test]
    fn an_explicit_profile_language_survives_an_offline_restart_while_auto_returns_to_the_device_choice() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        let _restore = RestoreEnglish::new();
        let saved = std::sync::Arc::new(std::sync::Mutex::new(None::<Prefs>));
        let mut rt = runtime("de", |_| {});
        let out = saved.clone();
        rt.update(move |s, tx| {
            s.apply_profile_language(&serde_json::json!({ "profiles": [
                { "id": "a", "active": true, "language": "fr" },
                { "id": "b", "active": false, "language": "auto" }
            ] }), tx);
            *out.lock().unwrap() = Some(s.prefs.clone());
        });
        drop(rt);
        let saved = saved.lock().unwrap().take().unwrap();
        assert_eq!((saved.language.as_str(), saved.active_profile.as_str()), ("de", "a"));
        assert_eq!(saved.profile_languages.get("a").map(String::as_str), Some("fr"));
        let round_trip = |p: &Prefs| {
            let mut restored: Prefs = serde_json::from_slice(&serde_json::to_vec_pretty(p).unwrap()).unwrap();
            restored.normalize();
            restored
        };
        let restored = round_trip(&saved);
        assert_eq!(restored.startup_language(), LanguagePref::Fr);
        // Core is unreachable at startup: a fresh State comes up in profile A's cached language.
        let mut rt = fresh_runtime(restored);
        assert_eq!((crate::i18n::tag(), crate::t!("Close")), ("fr", "Fermer"));
        let next = std::sync::Arc::new(std::sync::Mutex::new(None::<Prefs>));
        let out = next.clone();
        rt.update(move |s, tx| {
            s.apply_profile_language(&serde_json::json!({ "profiles": [
                { "id": "a", "active": false, "language": "fr" },
                { "id": "b", "active": true, "language": "auto" }
            ] }), tx);
            *out.lock().unwrap() = Some(s.prefs.clone());
        });
        drop(rt);
        assert_eq!(crate::i18n::tag(), "de", "Auto profile B resolves to the device choice");
        let next = next.lock().unwrap().take().unwrap();
        assert_eq!((next.language.as_str(), next.active_profile.as_str()), ("de", "b"));
        assert_eq!(next.profile_languages.get("a").map(String::as_str), Some("fr"), "A stays cached for when it returns");
        assert_eq!(next.profile_languages.get("b"), None, "Auto clears profile B's cache entry");
        let restored = round_trip(&next);
        assert_eq!(restored.startup_language(), LanguagePref::De);
        let mut rt = fresh_runtime(restored);
        assert_eq!((crate::i18n::tag(), crate::t!("Close")), ("de", "Schließen"));
        rt.update(|s, tx| {
            // A deleted profile's cached language goes with it.
            s.apply_profile_language(&serde_json::json!({ "profiles": [{ "id": "b", "active": true, "language": "auto" }] }), tx);
            assert_eq!(s.prefs.profile_languages.get("a"), None);
        });
    }

    #[test]
    fn set_language_updates_prefs_and_the_catalogue_at_once() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        let _offline = ManualOffline::new();
        let _restore = RestoreEnglish::new();
        let mut rt = runtime("auto", |_| {});
        rt.update(|s, tx| {
            s.set_language(LanguagePref::De, tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("de", "de"));
            assert_eq!(s.prefs.profile_languages.get("main").map(String::as_str), Some("de"));
        });
        assert_eq!(crate::t!("Close"), "Schließen");
        rt.update(|s, tx| {
            s.set_language(LanguagePref::Auto, tx);
            assert_eq!((s.prefs.startup_language(), s.prefs.profile_languages.get("main").map(String::as_str)), (LanguagePref::Auto, None));
            s.set_language(LanguagePref::En, tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("en", "en"));
            assert_eq!(s.prefs.profile_languages.get("main").map(String::as_str), Some("en"));
        });
        assert_eq!(crate::t!("Close"), "Close");
    }

    #[test]
    fn a_core_message_follows_the_active_language_and_falls_back_to_english() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        let _restore = RestoreEnglish::new();
        let refused = serde_json::json!({ "error": "fallback English", "code": "profile.language" });
        assert_eq!(core_message(&refused).as_deref(), Some("That isn’t a language this version has."));
        crate::i18n::install(LanguagePref::Fr);
        assert_eq!(core_message(&refused).as_deref(), Some("Ce n’est pas une langue de cette version."));
        assert_eq!(core_message(&serde_json::json!({ "error": "old core" })).as_deref(), Some("old core"));
        assert_eq!(core_message(&serde_json::json!({ "error": "old core", "code": "unknown.code" })).as_deref(), Some("old core"));
        assert_eq!(core_message(&serde_json::json!({})), None);
    }

    #[test]
    fn a_failed_profile_write_keeps_the_local_choice_and_shows_a_short_note() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        let _offline = ManualOffline::new();
        let _restore = RestoreEnglish::new();
        let mut rt = runtime("auto", |_| {});
        rt.update(|s, tx| {
            s.set_language(LanguagePref::Es, tx);
            s.take_language_reply(Ok(serde_json::json!({ "error": "That isn’t a language this version has.", "code": "profile.language" })));
            assert_eq!(s.prefs_note.as_deref(), Some("Ese no es un idioma de esta versión."));
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("es", "es"), "the local choice stays");
            s.prefs_note = None;
            s.take_language_reply(Ok(serde_json::json!({ "error": "Give it a name." })));
            assert_eq!(s.prefs_note.as_deref(), Some("Error"), "an old core's refusal is a short translated note");
        });
    }
}
