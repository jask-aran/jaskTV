//! Messages core sends to people, each with a code the app's catalogue can translate and the English words older
//! clients still read. Codes are stable `area.reason` strings frozen by [`CODES`]: every one has a `core.<code>` entry
//! in all five locales of clients/rune/i18n/core.
use serde_json::{json, Value};

macro_rules! codes {
    ($($name:ident => $code:literal),* $(,)?) => {
        $(pub const $name: &str = $code;)*
        /// Every code core may send, for the catalogue check in the tests below.
        pub const CODES: &[&str] = &[$($code),*];
    };
}

codes!(
    PROFILE_LANGUAGE => "profile.language",
    NOTICE_STARTING => "notice.starting",
    NOTICE_EPISODE_OUT => "notice.episode_out",
    NOTICE_EPISODE_GENERIC_OUT => "notice.episode_generic_out",
    NOTICE_EPISODE_READY => "notice.episode_ready",
    NOTICE_NEW_EPISODE => "notice.new_episode",
    SUBTITLES_OFF => "subtitles.off",
    SUBTITLES_NO_KEY => "subtitles.no_key",
    SUBTITLES_OFFLINE => "subtitles.offline",
    SUBTITLES_BUSY => "subtitles.busy",
    SUBTITLES_LIMIT => "subtitles.limit",
    SUBTITLES_LIMIT_SIGN_IN => "subtitles.limit_sign_in",
    SUBTITLES_SIGN_IN => "subtitles.sign_in",
    SUBTITLES_KEY => "subtitles.key",
    SUBTITLES_GONE => "subtitles.gone",
    SUBTITLES_LETTERS => "subtitles.letters",
    SUBTITLES_BROKEN => "subtitles.broken",
    SUBTITLES_SIGN_IN_REQUIRED => "subtitles.sign_in_required",
    API_NO_SUCH_API => "api.no_such_api",
    API_NOT_FOUND => "api.not_found",
    API_EXPECTED_BODY => "api.expected_body",
    DOWNLOADS_NONE => "downloads.none",
    DOWNLOADS_SERVER_ONLY => "downloads.server_only",
    DOWNLOADS_SEND_DOWNLOADED_ONLY => "downloads.send_downloaded_only",
    DOWNLOADS_ON_SERVER => "downloads.on_server",
    JELLYFIN_START_FAILED => "jellyfin.start_failed",
    JELLYFIN_SEARCH_FAILED => "jellyfin.search_failed",
    LIVE_CHANNELS_READING => "live.channels_reading",
    MANAGE_DEVICE_REVOKED => "manage.device_revoked",
    MANAGE_DEVICE_GONE => "manage.device_gone",
    MANAGE_UNSUPPORTED => "manage.unsupported",
    MANAGE_HOME_UNREACHABLE => "manage.home_unreachable",
    MANAGE_TMDB_KEY_MISSING => "manage.tmdb_key_missing",
    MANAGE_TMDB_UNREACHABLE => "manage.tmdb_unreachable",
    MANAGE_FOLDER_RELATIVE => "manage.folder_relative",
    MANAGE_STARTER_SITES => "manage.starter_sites",
    MEDIA_SERVER_UNKNOWN => "media_server.unknown",
    PHONE_FORM_COULDNT_OPEN => "phone_form.couldnt_open",
    PHONE_FORM_NOT_RECEIVED => "phone_form.not_received",
    PHONE_FORM_FAILED => "phone_form.failed",
    PHONE_FORM_MDBLIST_KEY => "phone_form.mdblist_key",
);

/// A message core hands to an app: its stable code and the English words an old client shows as they are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Msg {
    pub code: &'static str,
    pub fallback: String,
}

impl Msg {
    /// A message with `fallback` as its English wording; the same text as the catalogue's en entry.
    pub fn new(code: &'static str, fallback: impl Into<String>) -> Self {
        Msg { code, fallback: fallback.into() }
    }

    /// The refusal shape the app reads: `error` for old clients, `code` for translated ones.
    pub fn value(&self) -> Value { value(self.code, self.fallback.as_str()) }
}

impl std::fmt::Display for Msg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.fallback) }
}

impl From<Msg> for String {
    fn from(msg: Msg) -> Self { msg.fallback }
}

/// The catalogue key for a core code, as clients/rune/i18n/core spells it.
pub fn key(code: &str) -> String { format!("core.{code}") }

/// An error answer: the English text stays in `error`, with its stable `code` beside it.
pub fn value(code: &str, text: impl Into<String>) -> Value {
    let text: String = text.into();
    let mut answer = json!({ "error": text });
    answer["code"] = json!(code);
    answer
}

/// A note answer in the same shape, for the few routes that answer `note` rather than `error`.
pub fn note(code: &str, text: impl Into<String>) -> Value {
    let text: String = text.into();
    let mut answer = json!({ "note": text });
    answer["code"] = json!(code);
    answer
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeSet;
    use std::path::Path;

    #[test]
    fn a_coded_message_keeps_its_english_words_beside_its_code() {
        assert_eq!(value("sample.code", "Something went wrong."), json!({ "error": "Something went wrong.", "code": "sample.code" }));
        assert_eq!(Msg::new("sample.code", "Something went wrong.").value(), value("sample.code", "Something went wrong."));
        assert_eq!(note("sample.note", "Trying now."), json!({ "note": "Trying now.", "code": "sample.note" }));
        assert_eq!(Msg::new("sample.code", "Something went wrong.").to_string(), "Something went wrong.");
        assert_eq!(String::from(Msg::new("sample.code", "Something went wrong.")), "Something went wrong.");
    }

    fn missing(codes: &[&str], messages: &serde_json::Map<String, Value>) -> BTreeSet<String> {
        codes.iter().filter(|code| {
            let name = format!("core.{code}");
            messages.get(name.as_str()).and_then(Value::as_str).is_none_or(str::is_empty)
        }).map(|code| (*code).to_owned()).collect()
    }

    #[test]
    fn every_core_code_has_a_message_in_all_five_locales() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../clients/rune/i18n/core");
        for locale in ["en", "es", "fr", "de", "pt-BR"] {
            let path = dir.join(format!("{locale}.json"));
            let raw = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
            let json: Value = serde_json::from_str(&raw).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()));
            let messages = json.as_object().unwrap_or_else(|| panic!("{} is not an object", path.display()));
            let absent = missing(CODES, messages);
            assert!(absent.is_empty(), "{locale} is missing core.<code> for {absent:?}");
        }
        let absent = missing(&["not.yet.a.code"], &serde_json::Map::new());
        assert!(absent.contains("not.yet.a.code"), "the check reports a missing code");
    }

    #[test]
    fn the_core_codes_are_distinct() {
        let unique: BTreeSet<&str> = CODES.iter().copied().collect();
        assert_eq!(unique.len(), CODES.len(), "a code is listed twice");
    }

    #[test]
    fn the_spanish_and_german_manage_messages_use_the_app_names_for_home_server_and_services() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../clients/rune/i18n/core");
        let entry = |locale: &str, key: &str| -> String {
            let raw = std::fs::read_to_string(dir.join(format!("{locale}.json"))).unwrap();
            let json: Value = serde_json::from_str(&raw).unwrap();
            json.get(key).and_then(Value::as_str).unwrap().to_owned()
        };
        let es = entry("es", "core.manage.home_unreachable");
        assert_eq!(es, "El servidor doméstico no respondió. Puede estar apagado o necesitar una actualización.");
        let de = entry("de", "core.manage.tmdb_key_missing");
        assert_eq!(de, "Füge zuerst einen TMDB-Schlüssel unter Playlists und Dienste hinzu.");
    }
}
