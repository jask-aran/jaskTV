//! The app's settings (the Settings page), kept in `%APPDATA%\jaskTV\rune.json` natively and in
//! `<Context.getFilesDir()>/rune.json` on Android. The browser keeps them for the visit only.
//!
//! Writes are atomic (a temporary file in the settings folder, fsynced, then renamed over the old
//! file), so a crash or full disk leaves the previous settings readable. A file that cannot be
//! parsed is kept beside it as `rune.json.invalid` before the first replacement, and write errors
//! are returned to callers instead of being swallowed.

use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Interface size: 0 fits the screen (as before), else a percentage.
    pub size: u32,
    /// The glass panels: 0 clear, 1 frosted, 2 solid.
    pub glass: u8,
    /// The coloured background: 0 moving, 1 still, 2 off.
    pub background: u8,
    /// The user explicitly chose a background in Settings. Files saved before this field
    /// existed read false (no choice was ever recorded), so TV / Android-arm32 builds can
    /// default the background Off until the user picks Moving or Still (see
    /// `effective_background`); desktop and arm64 Android keep the Moving default.
    pub background_chosen: bool,
    pub reduce_motion: bool,
    /// Poster titles under card artwork: None = the platform default (shown off TV, hidden
    /// on TV; see `show_card_titles`), Some(v) = the user's explicit choice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_card_titles: Option<bool>,
    /// How much a hovered/focused card grows, as a percentage (8 = 1.08x), or None until chosen:
    /// the selector offers 8/10/12/15% and the default is 8% on every platform
    /// (see `card_grow_percent`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card_grow: Option<u8>,
    /// TV navigation sounds (focus ticks / select). Off silences the app's own ticks (device volume still applies).
    pub nav_sounds: bool,
    /// A phone's haptics: off, light, full (haptics.rs).
    pub haptics: u8,
    /// TV rotating carousels: keep focus at the start of a shelf and rotate the shelf underneath. Grids unchanged.
    pub rotate_carousels: bool,
    pub autoplay: bool,
    /// Look up missing intros on IntroDB when a title has no marker of its own, on this device only.
    pub introdb: bool,
    /// File default, English, original.
    pub audio_language: u8,
    /// 0 match display, 1 highest, otherwise a preferred maximum resolution in lines.
    pub source_height: u32,
    /// Shared by the account's devices: one of them does it for all.
    pub read_hours: ReadHours,
    /// Off, English, English for non-English audio.
    pub subtitles: u8,
    /// Subtitles on this screen: how large (`subs::SIZES`) and how high (`subs::HEIGHTS`) they are.
    pub subtitle_size: u8,
    pub subtitle_height: u8,
    /// How they look: the profile's, which core keeps (`Profile::subtitles`), as this device had it last.
    pub subtitle_style: crate::subs::Style,
    /// How much later or earlier they are, of the copies it was set for.
    pub subtitle_timing: Vec<crate::subs::Timing>,
    /// Language chosen on this device: "auto" or en/es/fr/de/pt-BR, written only by set_language and used at startup
    /// when the last active profile had no explicit language.
    pub language: String,
    /// Explicit profile languages by profile id, cached from core for first paint and offline use; Auto removes the
    /// profile's entry. `active_profile` says which key startup should read.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub profile_languages: BTreeMap<String, String>,
    pub active_profile: String,
    /// On a TV, switch the display's refresh rate to suit what's playing.
    pub match_frame_rate: bool,
    /// What a playing film does when a phone leaves the app or is locked (`outside::Leaving`): picture in picture, sound only, pause.
    pub leaving: u8,
    /// Player aspect: false = fit content (the whole picture, letterboxed), true = fill (cropped to the screen).
    pub fill: bool,
    /// Whether that was chosen. Until it is, a phone fills its screen with what loses only its edges (`Play::filled`).
    pub fill_chosen: bool,
    /// Memory for the film being played, in MB; 0 is this device's usual (`film_memory`). On a phone, `memory_mobile`
    /// is for mobile data.
    pub memory: u32,
    pub memory_mobile: u32,
    /// Multiview's exact per-pane limits in MB for (non-mobile, mobile data), session-only and not saved. Lets a share
    /// be below the Settings minimum and keeps the two networks' budgets separate.
    #[serde(skip)]
    pub memory_split: Option<(u32, u32)>,
    /// Desktop: also copy what is streamed to disk, up to 4 GB a film.
    pub disk_cache: bool,
    /// Player volume as a gain (1.0 = 100%; the slider/boost range is 0..2).
    pub volume: f32,
    /// Last API keys entered on this device, kept so they can be transferred to a connected
    /// server that has none yet (the accountless hand-off; signed-in cores sync them as records).
    pub tmdb_key: String,
    pub omdb_key: String,
    /// Library genre filter: false = match any selected genre (OR), true = require every selected genre (AND).
    pub genre_match_all: bool,
    /// Library filters start with anime included.
    pub anime_default: bool,
    /// Library filters start with NSFW titles shown (false hides them).
    pub nsfw_default: bool,
    /// Continue Watching uses the older separate poster and episode cards instead of the combined card.
    pub continue_pair: bool,
    /// The family PIN, kept as a hash (`pin_hash`), or empty when none is set.
    pub pin: String,
    /// Live TV categories hidden behind the PIN.
    pub hidden: Vec<String>,
    /// Show hidden categories anyway (set from the parental controls, behind the PIN).
    pub hidden_unlocked: bool,
    /// Reminders from when they were this device's own. Core has them now, the profile's (notices.rs): these go to it once.
    pub reminders: Vec<Reminder>,
    pub remind_teams: Vec<String>,
    /// A game opened in the week shows its numbers and table too, not just its score and streams.
    pub game_detail: bool,
    /// Live TV shows no scores until one is asked for: they can be ahead of the picture.
    pub hide_scores: bool,
    /// The one-time welcome choice was made (sign in, add a playlist, use a server, or not now): never shown again.
    pub welcomed: bool,
    /// Windows: closing the window leaves zedTV running by the clock, and it starts with Windows (tray.rs).
    pub stay: bool,
    pub with_windows: bool,
    /// Newer versions come from the Dev channel too (updates.rs). Until somebody says, a dev version follows it.
    pub dev_channel: Option<bool>,
    /// Or from the account's own nightly builds, where it has them.
    pub nightly: bool,
    /// A computer: the account's TV and phone use this one as their server.
    pub share: bool,
    /// The account had Premium when it last said, so its mark shows from the start and with no network.
    pub premium: bool,
    /// A server entered by hand (Settings / welcome): its address, and its access secret when it has one.
    /// Empty address: the embedded core (or JASKTV_SERVER) as before.
    pub server_base: String,
    pub server_secret: String,
    /// A phone or a Windows PC: what it tells of with the app closed.
    pub notify: Notify,
    /// Windows: the last titles are in the list a right-click on the taskbar icon opens (jump.rs).
    pub taskbar_titles: bool,
    /// In tests, counts copies of these settings: a poll that opens no player must copy none.
    #[cfg(test)]
    #[serde(skip)]
    pub(crate) clone_watch: CloneWatch,
}

/// Counts copies of `Prefs` in tests, without changing what a copy is.
#[cfg(test)]
pub(crate) struct CloneWatch(std::sync::Arc<std::sync::atomic::AtomicUsize>);
#[cfg(test)]
impl CloneWatch {
    /// The shared count. Clone this handle, not the watch, so reading it isn't counted.
    pub(crate) fn handle(&self) -> std::sync::Arc<std::sync::atomic::AtomicUsize> { self.0.clone() }
}
#[cfg(test)]
impl Default for CloneWatch {
    fn default() -> Self { CloneWatch(std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0))) }
}
#[cfg(test)]
impl Clone for CloneWatch {
    fn clone(&self) -> Self {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        CloneWatch(self.0.clone())
    }
}
#[cfg(test)]
impl PartialEq for CloneWatch { fn eq(&self, _: &Self) -> bool { true } }
#[cfg(test)]
impl std::fmt::Debug for CloneWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("CloneWatch") }
}

/// The kinds of notification, each on or off for this device. Episodes wait until they're asked for: nobody set anything
/// for them. A TV's text box is silent, and only its own person's phone has it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notify { pub games: bool, pub programmes: bool, pub episodes: bool, pub downloads: bool, pub typing: bool }

impl Default for Notify {
    fn default() -> Self { Notify { games: true, programmes: true, episodes: false, downloads: true, typing: true } }
}

/// `at`: when it starts (ms). `keys`: the channels to open, best first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reminder { pub id: String, pub title: String, pub at: i64, pub keys: Vec<String> }

/// The sizes Settings offers for a film's memory (MB), and the usual one. Less on mobile data, so stopping early
/// hasn't paid for minutes never watched.
pub fn memory_options(mobile: bool) -> (&'static [u32], u32) {
    if !cfg!(target_os = "android") { (&[128, 256, 448, 768, 1024, 2048], 448) }
    else if crate::ui::tv_layout() { (&[100, 150, 200, 300], 150) }
    else if mobile { (&[64, 96, 128, 256], 96) }
    else { (&[128, 256, 384, 512, 768], 256) }
}

/// A hash of a PIN, so the settings file doesn't hold it as written. The same hash the Compose app
/// syncs (SHA-256 of "opentv-pin::<pin>"), so a PIN set here unlocks there and the other way round.
pub fn pin_hash(pin: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(format!("opentv-pin::{pin}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// The preference keys shared through core's `/api/settings` (`st` records). Glass, Interface size and Picture quality
/// aren't among them: they suit one screen and its connection, so they live in this device's file only. An account may
/// still hold the last two ("desktop.uiScale", "desktop.sourceHeight"): older apps read them, this one leaves them alone.
pub const ENROLLED_KEYS: [&str; 5] = [
    "readHours",
    "desktop.subtitles",
    "desktop.audioLanguage",
    "pinHash",
    "hiddenCategories",
];

/// When core opens playlist files by itself, from and to an hour of the day. None: never.
pub type ReadHours = Option<(u8, u8)>;
pub const READ_HOURS: ReadHours = Some((3, 6));

/// As core has them: "3-6", or "off".
fn hours_said(h: ReadHours) -> String { h.map_or_else(|| "off".into(), |(a, b)| format!("{a}-{b}")) }
fn hours_read(t: &str) -> ReadHours {
    if t == "off" { return None; }
    let hour = |x: &str| x.parse::<u8>().ok().filter(|h| *h < 24);
    t.split_once('-').and_then(|(a, b)| hour(a).zip(hour(b))).or(READ_HOURS)
}

/// This device's enrolled settings, in the canonical shared vocabulary.
pub fn enrolled_map(p: &Prefs) -> JsonMap<String, JsonValue> {
    let mut m = JsonMap::new();
    m.insert("readHours".into(), serde_json::json!(hours_said(p.read_hours)));
    m.insert("desktop.subtitles".into(), serde_json::json!(p.subtitles));
    m.insert("desktop.audioLanguage".into(), serde_json::json!(p.audio_language));
    m.insert("pinHash".into(), if p.pin.is_empty() { JsonValue::Null } else { JsonValue::String(p.pin.clone()) });
    m.insert("hiddenCategories".into(), serde_json::json!(p.hidden));
    m
}

/// Whether a shared value already means the same thing as `p`'s local setting. Used to avoid
/// unnecessary writes and to recognize when core has caught up with a local change.
pub fn enrolled_value_matches(key: &str, p: &Prefs, remote: &JsonValue) -> bool {
    match key {
        "readHours" => remote.as_str().map(hours_read) == Some(p.read_hours),
        "desktop.subtitles" => remote.as_u64() == Some(p.subtitles as u64),
        "desktop.audioLanguage" => remote.as_u64() == Some(p.audio_language as u64),
        "pinHash" => match remote {
            JsonValue::Null => p.pin.is_empty(),
            JsonValue::String(s) => *s == p.pin,
            _ => false,
        },
        "hiddenCategories" => remote.as_array().is_some_and(|a| {
            let remote: BTreeSet<&str> = a.iter().filter_map(JsonValue::as_str).collect();
            let local: BTreeSet<&str> = p.hidden.iter().map(String::as_str).collect();
            remote == local
        }),
        _ => false,
    }
}

/// Whether the local setting has its default/unset value (the meaning of an omitted shared key).
pub fn enrolled_matches_default(key: &str, p: &Prefs) -> bool {
    let defaults = enrolled_map(&Prefs::default());
    defaults.get(key).is_some_and(|v| enrolled_value_matches(key, p, v))
}

fn apply_enrolled_value(p: &mut Prefs, key: &str, remote: &JsonValue) -> bool {
    match key {
        "readHours" => {
            let Some(h) = remote.as_str().map(hours_read) else { return false };
            if h != p.read_hours { p.read_hours = h; true } else { false }
        }
        "desktop.subtitles" => {
            let Some(n) = remote.as_u64() else { return false };
            let n = n.min(2) as u8;
            if n != p.subtitles { p.subtitles = n; true } else { false }
        }
        "desktop.audioLanguage" => {
            let Some(n) = remote.as_u64() else { return false };
            let n = n.min(2) as u8;
            if n != p.audio_language { p.audio_language = n; true } else { false }
        }
        "pinHash" => {
            let Some(s) = remote.as_str() else { return false };
            if s != p.pin { p.pin = s.to_string(); true } else { false }
        }
        "hiddenCategories" => {
            let Some(a) = remote.as_array() else { return false };
            let remote_set: BTreeSet<&str> = a.iter().filter_map(JsonValue::as_str).collect();
            let local_set: BTreeSet<&str> = p.hidden.iter().map(String::as_str).collect();
            if remote_set != local_set {
                p.hidden = a.iter().filter_map(JsonValue::as_str).map(str::to_string).collect();
                true
            } else { false }
        }
        _ => false,
    }
}

/// Applies a core deletion/removal (an omitted or null shared key) to its default/unset value.
fn apply_enrolled_default(p: &mut Prefs, key: &str) -> bool {
    match key {
        "readHours" => if p.read_hours != READ_HOURS { p.read_hours = READ_HOURS; true } else { false },
        "desktop.subtitles" => if p.subtitles != 0 { p.subtitles = 0; true } else { false },
        "desktop.audioLanguage" => if p.audio_language != 0 { p.audio_language = 0; true } else { false },
        "pinHash" => if !p.pin.is_empty() { p.pin.clear(); true } else { false },
        "hiddenCategories" => if !p.hidden.is_empty() { p.hidden.clear(); true } else { false },
        _ => false,
    }
}

/// Applies one `/api/settings` `values` reply. `cache` is the last raw reply (None before the
/// first one); it is never filled optimistically from a local POST, so `dirty` clears only when
/// core actually echoes the local value (including an omitted/null key echoing a deletion).
/// A key core previously held but now omits/nulls is treated as deleted and reset to default.
/// Returns whether any preference changed and should be applied/saved.
pub fn apply_enrolled_response(
    p: &mut Prefs,
    dirty: &mut BTreeSet<String>,
    cache: &mut Option<JsonMap<String, JsonValue>>,
    values: &JsonMap<String, JsonValue>,
) -> bool {
    let first_reply = cache.is_none();
    let previous = cache.clone().unwrap_or_default();
    let mut next_cache = JsonMap::new();
    let mut changed = false;
    for key in ENROLLED_KEYS {
        let remote = values.get(key).filter(|v| !v.is_null());
        if let Some(remote) = remote {
            next_cache.insert(key.to_string(), remote.clone());
            if dirty.contains(key) {
                if enrolled_value_matches(key, p, remote) { dirty.remove(key); }
            } else if apply_enrolled_value(p, key, remote) {
                changed = true;
            }
        } else if dirty.contains(key) {
            // Omitted/null is core's echo of clearing a value when the local side is unset.
            if enrolled_matches_default(key, p) { dirty.remove(key); }
        } else if !first_reply && previous.contains_key(key) {
            // Core held this key before and now removed it: apply the deletion locally.
            if apply_enrolled_default(p, key) { changed = true; }
        }
        // Absent key: leave it out of next_cache (no value held by core), preserving local
        // non-default values on a first reply so they can be enrolled if seeding is allowed.
    }
    *cache = Some(next_cache);
    changed
}

/// Which shared keys a reply should upload: keys whose local value differs from core's last
/// actual reply, plus (while `allow_seed` is on, or when locally changed) non-default values
/// core does not hold yet. Missing keys with default local values mean deletion/default and are
/// not sent again. Never mutates dirty/cache, so a failed POST retries on the next reply.
pub fn enrolled_diff(
    p: &Prefs,
    cache: &JsonMap<String, JsonValue>,
    dirty: &BTreeSet<String>,
    allow_seed: bool,
) -> JsonMap<String, JsonValue> {
    let now = enrolled_map(p);
    let defaults = enrolled_map(&Prefs::default());
    let mut diff = JsonMap::new();
    for key in ENROLLED_KEYS {
        let Some(value) = now.get(key) else { continue };
        match cache.get(key) {
            Some(remote) => {
                if !enrolled_value_matches(key, p, remote) {
                    diff.insert(key.to_string(), value.clone());
                }
            }
            None => {
                let is_default = defaults.get(key) == Some(value);
                if !is_default && (dirty.contains(key) || allow_seed) {
                    diff.insert(key.to_string(), value.clone());
                }
            }
        }
    }
    diff
}

impl Prefs {
    /// Keeps stored enum values inside the ranges the UI offers. Only invalid/out-of-range
    /// values change (e.g. a bad `glass: 7` becomes Solid instead of highlighting no segment);
    /// every valid value and all other fields are preserved verbatim.
    pub fn normalize(&mut self) {
        self.glass = self.glass.min(2);
        self.background = self.background.min(2);
        self.haptics = self.haptics.min(crate::haptics::FULL);
        self.audio_language = self.audio_language.min(2);
        self.subtitles = self.subtitles.min(2);
        if self.leaving > 2 { self.leaving = 0; }
        self.subtitle_size = self.subtitle_size.min(crate::subs::SIZES.len() as u8 - 1);
        self.subtitle_height = self.subtitle_height.min(crate::subs::HEIGHTS.len() as u8 - 1);
        self.subtitle_style = self.subtitle_style.sane();
        self.language = crate::i18n::LanguagePref::parse(&self.language).unwrap_or_default().code().to_owned();
        if self.active_profile.is_empty() { self.active_profile = "main".into(); }
        self.profile_languages = std::mem::take(&mut self.profile_languages).into_iter().filter_map(|(id, code)| {
            let pref = crate::i18n::LanguagePref::parse(&code)?;
            (pref != crate::i18n::LanguagePref::Auto && !id.is_empty()).then(|| (id, pref.code().to_owned()))
        }).collect();
        self.volume = if self.volume.is_finite() { self.volume.clamp(0.0, 2.0) } else { 1.0 };
    }

    /// The language to install before core answers: the last active profile's cached explicit language, or this
    /// device's own choice when that profile is on Auto or has no valid cache entry.
    pub fn startup_language(&self) -> crate::i18n::LanguagePref {
        self.profile_languages.get(&self.active_profile)
            .and_then(|code| crate::i18n::LanguagePref::parse(code))
            .filter(|pref| *pref != crate::i18n::LanguagePref::Auto)
            .unwrap_or_else(|| crate::i18n::LanguagePref::parse(&self.language).unwrap_or_default())
    }

    /// Caches the active profile's language by its id: explicit choices are stored, Auto removes that profile's entry.
    /// Returns whether anything in the cache changed, so callers save only then.
    pub(crate) fn remember_profile_language(&mut self, id: &str, pref: crate::i18n::LanguagePref) -> bool {
        let id = if id.is_empty() { "main" } else { id };
        let mut changed = self.active_profile != id;
        self.active_profile = id.to_owned();
        if pref == crate::i18n::LanguagePref::Auto {
            changed |= self.profile_languages.remove(id).is_some();
        } else {
            let old = self.profile_languages.insert(id.to_owned(), pref.code().to_owned());
            changed |= old.as_deref() != Some(pref.code());
        }
        changed
    }

    /// The memory a film may take here, in MB: the choice made, or what suits the device. Multiview's split override
    /// wins while that session is open.
    pub fn film_memory(&self, mobile: bool) -> u32 {
        if let Some((wifi, phone)) = self.memory_split { return if mobile { phone } else { wifi }; }
        let (options, usual) = memory_options(mobile);
        let chosen = if mobile { self.memory_mobile } else { self.memory };
        if options.contains(&chosen) { chosen } else { usual }
    }

    /// Card focus growth percentage. An explicit choice wins on every platform; until then
    /// every platform defaults to 8% (same selector, same default). The selector steps are
    /// 8/10/12/15: values saved by older builds below the new minimum (3/4/6) snap up to 8,
    /// values above the maximum snap down to 15, and any value between steps snaps to the
    /// nearest step, so the percentage actually applied always matches the step Settings
    /// highlights.
    pub fn card_grow_percent(&self, _tv: bool) -> u8 {
        let v = self.card_grow.unwrap_or(8).clamp(8, 15);
        let mut best = 8u8;
        let mut best_dist = u8::MAX;
        for step in [8u8, 10, 12, 15] {
            let d = step.abs_diff(v);
            if d < best_dist { best_dist = d; best = step; }
        }
        best
    }

    /// Whether poster titles show under card artwork: an explicit choice wins, otherwise
    /// they show off TV (desktop/phone) and stay hidden on TV, as before.
    pub fn show_card_titles(&self, tv: bool) -> bool { self.show_card_titles.unwrap_or(!tv) }

    /// The Animated background that actually applies. An explicit Settings choice wins
    /// always; until then TV layouts and Android arm32 builds (Fire TV) default Off (2),
    /// so the waves shader is never loaded or animated there, while desktop and arm64
    /// Android (phone) keep the Moving default (0) exactly as before.
    pub fn effective_background(&self, tv: bool) -> u8 {
        #[cfg(target_os = "android")]
        let tv = tv || crate::android::characteristics_tv();
        // Old settings files predate background_chosen: their saved background=0 was the old
        // default and takes the new TV/arm32 Off default, but an explicit saved Still (1) or Off
        // (2) must be preserved rather than silently reset on upgrade.
        if !self.background_chosen && (tv || cfg!(all(target_os = "android", target_arch = "arm"))) && self.background == 0 { 2 } else { self.background.min(2) }
    }

    /// The settings file path on this device, or None when the platform has no persistent
    /// location (the browser build keeps settings for the visit only, and Android can only
    /// miss its files directory if `ViewBridge::bind` did not capture it before startup).
    pub fn path() -> Option<PathBuf> {
        #[cfg(target_os = "android")]
        { return Some(rune::android::files_dir()?.join("rune.json")); }
        #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
        {
            // A scratch profile keeps its own settings too, and leaves the real ones alone.
            if let Some(dir) = std::env::var_os("JASKTV_CORE_DIR").filter(|d| !d.is_empty()) { return Some(PathBuf::from(dir).join("rune.json")); }
            let base = std::env::var_os("APPDATA").or_else(|| std::env::var_os("XDG_CONFIG_HOME")).map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
            return Some(base.join("jaskTV").join("rune.json"));
        }
        #[cfg(target_arch = "wasm32")]
        { None }
    }

    /// Reads the settings and reports why defaults were used when reading/parsing failed.
    /// Missing first-run file is normal and has no note. A corrupt file is left untouched
    /// until the next save, which first moves it to `rune.json.invalid`.
    pub fn load_checked() -> (Prefs, Option<String>) {
        // The website's film comes on nearly silent for whoever takes over a screen.
        #[cfg(target_arch = "wasm32")]
        { return (Prefs { volume: if cfg!(feature = "demo") { 0.01 } else { 1.0 }, ..Default::default() }, None); }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(p) = Self::path() else {
                return (Prefs::default(), Some("No settings folder is available on this device; changes this session can't be saved.".into()));
            };
            tighten_existing_permissions(&p);
            match std::fs::read(&p) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Prefs::default(), None),
                Err(e) => (Prefs::default(), Some(format!("Couldn't read settings ({}); using defaults: {e}", p.display()))),
                Ok(bytes) => match serde_json::from_slice::<Prefs>(&bytes) {
                    Ok(mut prefs) => { prefs.normalize(); (prefs, None) }
                    Err(e) => (Prefs::default(), Some(format!("Settings file couldn't be parsed; using defaults: {e}. The existing file is kept as a backup on the next save."))),
                },
            }
        }
    }

    pub fn load() -> Prefs { Self::load_checked().0 }

    /// Saves atomically: create the folder, write+sync a sibling temporary file, then rename it
    /// over the settings file. Returns a printable error instead of swallowing it. An existing
    /// unreadable file is moved to `rune.json.invalid` (or `.invalid.N`) before replacement.
    pub fn try_save(&self) -> Result<(), String> {
        // A test presses the app's buttons: it mustn't write this computer's own settings.
        if cfg!(test) { return Ok(()); }
        #[cfg(target_arch = "wasm32")]
        { return Ok(()); }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(p) = Self::path() else {
                return Err("No settings folder is available on this device".into());
            };
            self.write_atomic(&p)
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn write_atomic(&self, path: &Path) -> Result<(), String> {
        let Some(dir) = path.parent() else {
            return Err(format!("Settings path {} has no folder", path.display()));
        };
        ensure_private_dir(dir)?;
        let mut normalized = self.clone();
        normalized.normalize();
        let bytes = serde_json::to_vec_pretty(&normalized).map_err(|e| format!("Couldn't encode settings: {e}"))?;
        // Read and preserve an unreadable existing file as a copy before replacing it. A failed
        // save below leaves the original in place; nothing is moved away destructively.
        if path.exists() {
            let existing = std::fs::read(path).map_err(|e| format!("Couldn't read existing settings before saving: {e}"))?;
            if serde_json::from_slice::<Prefs>(&existing).is_err() {
                let backup = backup_invalid(path, &existing)?;
                eprintln!("jasktv: kept unreadable settings as {}", backup.display());
            }
        }
        let tmp = temp_path(dir);
        if let Err(e) = write_private_new(&tmp, &bytes) {
            return Err(format!("Couldn't save settings to {}: {e}", path.display()));
        }
        if let Err(e) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("Couldn't save settings to {}: {e}", path.display()));
        }
        Ok(())
    }

    /// Saves and logs any error (the original API for callers outside the Settings page).
    /// Settings changes use `try_save` so the error is shown on the Settings page too.
    pub fn save(&self) {
        if let Err(e) = self.try_save() { eprintln!("jasktv: couldn't save settings: {e}"); }
    }
}

/// Best-effort tightening of old on-disk settings created before the private-mode writes:
/// the settings folder becomes 0700 and an existing regular settings file 0600. Symlinks are
/// left alone (a later save replaces them with a private regular file).
#[cfg(not(target_arch = "wasm32"))]
fn tighten_existing_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Some(dir) = path.parent() {
            if let Ok(meta) = std::fs::symlink_metadata(dir) {
                if meta.file_type().is_dir() && meta.permissions().mode() & 0o777 != 0o700 {
                    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
                }
            }
        }
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if meta.file_type().is_file() && meta.permissions().mode() & 0o777 != 0o600 {
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(not(target_arch = "wasm32"))]
fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't create settings folder {}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = std::fs::metadata(dir).map_err(|e| format!("Couldn't inspect settings folder {}: {e}", dir.display()))?;
        if metadata.permissions().mode() & 0o777 != 0o700 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("Couldn't protect settings folder {}: {e}", dir.display()))?;
        }
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn write_private_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    let result = (|| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(bytes)?;
        file.sync_all()
    })();
    drop(file);
    if result.is_err() {
        // `create_new` succeeded, so this file belongs to this invocation.
        let _ = std::fs::remove_file(path);
    }
    result
}

#[cfg(not(target_arch = "wasm32"))]
fn backup_invalid(path: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    for n in 0..1000 {
        let name = if n == 0 { "rune.json.invalid".to_string() } else { format!("rune.json.invalid.{n}") };
        let candidate = dir.join(name);
        match write_private_new(&candidate, bytes) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Couldn't preserve unreadable settings as {}: {e}", candidate.display())),
        }
    }
    Err(format!("Couldn't choose a backup name for unreadable settings in {}", dir.display()))
}

#[cfg(not(target_arch = "wasm32"))]
fn temp_path(dir: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos()).unwrap_or(0);
    dir.join(format!(".rune.json.tmp-{}-{seq}-{nanos}", std::process::id()))
}

impl Default for Prefs {
    fn default() -> Self { Prefs { read_hours: READ_HOURS, nightly: false, size: 0, glass: 1, background: 0, background_chosen: false, reduce_motion: false, show_card_titles: None, card_grow: None, nav_sounds: true, taskbar_titles: true , haptics: crate::haptics::FULL, rotate_carousels: false, autoplay: true, introdb: true, audio_language: 0, source_height: 0, subtitles: 0, subtitle_size: 1, subtitle_height: 1, subtitle_style: crate::subs::Style::default(), subtitle_timing: Vec::new(), language: "auto".into(), profile_languages: BTreeMap::new(), active_profile: "main".into(), match_frame_rate: true, leaving: 0, fill: false, fill_chosen: false, memory: 0, memory_mobile: 0, memory_split: None, disk_cache: false, volume: 1.0, tmdb_key: String::new(), omdb_key: String::new(), genre_match_all: false, anime_default: true, nsfw_default: false, continue_pair: false, pin: String::new(), hidden: Vec::new(), hidden_unlocked: false, reminders: Vec::new(), remind_teams: Vec::new(), game_detail: false, hide_scores: false, welcomed: false, stay: true, with_windows: true, dev_channel: None, share: true, premium: false, server_base: String::new(), server_secret: String::new(), notify: Notify::default(), #[cfg(test)] clone_watch: CloneWatch::default() } }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jasktv-prefs-test-{}-{tag}-{}", std::process::id(), {
            use std::sync::atomic::{AtomicU64, Ordering};
            static N: AtomicU64 = AtomicU64::new(0);
            N.fetch_add(1, Ordering::Relaxed)
        }));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn normalize_clamps_only_invalid_values() {
        let mut p = Prefs { glass: 9, background: 7, size: 125, audio_language: 4, subtitles: 9, volume: 3.5, ..Default::default() };
        p.normalize();
        assert_eq!((p.glass, p.background, p.size), (2, 2, 125));
        assert_eq!((p.audio_language, p.subtitles, p.volume), (2, 2, 2.0));
        let mut ok = Prefs { size: 150, glass: 0, background: 1, audio_language: 1, subtitles: 2, volume: 0.5, ..Default::default() };
        let before = ok.clone();
        ok.normalize();
        assert_eq!(ok, before);
    }

    #[test]
    fn load_legacy_json_fills_defaults_and_roundtrips() {
        let raw = br#"{"size":130,"glass":0,"background":2,"show_card_titles":false,"card_grow":10,"hidden":["News"],"pin":"abc"}"#;
        let mut p: Prefs = serde_json::from_slice(raw).unwrap();
        p.normalize();
        assert_eq!(p.size, 130);
        assert_eq!(p.glass, 0);
        assert_eq!(p.background, 2);
        assert!(!p.background_chosen);
        assert_eq!(p.show_card_titles, Some(false));
        assert_eq!(p.card_grow, Some(10));
        assert!(p.nav_sounds);
        assert_eq!(p.hidden, vec!["News".to_string()]);
        let bytes = serde_json::to_vec_pretty(&p).unwrap();
        let back: Prefs = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn effective_background_and_card_grow_stay_in_range() {
        let p = Prefs { background: 9, background_chosen: true, ..Default::default() };
        assert_eq!(p.effective_background(false), 2);
        let p = Prefs { card_grow: Some(99), ..Default::default() };
        assert_eq!(p.card_grow_percent(false), 15);
    }

    #[test]
    fn dirty_change_clears_only_on_actual_echo_and_diff_retries_until_then() {
        let mut p = Prefs { subtitles: 0, ..Default::default() };
        let mut dirty = BTreeSet::new();
        dirty.insert("desktop.subtitles".to_string());
        let mut cache = None;
        assert!(enrolled_diff(&p, &JsonMap::new(), &dirty, false).is_empty(), "wait for first reply");

        let mut stale = JsonMap::new();
        stale.insert("desktop.subtitles".into(), serde_json::json!(2));
        assert!(!apply_enrolled_response(&mut p, &mut dirty, &mut cache, &stale));
        assert_eq!(p.subtitles, 0, "a late reply must not revert the value just chosen");
        assert!(dirty.contains("desktop.subtitles"));
        let diff = enrolled_diff(&p, cache.as_ref().unwrap(), &dirty, true);
        assert_eq!(diff.get("desktop.subtitles"), Some(&serde_json::json!(0)));
        // A failed POST is retried because diff/cache/dirty were not optimistically updated.
        let retry = enrolled_diff(&p, cache.as_ref().unwrap(), &dirty, true);
        assert_eq!(retry, diff);
        // Another stale GET still changes nothing and still does not clear dirty.
        assert!(!apply_enrolled_response(&mut p, &mut dirty, &mut cache, &stale));
        assert!(dirty.contains("desktop.subtitles"));
        // Only core actually echoing the local value clears dirty and stops sending it.
        let mut echo = JsonMap::new();
        echo.insert("desktop.subtitles".into(), serde_json::json!(0));
        assert!(!apply_enrolled_response(&mut p, &mut dirty, &mut cache, &echo));
        assert!(!dirty.contains("desktop.subtitles"));
        assert!(enrolled_diff(&p, cache.as_ref().unwrap(), &dirty, true).is_empty());
    }

    #[test]
    fn glass_size_and_picture_quality_stay_on_this_device() {
        const OWN: [&str; 3] = ["desktop.glass", "desktop.uiScale", "desktop.sourceHeight"];
        let mut p = Prefs { glass: 1, size: 130, source_height: 720, ..Default::default() };
        let before = p.clone();
        let (mut dirty, mut cache) = (BTreeSet::new(), None);
        // An account that still holds another device's.
        let mut values = JsonMap::new();
        for (key, v) in OWN.into_iter().zip([serde_json::json!("solid"), serde_json::json!("1.5"), serde_json::json!(2160)]) { values.insert(key.into(), v); }
        assert!(!apply_enrolled_response(&mut p, &mut dirty, &mut cache, &values));
        // And one where they were removed since.
        assert!(!apply_enrolled_response(&mut p, &mut dirty, &mut cache, &JsonMap::new()));
        assert_eq!(p, before);
        // Nor does this device's go to the account, or take the account's away.
        for key in OWN { dirty.insert(key.to_string()); }
        assert!(enrolled_diff(&p, &values, &dirty, true).is_empty() && enrolled_diff(&p, &JsonMap::new(), &dirty, true).is_empty());
    }

    #[test]
    fn omitted_and_null_keys_count_as_deletion_echo() {
        let mut p = Prefs { pin: "hash".into(), hidden: vec!["News".into()], ..Default::default() };
        let mut dirty = BTreeSet::new();
        let mut cache = None;
        let mut first = JsonMap::new();
        first.insert("pinHash".into(), serde_json::json!("hash"));
        first.insert("hiddenCategories".into(), serde_json::json!(["News"]));
        assert!(!apply_enrolled_response(&mut p, &mut dirty, &mut cache, &first));
        // User clears both locally: cache still holds the old values, so diff sends deletion.
        p.pin.clear();
        p.hidden.clear();
        dirty.insert("pinHash".into());
        dirty.insert("hiddenCategories".into());
        let diff = enrolled_diff(&p, cache.as_ref().unwrap(), &dirty, true);
        assert_eq!(diff.get("pinHash"), Some(&serde_json::Value::Null));
        assert_eq!(diff.get("hiddenCategories"), Some(&serde_json::json!([])));
        // Core removes the cleared keys (omits them from values) and echoes the deletion.
        assert!(!apply_enrolled_response(&mut p, &mut dirty, &mut cache, &JsonMap::new()));
        assert!(dirty.is_empty());
        assert!(enrolled_diff(&p, cache.as_ref().unwrap(), &dirty, true).is_empty(), "do not resend deletion");

        // A key core held before and now omits/null is applied as a remote deletion.
        let mut q = Prefs { pin: "hash".into(), hidden: vec!["News".into()], ..Default::default() };
        let mut q_dirty = BTreeSet::new();
        let mut q_cache = None;
        assert!(!apply_enrolled_response(&mut q, &mut q_dirty, &mut q_cache, &first));
        let mut removed = JsonMap::new();
        removed.insert("pinHash".into(), serde_json::Value::Null);
        assert!(apply_enrolled_response(&mut q, &mut q_dirty, &mut q_cache, &removed));
        assert!(q.pin.is_empty());
        assert!(q.hidden.is_empty());
    }

    #[test]
    fn atomic_write_replaces_file_and_preserves_corrupt_one() {
        let dir = temp_dir("atomic");
        let path = dir.join("rune.json");
        let p = Prefs { glass: 0, background_chosen: true, ..Default::default() };
        p.write_atomic(&path).unwrap();
        let read: Prefs = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(read, p);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temp file left behind");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }

        std::fs::write(&path, b"{not json").unwrap();
        let next = Prefs { glass: 2, background: 1, background_chosen: true, ..Default::default() };
        next.write_atomic(&path).unwrap();
        let backup = dir.join("rune.json.invalid");
        assert_eq!(std::fs::read(&backup).unwrap(), b"{not json");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let read: Prefs = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(read, next);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cached_profile_languages_are_cleaned_and_startup_falls_back_when_invalid() {
        let mut p = Prefs { language: "de".into(), active_profile: "a".into(), ..Default::default() };
        p.profile_languages.insert("a".into(), "fr".into());
        p.profile_languages.insert("b".into(), "klingon".into());
        p.profile_languages.insert("c".into(), "auto".into());
        p.profile_languages.insert("d".into(), " PT_br ".into());
        p.normalize();
        assert_eq!(p.startup_language(), crate::i18n::LanguagePref::Fr);
        assert_eq!(p.profile_languages.get("a").map(String::as_str), Some("fr"));
        assert_eq!(p.profile_languages.get("d").map(String::as_str), Some("pt-BR"));
        assert_eq!(p.profile_languages.len(), 2, "invalid or Auto entries are dropped");
        p.active_profile = "b".into();
        assert_eq!(p.startup_language(), crate::i18n::LanguagePref::De, "a pruned entry falls back to the device choice");
        p.remember_profile_language("b", crate::i18n::LanguagePref::Es);
        assert_eq!(p.startup_language(), crate::i18n::LanguagePref::Es);
        assert!(p.remember_profile_language("b", crate::i18n::LanguagePref::Auto));
        assert_eq!(p.profile_languages.get("b"), None);
        assert_eq!(p.startup_language(), crate::i18n::LanguagePref::De);
    }

    #[test]
    fn legacy_settings_without_a_language_read_auto() {
        let p: Prefs = serde_json::from_slice(br#"{"size":130}"#).unwrap();
        assert_eq!(p.language, "auto");
        assert_eq!(p.size, 130);
    }

    #[test]
    fn a_corrupt_or_odd_language_becomes_canonical_or_auto() {
        let mut p = Prefs { language: " PT_br ".into(), ..Default::default() };
        p.normalize();
        assert_eq!(p.language, "pt-BR");
        let mut bad = Prefs { language: "klingon".into(), ..Default::default() };
        bad.normalize();
        assert_eq!(bad.language, "auto", "a corrupt saved language falls back to Auto");
        let mut empty = Prefs { language: String::new(), ..Default::default() };
        empty.normalize();
        assert_eq!(empty.language, "auto");
        let bytes = serde_json::to_vec(&Prefs { language: "fr".into(), ..Default::default() }).unwrap();
        let back: Prefs = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back.language, "fr");
    }

    #[test]
    fn hidden_categories_compare_as_sets() {
        let p = Prefs { hidden: vec!["News".into(), "Sports".into()], ..Default::default() };
        assert!(enrolled_value_matches("hiddenCategories", &p, &serde_json::json!(["Sports", "News"])));
        let mut q = p.clone();
        let mut dirty = BTreeSet::new();
        let mut cache = Some(JsonMap::new());
        let mut values = JsonMap::new();
        values.insert("hiddenCategories".into(), serde_json::json!(["Sports", "News"]));
        assert!(!apply_enrolled_response(&mut q, &mut dirty, &mut cache, &values));
        assert_eq!(q.hidden, p.hidden, "order-only remote difference must not rewrite local prefs");
    }

    #[test]
    fn write_normalizes_before_serializing() {
        let dir = temp_dir("serialize-normalize");
        let path = dir.join("rune.json");
        let p = Prefs { volume: f32::NAN, glass: 9, ..Default::default() };
        p.write_atomic(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let read: Prefs = serde_json::from_str(&text).unwrap();
        assert_eq!(read.volume, 1.0);
        assert_eq!(read.glass, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

}
