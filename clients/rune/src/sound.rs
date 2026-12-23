//! TV navigation sounds: the same `jask_nav.wav` tick and `jask_select.wav` pop the old Compose
//! Android TV app shipped (copied into this client tree at `android/res/raw`, so the paths stay
//! inside the tree in every build layout). Desktop/Windows plays the embedded WAVs through
//! Rune's audio clip player; Android routes to JaskActivity's SoundPool so it follows the
//! device's sonification/sound-effects volume. Other platforms (web) are silent.

pub const NAV: u8 = 0;
pub const SELECT: u8 = 1;

#[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
mod imp {
    use std::sync::OnceLock;
    use std::time::Duration;
    use rune::{AudioClip, AudioClipPlayer, AudioOutputSpec, SampleFormat};

    fn players() -> Option<&'static [AudioClipPlayer; 2]> {
        static PLAYERS: OnceLock<Option<[AudioClipPlayer; 2]>> = OnceLock::new();
        PLAYERS.get_or_init(|| {
            fn open(bytes: &[u8]) -> Option<AudioClipPlayer> {
                let clip = AudioClip::from_wav_bytes(bytes).ok()?;
                let spec = AudioOutputSpec::new(SampleFormat::F32, clip.sample_rate(), clip.channels())
                    .buffer_duration(Duration::from_millis(180))
                    .target_latency(Duration::from_millis(16))
                    .app_name("jaskTV")
                    .stream_name("Navigation");
                AudioClipPlayer::open_with_spec(clip, spec).ok()
            }
            Some([
                open(include_bytes!("../android/res/raw/jask_nav.wav"))?,
                open(include_bytes!("../android/res/raw/jask_select.wav"))?,
            ])
        }).as_ref()
    }

    pub fn play(kind: u8) {
        if let Some(players) = players() {
            let p = &players[(kind as usize).min(1)];
            // Re-trigger the short clip from its start on every focus/select tick.
            p.stop();
            p.play();
        }
    }
}

#[cfg(target_os = "android")]
mod imp {
    // android::nav_sound resolves JaskActivity.playNavSound (cached class/method IDs, this thread's
    // cached JNIEnv); the Java side posts it to the main thread, so SoundPool work stays there.
    pub fn play(kind: u8) { crate::android::nav_sound(kind); }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    pub fn play(_kind: u8) {}
}

pub fn play(kind: u8) {
    // Throttle the focus tick only: held-arrow repeats land at >=60 ms (the TV arrow
    // ramp floor), so a 45 ms floor never drops a real step, but duplicate ticks from
    // overlapping paths (focus-change poll + key handlers firing together) no longer
    // restart the clip / re-post to SoundPool twice in the same instant. Select pops
    // are discrete presses and always play.
    #[cfg(not(target_arch = "wasm32"))]
    if kind == NAV {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::OnceLock;
        use std::time::Instant;
        static START: OnceLock<Instant> = OnceLock::new();
        static LAST_NAV_MS: AtomicU64 = AtomicU64::new(0);
        let now_ms = START.get_or_init(Instant::now).elapsed().as_millis() as u64;
        let last = LAST_NAV_MS.load(Ordering::Relaxed);
        if last != 0 && now_ms.saturating_sub(last) < 45 { return; }
        LAST_NAV_MS.store(now_ms.max(1), Ordering::Relaxed);
    }
    imp::play(kind);
}
