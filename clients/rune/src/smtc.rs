//! Windows media-session (SMTC) integration: the OS-level transport controls (the media flyout,
//! lock screen, taskbar session UI). Buttons pressed there are applied to the player exactly as
//! `on_key`'s hardware media keys are, and `sync` (called from `poll`) publishes the current
//! title, playback status and timeline back. Windows only; elsewhere a no-op stub.

#[cfg(windows)]
use std::sync::Mutex;
#[cfg(windows)]
use std::time::{Duration, Instant};

#[cfg(windows)]
use windows::core::{HSTRING, Ref, Result, factory};
#[cfg(windows)]
use windows::Foundation::{TimeSpan, TypedEventHandler};
#[cfg(windows)]
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
    PlaybackPositionChangeRequestedEventArgs,
    SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsTimelineProperties,
};
#[cfg(windows)]
use windows::Win32::Foundation::{HWND, LPARAM};
#[cfg(windows)]
use windows::Win32::System::WinRT::{ISystemMediaTransportControlsInterop, RO_INIT_SINGLETHREADED, RoInitialize};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible};

#[cfg(windows)]
use rune::{AppHandle, Tx};
#[cfg(windows)]
use crate::State;

#[cfg(not(windows))]
pub fn sync(_s: &crate::State) {}

#[cfg(windows)]
struct Smtc {
    controls: SystemMediaTransportControls,
    title: String,
    artist: String,
    status: i32,
    next: bool,
    prev: bool,
    last_pos: f64,
    last_dur: f64,
    sent: Instant,
}

#[cfg(windows)]
static SMTC: Mutex<Option<Smtc>> = Mutex::new(None);

/// Last session-create attempt: creation is retried from poll, but a failing GetForWindow must
/// not spin (and log) every poll tick.
#[cfg(windows)]
static LAST_CREATE: Mutex<Option<Instant>> = Mutex::new(None);

#[cfg(windows)]
fn span(sec: f64) -> TimeSpan {
    TimeSpan { Duration: (sec * 10_000_000.0) as i64 }
}

/// Diagnostic log (creation failures are otherwise invisible: the app has no console attached).
#[cfg(windows)]
fn log(msg: &str) {
    use std::io::Write;
    let base = std::env::var_os("APPDATA").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(base.join("jaskTV").join("smtc.log")) {
        let _ = writeln!(f, "{msg}");
    }
}

/// Our top-level window: the visible window owned by this process (Rune creates it after setup).
/// LPARAM carries a (pid, found) pair: the callback compares HWND owners against the pid and
/// stops at the first visible match.
#[cfg(windows)]
fn find_window() -> Option<HWND> {
    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        let state = unsafe { &mut *(lparam.0 as *mut (u32, HWND)) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)); }
        if pid == state.0 && IsWindowVisible(hwnd).as_bool() {
            state.1 = hwnd;
            return false.into();
        }
        true.into()
    }
    let mut state = (std::process::id(), HWND(std::ptr::null_mut()));
    unsafe { EnumWindows(Some(collect), LPARAM((&mut state as *mut (u32, HWND)) as isize)); }
    (!state.1.0.is_null()).then_some(state.1)
}

/// SMTC button numbers are SystemMediaTransportControlsButton's values; the actions mirror
/// `on_key`'s Key::Media handling exactly (On now over a live stream, queue next, restart-if-past-15s).
#[cfg(windows)]
fn command(s: &mut State, tx: &mut Tx, button: i32) {
    let Some(p) = s.play.as_ref() else { return };
    let (playing, live, queued, t) = (p.playing(), p.is_live(), !p.queue.is_empty(), p.time());
    match button {
        0 => if !playing { if let Some(p) = &mut s.play { p.toggle(); } }
        1 => if playing { if let Some(p) = &mut s.play { p.toggle(); } }
        2 => s.stop(tx),
        4 => s.seek_to(t + 10.0),
        5 => s.seek_to(t - 10.0),
        6 => if live { s.open_on_now("pause", tx); } else if queued { s.next(tx); }
        7 => if live { s.open_on_now("pause", tx); } else if t > 15.0 { s.seek_to(0.0); }
        8 | 9 => if live { s.open_on_now("pause", tx); }
        _ => {}
    }
}

#[cfg(windows)]
fn create(handle: AppHandle<State>) -> Option<Smtc> {
    // The framework may already have initialized WinRT on this thread; either way, ignore the result.
    let _ = unsafe { RoInitialize(RO_INIT_SINGLETHREADED) };
    let hwnd = match find_window() {
        Some(h) => h,
        None => { log("create: window not found"); return None; }
    };
    let interop = match factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>() {
        Ok(v) => v,
        Err(e) => { log(&format!("create: interop factory: {e}")); return None; }
    };
    let controls: SystemMediaTransportControls = match unsafe { interop.GetForWindow(hwnd) } {
        Ok(v) => v,
        Err(e) => { log(&format!("create: GetForWindow: {e}")); return None; }
    };
    log("create: session created");
    // Enabled is what lets this session take exclusive control of media keys while playing
    // (and relinquish it again when the status goes Closed below).
    let _ = controls.SetIsEnabled(true);
    for on in [
        controls.SetIsPlayEnabled(true),
        controls.SetIsPauseEnabled(true),
        controls.SetIsStopEnabled(true),
        controls.SetIsFastForwardEnabled(true),
        controls.SetIsRewindEnabled(true),
    ] {
        let _ = on;
    }
    if let Ok(up) = controls.DisplayUpdater() {
        let _ = up.SetType(MediaPlaybackType::Video);
    }
    let h = handle.clone();
    let _ = controls.ButtonPressed(&TypedEventHandler::new(
        move |_: Ref<SystemMediaTransportControls>, args: Ref<SystemMediaTransportControlsButtonPressedEventArgs>| -> Result<()> {
            let button = args.unwrap().Button()?.0;
            log(&format!("button {button}"));
            h.update(move |s, tx| command(s, tx, button));
            Ok(())
        },
    ));
    let _ = controls.PlaybackPositionChangeRequested(&TypedEventHandler::new(
        move |_: Ref<SystemMediaTransportControls>, args: Ref<PlaybackPositionChangeRequestedEventArgs>| -> Result<()> {
            let at = args.unwrap().RequestedPlaybackPosition()?.Duration as f64 / 10_000_000.0;
            handle.update(move |s, _tx| {
                if s.play.as_ref().is_some_and(|p| !p.is_live()) { s.seek_to(at); }
            });
            Ok(())
        },
    ));
    Some(Smtc {
        controls,
        title: String::new(),
        artist: String::new(),
        status: -1,
        next: false,
        prev: false,
        last_pos: -1.0,
        last_dur: -1.0,
        sent: Instant::now(),
    })
}

/// Publish the player's current title/status/timeline to the OS session (creating it on first
/// playback). Called every poll; sends only what changed, plus a timeline refresh every 2 s while
/// playing so the session's extrapolated position can't drift far from the truth.
/// The window its session belongs to closed: the next one gets a session of its own.
#[cfg(windows)]
pub fn window_gone() {
    if let Some(m) = SMTC.lock().unwrap().take() { let _ = m.controls.SetPlaybackStatus(MediaPlaybackStatus::Closed); }
    if let Ok(mut t) = LAST_CREATE.lock() { *t = None; }
}

#[cfg(windows)]
pub fn sync(s: &State) {
    let snap = s.play.as_ref().map(|p| {
        (
            p.item.title.clone(),
            p.item.subtitle.clone().unwrap_or_default(),
            p.playing() && p.error.is_none(),
            p.is_live(),
            !p.queue.is_empty(),
            p.time(),
            p.duration,
        )
    });
    let mut slot = SMTC.lock().unwrap();
    // Nothing playing: relinquish the session if we have one, and don't create one at all.
    if snap.is_none() {
        if let Some(m) = slot.as_mut() {
            if m.status != MediaPlaybackStatus::Closed.0 {
                let _ = m.controls.SetPlaybackStatus(MediaPlaybackStatus::Closed);
                m.status = MediaPlaybackStatus::Closed.0;
            }
        }
        return;
    }
    if slot.is_none() {
        let due = LAST_CREATE.lock().map(|t| t.map_or(true, |t| t.elapsed() >= Duration::from_secs(5))).unwrap_or(true);
        if due {
            if let Ok(mut t) = LAST_CREATE.lock() { *t = Some(Instant::now()); }
            *slot = create(s.handle.clone());
        }
    }
    let Some(m) = slot.as_mut() else { return };
    let (title, artist, playing, live, queued, t, duration) = snap.unwrap();

    let status = if playing { MediaPlaybackStatus::Playing } else { MediaPlaybackStatus::Paused };
    if m.status != status.0 {
        let _ = m.controls.SetPlaybackStatus(status);
        m.status = status.0;
        log(&format!("status {} title={title}", status.0));
    }
    let next = live || queued;
    if m.next != next {
        let _ = m.controls.SetIsNextEnabled(next);
        m.next = next;
    }
    let prev = live || t > 15.0;
    if m.prev != prev {
        let _ = m.controls.SetIsPreviousEnabled(prev);
        m.prev = prev;
    }
    if m.title != title || m.artist != artist {
        if let Ok(up) = m.controls.DisplayUpdater() {
            if let Ok(mp) = up.MusicProperties() {
                let _ = mp.SetTitle(&HSTRING::from(title.as_str()));
                let _ = mp.SetArtist(&HSTRING::from(artist.as_str()));
            }
            let _ = up.Update();
        }
        m.title = title;
        m.artist = artist;
    }
    if !live && duration > 0.0 {
        let due = m.sent.elapsed() >= Duration::from_secs(2);
        if due || (duration - m.last_dur).abs() > 0.5 || (t - m.last_pos).abs() > 5.0 {
            if let Ok(tl) = SystemMediaTransportControlsTimelineProperties::new() {
                let _ = tl.SetStartTime(span(0.0));
                let _ = tl.SetEndTime(span(duration));
                let _ = tl.SetMinSeekTime(span(0.0));
                let _ = tl.SetMaxSeekTime(span(duration));
                let _ = tl.SetPosition(span(t));
                let _ = m.controls.UpdateTimelineProperties(&tl);
            }
            m.last_pos = t;
            m.last_dur = duration;
            m.sent = Instant::now();
        }
    }
}
