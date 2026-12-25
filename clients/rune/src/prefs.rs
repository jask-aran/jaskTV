//! The app's settings (the Settings page), kept in `%APPDATA%\jaskTV\rune.json` natively. The browser keeps them for
//! the visit only.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Interface size: 0 fits the screen (as before), else a percentage.
    pub size: u32,
    /// The glass panels: 0 clear, 1 frosted, 2 solid.
    pub glass: u8,
    /// The coloured background: 0 moving, 1 still, 2 off.
    pub background: u8,
    pub reduce_motion: bool,
    pub autoplay: bool,
    /// File default, English, original.
    pub audio_language: u8,
    /// 0 match display, 1 highest, otherwise a preferred maximum resolution in lines.
    pub source_height: u32,
    /// Off, English, English for non-English audio.
    pub subtitles: u8,
    /// On a TV, switch the display's refresh rate to suit what's playing.
    pub match_frame_rate: bool,
    /// Player aspect: false = fit content (the whole picture, letterboxed), true = fill (cropped to the screen).
    pub fill: bool,
    /// Player volume as a gain (1.0 = 100%; the slider/boost range is 0..2).
    pub volume: f32,
    /// Last API keys entered on this device, kept so they can be transferred to a connected
    /// server that has none yet (the accountless hand-off; signed-in cores sync them as records).
    pub tmdb_key: String,
    pub omdb_key: String,
    /// The family PIN, kept as a hash (`pin_hash`), or empty when none is set.
    pub pin: String,
    /// Live TV categories hidden behind the PIN.
    pub hidden: Vec<String>,
    /// Show hidden categories anyway (set from the parental controls, behind the PIN).
    pub hidden_unlocked: bool,
    /// Games and programmes to be told about when they start, and teams to be told about every time. This device only.
    pub reminders: Vec<Reminder>,
    pub remind_teams: Vec<String>,
    /// The one-time welcome choice was made (sign in, add a playlist, use a server, or not now): never shown again.
    pub welcomed: bool,
    /// A server entered by hand (Settings / welcome): its address, and its access secret when it has one.
    /// Empty address: the embedded core (or JASKTV_SERVER) as before.
    pub server_base: String,
    pub server_secret: String,
}

/// `at`: when it starts (ms). `keys`: the channels to open, best first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reminder { pub id: String, pub title: String, pub at: i64, pub keys: Vec<String> }

/// A hash of a PIN, so the settings file doesn't hold it as written. The same hash the Compose app
/// syncs (SHA-256 of "opentv-pin::<pin>"), so a PIN set here unlocks there and the other way round.
pub fn pin_hash(pin: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(format!("opentv-pin::{pin}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

impl Default for Prefs {
    fn default() -> Self { Prefs { size: 0, glass: 1, background: 0, reduce_motion: false, autoplay: true, audio_language: 0, source_height: 0, subtitles: 0, match_frame_rate: true, fill: false, volume: 1.0, tmdb_key: String::new(), omdb_key: String::new(), pin: String::new(), hidden: Vec::new(), hidden_unlocked: false, reminders: Vec::new(), remind_teams: Vec::new(), welcomed: false, server_base: String::new(), server_secret: String::new() } }
}

#[cfg(target_os = "android")]
fn path() -> Option<std::path::PathBuf> { Some(rune::android::files_dir()?.join("rune.json")) }

#[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
fn path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("APPDATA").or_else(|| std::env::var_os("XDG_CONFIG_HOME")).map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))?;
    Some(base.join("jaskTV").join("rune.json"))
}

impl Prefs {
    pub fn load() -> Prefs {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(p) = path().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()) { return p; }
        Prefs::default()
    }

    pub fn save(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(p) = path() {
            if let Some(dir) = p.parent() { let _ = std::fs::create_dir_all(dir); }
            if let Ok(b) = serde_json::to_vec_pretty(self) { let _ = std::fs::write(p, b); }
        }
    }
}
