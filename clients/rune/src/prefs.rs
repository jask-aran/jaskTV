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
    /// Off, English, English for non-English audio.
    pub subtitles: u8,
    /// On a TV, switch the display's refresh rate to suit what's playing.
    pub match_frame_rate: bool,
}

impl Default for Prefs {
    fn default() -> Self { Prefs { size: 0, glass: 1, background: 0, reduce_motion: false, autoplay: true, audio_language: 0, subtitles: 0, match_frame_rate: true } }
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
