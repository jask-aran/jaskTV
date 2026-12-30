//! The app's words in its five languages (en, es, fr, de, pt-BR), generated at build time from `i18n/` into flat blobs by
//! Rune's `rune-i18n`. Plain labels use their English text as the key; templates, plurals and names use symbolic keys.
//! Lookups happen only while a view is built, never in paint, poll or animation code, and a language change invalidates
//! the Rune scopes that read one.

use core::fmt::Display;
use rune_i18n::I18n;
pub use rune_i18n::{Arg, Key, PluralKey};
use std::sync::OnceLock;

include!(concat!(env!("OUT_DIR"), "/i18n.rs"));

static I18N: I18n = I18n::new(&CATALOG);
static SYSTEM_LANGUAGES: OnceLock<Vec<String>> = OnceLock::new();

#[cfg(test)]
thread_local! {
    /// A test thread has its own language, so tests running side by side never read one another's words.
    static THREAD_I18N: I18n = I18n::new(&CATALOG);
}

/// Runs `f` on the translator in use: the thread's under test, the app's otherwise.
#[cfg(test)]
fn active<R>(f: impl FnOnce(&I18n) -> R) -> R { THREAD_I18N.with(f) }

#[cfg(not(test))]
fn active<R>(f: impl FnOnce(&I18n) -> R) -> R { f(&I18N) }

/// Switches the translator in use. Tests only change their own thread; the app changes its catalogue.
fn set_active_locale(index: usize) -> bool {
    #[cfg(test)]
    { active(|i18n| i18n.set_locale(index)) }
    #[cfg(not(test))]
    { I18N.set_locale(index) }
}

const KEY_LANGUAGE_AUTO: Key = Key::named(KEYS, "language.auto");
const NEGOTIATED: [&str; 4] = ["en", "es", "fr", "de"];

/// A plain label from the catalogue, keyed by its English text; an unknown key fails the build in a const.
#[macro_export]
macro_rules! t {
    ($key:literal) => {{
        const KEY: $crate::i18n::Key = $crate::i18n::Key::named($crate::i18n::KEYS, $key);
        $crate::i18n::text(KEY)
    }};
}

/// A template key with named placeholders: `tf!("label.about", "app" => "zedTV")`.
#[macro_export]
macro_rules! tf {
    ($key:literal $(, $name:literal => $value:expr)* $(,)?) => {{
        const KEY: $crate::i18n::Key = $crate::i18n::Key::named($crate::i18n::KEYS, $key);
        $crate::i18n::format(KEY, &[$(( $name, &$value as &dyn ::core::fmt::Display )),*])
    }};
}

/// A plural base with its count and optional named placeholders: `tp!("label.moreNestedLines", n)`.
#[macro_export]
macro_rules! tp {
    ($base:literal, $count:expr $(, $name:literal => $value:expr)* $(,)?) => {{
        const KEY: $crate::i18n::PluralKey = $crate::i18n::PluralKey::named($crate::i18n::PLURALS, $base);
        $crate::i18n::plural_format(KEY, ($count) as u64, &[$(( $name, &$value as &dyn ::core::fmt::Display )),*])
    }};
    ($base:literal, $count:expr, $args:expr $(,)?) => {{
        const KEY: $crate::i18n::PluralKey = $crate::i18n::PluralKey::named($crate::i18n::PLURALS, $base);
        $crate::i18n::plural_format(KEY, ($count) as u64, $args)
    }};
}

/// The language someone chose. Auto follows the device's first supported language; explicit English is kept even on a
/// phone that speaks French. `code` is what profiles and Prefs store; `label` is what a language picker shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LanguagePref {
    #[default]
    Auto,
    En,
    Es,
    Fr,
    De,
    PtBr,
}

impl LanguagePref {
    /// Reads a stored code (case-insensitive; `pt_br` is accepted as `pt-BR`); anything else is None.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.eq_ignore_ascii_case("auto") {
            Some(Self::Auto)
        } else if text.eq_ignore_ascii_case("en") {
            Some(Self::En)
        } else if text.eq_ignore_ascii_case("es") {
            Some(Self::Es)
        } else if text.eq_ignore_ascii_case("fr") {
            Some(Self::Fr)
        } else if text.eq_ignore_ascii_case("de") {
            Some(Self::De)
        } else if text.eq_ignore_ascii_case("pt-BR") || text.eq_ignore_ascii_case("pt_BR") {
            Some(Self::PtBr)
        } else {
            None
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::En => "en",
            Self::Es => "es",
            Self::Fr => "fr",
            Self::De => "de",
            Self::PtBr => "pt-BR",
        }
    }

    /// The picker's name for this choice: each language in its own words, Auto in the current language.
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => text(KEY_LANGUAGE_AUTO),
            Self::En => "English",
            Self::Es => "Español",
            Self::Fr => "Français",
            Self::De => "Deutsch",
            Self::PtBr => "Português (Brasil)",
        }
    }

    /// Beta languages are marked in the picker; their translations still need a native reader's pass.
    pub fn beta(self) -> bool {
        !matches!(self, Self::Auto | Self::En)
    }
}

/// Index in the generated catalogue for `pref` resolved against the device's preferred tags, most wanted first.
/// Auto takes Brazilian Portuguese only for `pt-BR` or bare `pt`; `pt-PT` falls through to the next supported tag,
/// then English. Explicit choices never look at the device's languages.
pub fn resolve(pref: LanguagePref, preferred: &[String]) -> usize {
    if pref != LanguagePref::Auto {
        return pref_index(pref);
    }
    for tag in preferred {
        match portuguese_region(tag) {
            Some(true) => return pref_index(LanguagePref::PtBr),
            Some(false) => continue,
            None => {}
        }
        if let Some(index) = rune_i18n::negotiate(std::iter::once(tag.as_str()), &NEGOTIATED) {
            if let Some(locale) = I18N.find_locale(NEGOTIATED[index]) {
                return locale;
            }
        }
    }
    pref_index(LanguagePref::En)
}

fn pref_index(pref: LanguagePref) -> usize {
    let id = match pref {
        LanguagePref::Auto | LanguagePref::En => "en",
        LanguagePref::Es => "es",
        LanguagePref::Fr => "fr",
        LanguagePref::De => "de",
        LanguagePref::PtBr => "pt-BR",
    };
    I18N.find_locale(id).unwrap_or(0)
}

/// None unless the tag's language is Portuguese; Some(true) for `pt-BR` or bare `pt` (with script or extensions),
/// Some(false) for another region such as `pt-PT`.
fn portuguese_region(tag: &str) -> Option<bool> {
    let mut parts = tag.trim().split(['-', '_']).filter(|part| !part.is_empty());
    if !parts.next().is_some_and(|part| part.eq_ignore_ascii_case("pt")) {
        return None;
    }
    let mut rest = parts.peekable();
    if rest.peek().is_some_and(|part| part.len() == 4 && part.bytes().all(|b| b.is_ascii_alphabetic())) {
        rest.next();
    }
    match rest.next() {
        None => Some(true),
        Some(region) if region.len() == 2 && region.bytes().all(|b| b.is_ascii_alphabetic()) => {
            Some(region.eq_ignore_ascii_case("BR"))
        }
        Some(region) if region.len() == 3 && region.bytes().all(|b| b.is_ascii_digit()) => Some(false),
        Some(_) => Some(true),
    }
}

/// Applies `pref` to the catalogue, Rune's own labels and Rune's locale. Returns whether the active locale changed.
/// Auto reads the OS's language list here once; explicit choices never ask it.
pub fn install(pref: LanguagePref) -> bool {
    let index = match pref {
        LanguagePref::Auto => resolve(pref, SYSTEM_LANGUAGES.get_or_init(rune_i18n::system_languages)),
        _ => resolve(pref, &[]),
    };
    let changed = set_active_locale(index);
    rune::labels::set_locale(tag());
    rune::set_labels(|label| rune_label(label));
    changed
}

/// The active locale's BCP 47 tag (`en`, `es`, `fr`, `de`, `pt-BR`), for `.lang(...)` and subtitle searches.
pub fn tag() -> &'static str {
    active(|i18n| i18n.info().tag())
}

/// The message for `key` in the active locale, walking its BCP 47 parents and the source locale on a miss.
pub fn text(key: Key) -> &'static str {
    active(|i18n| i18n.text(key))
}

/// The message for `key` with its `{{name}}` placeholders filled.
pub fn format(key: Key, args: &[(&str, &dyn Display)]) -> String {
    active(|i18n| i18n.format(key, args))
}

/// The plural form of `base` for `count`'s CLDR category in the active locale, with placeholders filled.
pub fn plural_format(key: PluralKey, count: u64, args: &[(&str, &dyn Display)]) -> String {
    active(|i18n| i18n.plural_format(key, count, args))
}

/// The ICU MessageFormat message for `key` with typed arguments (`plural`, `select`, numbers).
pub fn format_args(key: Key, args: &[(&str, Arg<'_>)]) -> String {
    active(|i18n| i18n.format_args(key, args))
}

/// Rune's own labels in the active language. None keeps Rune's English (or the platform's words) for menu names,
/// keycaps and dictionary languages the app does not name.
pub fn rune_label(label: rune::Label<'_>) -> Option<String> {
    use rune::Label;
    Some(match label {
        Label::Cut => t!("Cut").to_owned(),
        Label::Copy => t!("Copy").to_owned(),
        Label::Paste => t!("Paste").to_owned(),
        Label::SelectAll => t!("Select All").to_owned(),
        Label::Undo => t!("Undo").to_owned(),
        Label::Redo => t!("Redo").to_owned(),
        Label::LearnSpelling => t!("Learn Spelling").to_owned(),
        Label::NoGuesses => t!("No Guesses Found").to_owned(),
        Label::Spellcheck => t!("Spellcheck").to_owned(),
        Label::SpellcheckLanguages => t!("Spellcheck Languages").to_owned(),
        Label::Language(tag) => language_name(tag)?.to_owned(),
        Label::Menu(_) | Label::Key(_) => return None,
        Label::Minimize => t!("Minimize").to_owned(),
        Label::Maximize => t!("Maximize").to_owned(),
        Label::Restore => t!("Restore").to_owned(),
        Label::Zoom => t!("Zoom").to_owned(),
        Label::Close => t!("Close").to_owned(),
        Label::BringAllToFront => t!("Bring All to Front").to_owned(),
        Label::StartDictation => t!("Start Dictation…").to_owned(),
        Label::EmojiAndSymbols => t!("Emoji & Symbols").to_owned(),
        Label::SpellingAndGrammar => t!("Spelling and Grammar").to_owned(),
        Label::CheckSpellingWhileTyping => t!("Check Spelling While Typing").to_owned(),
        Label::Substitutions => t!("Substitutions").to_owned(),
        Label::SmartQuotes => t!("Smart Quotes").to_owned(),
        Label::SmartDashes => t!("Smart Dashes").to_owned(),
        Label::TextReplacement => t!("Text Replacement").to_owned(),
        Label::About(app) => tf!("label.about", "app" => app),
        Label::Services => t!("Services").to_owned(),
        Label::Hide(app) => tf!("label.hide", "app" => app),
        Label::HideOthers => t!("Hide Others").to_owned(),
        Label::ShowAll => t!("Show All").to_owned(),
        Label::Quit(app) => tf!("label.quit", "app" => app),
        Label::MoreNestedLines(n) => tp!("label.moreNestedLines", n),
        Label::OpenLink => t!("Open Link").to_owned(),
        Label::CopyLink => t!("Copy Link").to_owned(),
        Label::SaveImageAs => t!("Save Image As…").to_owned(),
        Label::CopyImage => t!("Copy Image").to_owned(),
        Label::CopyImageAddress => t!("Copy Image Address").to_owned(),
        Label::Clear => t!("Clear").to_owned(),
        Label::CloseTab => t!("Close tab").to_owned(),
        Label::Working => t!("Working").to_owned(),
        Label::NeedsAttention => t!("Needs attention").to_owned(),
        Label::Unread => t!("Unread").to_owned(),
        Label::Failed => t!("Failed").to_owned(),
        Label::Saved => t!("Saved").to_owned(),
        Label::Loading => t!("Loading").to_owned(),
        Label::Search(Some(name)) if !name.is_empty() => tf!("label.searchNamed", "name" => name),
        Label::Search(_) => t!("Search").to_owned(),
        Label::ZoomIn => t!("Zoom in").to_owned(),
        Label::ZoomOut => t!("Zoom out").to_owned(),
        Label::ZoomToFit => t!("Zoom to fit").to_owned(),
        Label::ContextMenu => t!("Context menu").to_owned(),
        Label::MoveUp => t!("Move up").to_owned(),
        Label::MoveDown => t!("Move down").to_owned(),
        Label::PreviousMatch => t!("Previous match").to_owned(),
        Label::NextMatch => t!("Next match").to_owned(),
        Label::NoMatches => t!("No matches").to_owned(),
        Label::MatchCount(current, total) => tf!("label.matchCount", "current" => current, "total" => total),
        Label::ExpandFold(line) => tf!("label.expandFold", "line" => line),
        Label::CollapseFold(line) => tf!("label.collapseFold", "line" => line),
        Label::TextInput => t!("Text input").to_owned(),
        Label::PasswordInput => t!("Password input").to_owned(),
        Label::ResizeColumn(column) => tf!("label.resizeColumn", "column" => column),
        Label::ResizeColumnHint => t!("Drag, or use Left and Right arrow keys; Enter fits or resets").to_owned(),
        Label::Cancel => t!("Cancel").to_owned(),
        _ => return None,
    })
}

fn language_name(tag: &str) -> Option<&'static str> {
    let primary = tag.split(['-', '_']).next().unwrap_or("");
    if primary.eq_ignore_ascii_case("en") {
        Some(t!("language.name.en"))
    } else if primary.eq_ignore_ascii_case("es") {
        Some(t!("language.name.es"))
    } else if primary.eq_ignore_ascii_case("fr") {
        Some(t!("language.name.fr"))
    } else if primary.eq_ignore_ascii_case("de") {
        Some(t!("language.name.de"))
    } else if primary.eq_ignore_ascii_case("pt") {
        Some(t!("language.name.pt"))
    } else {
        None
    }
}

#[cfg(test)]
static LOCALE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Serialises tests across modules that change the process-wide locale or Rune labels.
#[cfg(test)]
pub(crate) fn lock_locale() -> std::sync::MutexGuard<'static, ()> {
    LOCALE_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune_i18n::{Catalog, LocaleInfo, Messages};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::io;
    use std::path::Path;

    const fn span(start: u32, len: u32) -> [u8; 8] {
        let start = start.to_le_bytes();
        let len = len.to_le_bytes();
        [start[0], start[1], start[2], start[3], len[0], len[1], len[2], len[3]]
    }

    struct RestoreEnglish;

    impl RestoreEnglish {
        fn new() -> Self {
            set_active_locale(0);
            Self
        }
    }

    impl Drop for RestoreEnglish {
        fn drop(&mut self) {
            set_active_locale(0);
        }
    }

    fn locale(id: &str) -> usize {
        I18N.find_locale(id).unwrap_or_else(|| panic!("locale {id} in catalogue"))
    }

    fn placeholders(message: &str) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        collect_placeholders(message, &mut names);
        names
    }

    fn collect_placeholders(text: &str, names: &mut BTreeSet<String>) {
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] != b'{' {
                i += 1;
                continue;
            }
            if bytes.get(i + 1) == Some(&b'{') {
                if let Some(close) = text[i + 2..].find("}}") {
                    let name = text[i + 2..i + 2 + close].trim();
                    if !name.is_empty() {
                        names.insert(name.to_owned());
                    }
                    i += close + 4;
                    continue;
                }
            }
            let mut name_start = i + 1;
            while name_start < bytes.len() && bytes[name_start].is_ascii_whitespace() {
                name_start += 1;
            }
            let mut j = name_start;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            let name = &text[name_start..j];
            if name.is_empty() {
                i += 1;
                continue;
            }
            names.insert(name.to_owned());
            let Some(close) = find_matching_brace(text, i) else { break };
            let mut k = j;
            while k < close && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if bytes.get(k) == Some(&b',') {
                k += 1;
                while k < close && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                let kind_start = k;
                while k < close && (bytes[k].is_ascii_alphanumeric() || bytes[k] == b'_') {
                    k += 1;
                }
                let kind = &text[kind_start..k];
                if matches!(kind, "plural" | "selectordinal" | "select") {
                    while k < close {
                        while k < close && (bytes[k].is_ascii_whitespace() || bytes[k] == b',') {
                            k += 1;
                        }
                        if k >= close {
                            break;
                        }
                        while k < close && !bytes[k].is_ascii_whitespace() && bytes[k] != b'{' {
                            k += 1;
                        }
                        while k < close && bytes[k].is_ascii_whitespace() {
                            k += 1;
                        }
                        if k < close && bytes[k] == b'{' {
                            let Some(branch_end) = find_matching_brace(text, k) else { break };
                            collect_placeholders(&text[k + 1..branch_end], names);
                            k = branch_end + 1;
                        } else {
                            k += 1;
                        }
                    }
                }
            }
            i = close + 1;
        }
    }

    fn find_matching_brace(text: &str, open: usize) -> Option<usize> {
        let mut depth = 0usize;
        for (index, &byte) in text.as_bytes().iter().enumerate().skip(open) {
            match byte {
                b'{' => depth = depth.saturating_add(1),
                b'}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some(index);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn check_messages(source: &BTreeMap<String, String>, locale: &str, messages: &BTreeMap<String, String>) -> Vec<String> {
        let mut issues = Vec::new();
        for (key, english) in source {
            match messages.get(key) {
                None => issues.push(format!("{locale}: missing key {key}")),
                Some(translated) => {
                    let want = placeholders(english);
                    let have = placeholders(translated);
                    if want != have {
                        issues.push(format!("{locale}: placeholder mismatch for {key}: expected {want:?}, found {have:?}"));
                    }
                }
            }
        }
        for key in messages.keys() {
            if !source.contains_key(key) {
                issues.push(format!("{locale}: extra key {key}"));
            }
        }
        issues
    }

    #[test]
    fn every_locale_parses_and_matches_the_source_keys() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("i18n");
        let manifest: serde_json::Value = serde_json::from_str(&fs::read_to_string(dir.join("locales.json")).expect("read locales.json"))
            .expect("parse locales.json");
        let layers: Vec<String> = manifest["layers"]
            .as_array()
            .expect("layers array")
            .iter()
            .map(|layer| layer.as_str().expect("layer name").to_owned())
            .collect();
        assert_eq!(
            layers.iter().map(String::as_str).collect::<Vec<_>>(),
            vec!["meta", "app", "settings", "player", "core", "chrome", "manage", "live", "devices", "os", "android", "web"]
        );
        let locales: Vec<(String, String)> = manifest["locales"]
            .as_array()
            .expect("locales array")
            .iter()
            .map(|entry| (entry["id"].as_str().expect("locale id").to_owned(), entry["tag"].as_str().expect("locale tag").to_owned()))
            .collect();
        assert_eq!(
            locales.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec!["en", "es", "fr", "de", "pt-BR"]
        );
        assert_eq!(I18N.locales().len(), locales.len());
        for (index, (id, tag)) in locales.iter().enumerate() {
            assert_eq!(I18N.locales()[index].id(), id.as_str());
            assert_eq!(I18N.locales()[index].tag(), tag.as_str());
        }

        let mut merged: Vec<BTreeMap<String, String>> = Vec::new();
        for (id, _) in &locales {
            let mut messages = BTreeMap::new();
            for layer in &layers {
                let path = dir.join(layer).join(format!("{id}.json"));
                let raw = match fs::read_to_string(&path) {
                    Ok(raw) => raw,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => panic!("read {}: {error}", path.display()),
                };
                let value: serde_json::Value = serde_json::from_str(&raw).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()));
                let entries = value.as_object().unwrap_or_else(|| panic!("{} is not an object", path.display()));
                for (key, message) in entries {
                    let text = message.as_str().unwrap_or_else(|| panic!("{}.{key} is not a string", path.display()));
                    messages.insert(key.clone(), text.to_owned());
                }
            }
            merged.push(messages);
        }
        for ((id, _), messages) in locales.iter().zip(&merged) {
            for (key, text) in messages {
                rune_i18n::validate_icu(text).unwrap_or_else(|error| panic!("{id}.{key}: {error}"));
            }
        }
        let source = &merged[0];
        assert!(!source.is_empty(), "the source catalogue has keys");
        for ((id, _), messages) in locales.iter().zip(&merged).skip(1) {
            let issues = check_messages(source, id, messages);
            assert!(issues.is_empty(), "catalogue issues:\n{}", issues.join("\n"));
        }
    }

    #[test]
    fn the_checker_reports_a_missing_french_key() {
        let source = BTreeMap::from([
            ("Close".to_owned(), "Close".to_owned()),
            ("Search".to_owned(), "Search".to_owned()),
            ("Hello {{name}}".to_owned(), "Hello {{name}}".to_owned()),
        ]);
        let french = BTreeMap::from([
            ("Close".to_owned(), "Fermer".to_owned()),
            ("Hello {{name}}".to_owned(), "Bonjour {{nom}}".to_owned()),
            ("Extra".to_owned(), "En trop".to_owned()),
        ]);
        let issues = check_messages(&source, "fr", &french);
        assert!(
            issues.iter().any(|issue| issue.contains("fr") && issue.contains("missing key") && issue.contains("Search")),
            "{issues:?}"
        );
        assert!(
            issues.iter().any(|issue| issue.contains("placeholder mismatch") && issue.contains("Hello {{name}}")),
            "{issues:?}"
        );
        assert!(issues.iter().any(|issue| issue.contains("extra key") && issue.contains("Extra")), "{issues:?}");
    }

    #[test]
    fn a_removed_french_key_falls_back_to_english() {
        static KEYS: [&str; 2] = ["Keep", "Removed"];
        static LOCALES: [LocaleInfo; 2] = [
            LocaleInfo::new("en", "en", "English", false),
            LocaleInfo::new("fr", "fr", "Français", false),
        ];
        static EN_SPANS: [[u8; 8]; 2] = [span(0, 4), span(4, 9)];
        static FR_SPANS: [[u8; 8]; 2] = [span(0, 6), span(u32::MAX, 0)];
        static MESSAGES: [Messages; 2] = [
            Messages::new("KeepTaken out", EN_SPANS.as_flattened()),
            Messages::new("Garder", FR_SPANS.as_flattened()),
        ];
        static CATALOG: Catalog = Catalog::new(&KEYS, &[], &[], &LOCALES, &MESSAGES);
        let i18n = rune_i18n::I18n::new(&CATALOG);
        let keep = Key::named(&KEYS, "Keep");
        let removed = Key::named(&KEYS, "Removed");
        assert!(i18n.set_locale(1));
        assert_eq!(i18n.text(keep), "Garder", "the present French key is used");
        assert_eq!(i18n.text(removed), "Taken out", "the removed French key falls back to English, not its key name");
    }

    #[test]
    fn auto_negotiation_chooses_brazilian_portuguese_but_not_portugal_portuguese() {
        let tags = |list: &[&str]| list.iter().map(|tag| tag.to_string()).collect::<Vec<_>>();
        assert_eq!(resolve(LanguagePref::Auto, &tags(&["pt-BR"])), locale("pt-BR"));
        assert_eq!(resolve(LanguagePref::Auto, &tags(&["pt"])), locale("pt-BR"));
        assert_eq!(resolve(LanguagePref::Auto, &tags(&["pt-PT"])), locale("en"));
        assert_eq!(resolve(LanguagePref::Auto, &tags(&["pt-PT", "fr"])), locale("fr"));
        assert_eq!(resolve(LanguagePref::Auto, &tags(&["pt-PT", "pt-BR"])), locale("pt-BR"));
        assert_eq!(resolve(LanguagePref::Auto, &tags(&["es-MX", "de"])), locale("es"));
        assert_eq!(resolve(LanguagePref::Auto, &tags(&["de-AT"])), locale("de"));
        assert_eq!(resolve(LanguagePref::Auto, &tags(&["ja-JP", "en-GB"])), locale("en"));
        assert_eq!(resolve(LanguagePref::Auto, &tags(&["ja-JP"])), locale("en"));
        assert_eq!(resolve(LanguagePref::Auto, &[]), locale("en"));
        assert_eq!(resolve(LanguagePref::En, &tags(&["de"])), locale("en"));
        assert_eq!(resolve(LanguagePref::Es, &tags(&["fr"])), locale("es"));
        assert_eq!(resolve(LanguagePref::Fr, &[]), locale("fr"));
        assert_eq!(resolve(LanguagePref::De, &tags(&["en"])), locale("de"));
        assert_eq!(resolve(LanguagePref::PtBr, &tags(&["en"])), locale("pt-BR"));
    }

    #[test]
    fn language_preferences_parse_and_carry_codes_and_beta_flags() {
        for (text, pref, code, beta, label) in [
            ("auto", LanguagePref::Auto, "auto", false, None),
            ("en", LanguagePref::En, "en", false, Some("English")),
            ("es", LanguagePref::Es, "es", true, Some("Español")),
            ("fr", LanguagePref::Fr, "fr", true, Some("Français")),
            ("de", LanguagePref::De, "de", true, Some("Deutsch")),
            ("pt-BR", LanguagePref::PtBr, "pt-BR", true, Some("Português (Brasil)")),
        ] {
            assert_eq!(LanguagePref::parse(text), Some(pref));
            assert_eq!(LanguagePref::parse(code), Some(pref));
            assert_eq!(pref.code(), code);
            assert_eq!(pref.beta(), beta);
            if let Some(label) = label {
                assert_eq!(pref.label(), label);
            }
        }
        assert_eq!(LanguagePref::parse(" PT_br "), Some(LanguagePref::PtBr));
        assert_eq!(LanguagePref::parse("pt"), None);
        assert_eq!(LanguagePref::parse("xx"), None);
        assert_eq!(LanguagePref::parse(""), None);
        assert_eq!(LanguagePref::default(), LanguagePref::Auto);
    }

    #[test]
    fn templates_and_plurals_follow_the_active_locale() {
        let _lock = lock_locale();
        let _restore = RestoreEnglish::new();
        set_active_locale(locale("fr"));
        assert_eq!(LanguagePref::Auto.label(), "Langue de l’appareil");
        assert_eq!(t!("Close"), "Fermer");
        assert_eq!(tf!("label.about", "app" => "zedTV"), "À propos de zedTV");
        assert_eq!(tf!("label.matchCount", "current" => 3, "total" => 12), "3 sur 12");
        assert_eq!(tp!("label.moreNestedLines", 1), "1 ligne imbriquée de plus");
        assert_eq!(tp!("label.moreNestedLines", 2), "2 lignes imbriquées de plus");
        let films = "Films";
        let name: &dyn Display = &films;
        assert_eq!(format(Key::named(KEYS, "label.searchNamed"), &[("name", name)]), "Rechercher Films");
        assert_eq!(plural_format(PluralKey::named(PLURALS, "label.moreNestedLines"), 2, &[]), "2 lignes imbriquées de plus");
        assert_eq!(
            format_args(Key::named(KEYS, "label.matchCount"), &[("current", Arg::Int(3)), ("total", Arg::Int(12))]),
            "3 sur 12"
        );
    }

    #[test]
    fn installing_a_language_translates_rune_labels() {
        let _lock = lock_locale();
        let _rune = rune::labels::test_lock();
        let _restore = RestoreEnglish::new();
        install(LanguagePref::En);
        assert_eq!(rune::labels::label(rune::Label::Minimize), "Minimize");
        assert_eq!(rune::labels::locale().as_deref(), Some("en"));
        assert!(install(LanguagePref::Fr));
        assert_eq!(tag(), "fr");
        assert_eq!(rune::labels::locale().as_deref(), Some("fr"));
        assert_eq!(rune::labels::label(rune::Label::Cut), "Couper");
        assert_eq!(rune::labels::label(rune::Label::Maximize), "Agrandir");
        assert_eq!(rune::labels::label(rune::Label::Restore), "Restaurer");
        assert_eq!(rune::labels::label(rune::Label::Close), "Fermer");
        assert_eq!(rune::labels::label(rune::Label::SpellcheckLanguages), "Langues de vérification");
        assert_eq!(rune::labels::label(rune::Label::Language("en")), "Anglais");
        assert_eq!(rune::labels::label(rune::Label::Language("xx")), "xx");
        assert_eq!(rune::labels::label(rune::Label::Search(Some("Films"))), "Rechercher Films");
        assert_eq!(rune::labels::label(rune::Label::MoreNestedLines(2)), "2 lignes imbriquées de plus");
        assert_eq!(rune_label(rune::Label::About("zedTV")), Some("À propos de zedTV".to_owned()));
        assert_eq!(rune_label(rune::Label::Menu("File")), None);
        assert_eq!(rune_label(rune::Label::Key("Ctrl")), None);
        assert!(!install(LanguagePref::Fr), "installing the same language changes nothing");
        assert!(install(LanguagePref::En));
        assert_eq!(tag(), "en");
        assert_eq!(rune::labels::locale().as_deref(), Some("en"));
        assert_eq!(rune::labels::label(rune::Label::Minimize), "Minimize");
    }

    /// One test thread installing a language leaves every other thread's words as they were.
    #[test]
    fn a_language_installed_on_one_thread_leaves_anothers_alone() {
        let _rune = rune::labels::test_lock();
        let _restore = RestoreEnglish::new();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let other_barrier = barrier.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let other = std::thread::spawn(move || {
            install(LanguagePref::De);
            other_barrier.wait();
            tx.send((tag(), t!("Close").to_owned())).unwrap();
        });
        install(LanguagePref::Fr);
        barrier.wait();
        let here = (tag(), t!("Close").to_owned());
        let there = rx.recv().unwrap();
        other.join().unwrap();
        assert_eq!(here, ("fr", "Fermer".to_owned()), "this thread keeps French");
        assert_eq!(there, ("de", "Schließen".to_owned()), "the other thread keeps German");
    }
}
