//! The app's side of the language choice: a profile's language comes from core with the other profile fields, is
//! cached in this device's settings for first paint and offline use, and a change applies at once and is sent to the
//! profile through the existing /api/profiles route.

use serde_json::Value;

use crate::i18n::{self, Key, LanguagePref};
use crate::State;

impl State {
    /// Applies the active profile's language from an /api/profiles answer. An explicit profile choice wins and is cached
    /// in Prefs; Auto, an old core and a dropped profile record leave this device's cached choice in place.
    pub(crate) fn apply_profile_language(&mut self, v: &Value, tx: &mut rune::Tx) {
        let explicit = v["profiles"]
            .as_array()
            .and_then(|all| all.iter().find(|p| p["active"] == true))
            .and_then(|p| p["language"].as_str())
            .and_then(LanguagePref::parse)
            .filter(|pref| *pref != LanguagePref::Auto);
        let pref = explicit.unwrap_or_else(|| LanguagePref::parse(&self.prefs.language).unwrap_or_default());
        let code = pref.code();
        let cached = self.prefs.language != code;
        if cached {
            self.prefs.language = code.to_owned();
            self.save_prefs_checked();
        }
        if i18n::install(pref) || cached {
            tx.instant();
        }
    }

    /// Chooses the language at once for this device, caches it in Prefs and writes it to the active profile in core.
    /// Older cores refuse the new body: the local choice stays and a short note says it did not reach the profile.
    pub(crate) fn set_language(&mut self, pref: LanguagePref, tx: &mut rune::Tx) {
        self.prefs.language = pref.code().to_owned();
        self.save_prefs_checked();
        i18n::install(pref);
        let id = self.profile().map_or_else(|| "main".to_owned(), |p| p.id.clone());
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

    static LOCALE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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

    fn runtime(pref: &str, fill: impl FnOnce(&mut State)) -> rune::Runtime<State> {
        let size = (900.0, 700.0);
        let app = App::new(AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), Prefs { welcomed: true, language: pref.into(), ..Default::default() }, None, true, true);
        fill(&mut s);
        rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0))
    }

    #[test]
    fn an_explicit_profile_language_wins_and_a_dropped_record_falls_back_to_device_prefs() {
        let _lock = LOCALE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = RestoreEnglish::new();
        let mut rt = runtime("en", |_| {});
        rt.update(|s, tx| {
            s.apply_profile_language(&serde_json::json!({ "profiles": [{ "id": "main", "active": true, "language": "fr" }] }), tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("fr", "fr"));
        });
        assert_eq!(crate::t!("Close"), "Fermer", "the visible strings follow the profile");
        rt.update(|s, tx| {
            s.prefs.language = "es".into();
            // A dropped "pr" record reads Auto from core; the device's cached choice stays.
            s.apply_profile_language(&serde_json::json!({ "profiles": [{ "id": "main", "active": true, "language": "auto" }] }), tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("es", "es"));
            // An older core sends no language field at all: the same fallback.
            s.apply_profile_language(&serde_json::json!({ "profiles": [{ "id": "main", "active": true }] }), tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("es", "es"));
        });
        assert_eq!(crate::t!("Close"), "Cerrar");
    }

    #[test]
    fn set_language_updates_prefs_and_the_catalogue_at_once() {
        let _lock = LOCALE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = RestoreEnglish::new();
        // Refuse the profile write at once instead of touching anything on a developer's localhost.
        crate::net::set_manual("http://127.0.0.1:1".into(), String::new());
        let mut rt = runtime("auto", |_| {});
        rt.update(|s, tx| {
            s.set_language(LanguagePref::De, tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("de", "de"));
        });
        assert_eq!(crate::t!("Close"), "Schließen");
        rt.update(|s, tx| {
            s.set_language(LanguagePref::En, tx);
            assert_eq!((s.prefs.language.as_str(), crate::i18n::tag()), ("en", "en"));
        });
        crate::net::clear_manual();
    }

    #[test]
    fn a_core_message_follows_the_active_language_and_falls_back_to_english() {
        let _lock = LOCALE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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
        let _lock = LOCALE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = RestoreEnglish::new();
        crate::net::set_manual("http://127.0.0.1:1".into(), String::new());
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
        crate::net::clear_manual();
    }
}
