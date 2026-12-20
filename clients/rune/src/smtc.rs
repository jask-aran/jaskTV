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

#[cfg(windows)]
fn span(sec: f64) -> TimeSpan {
    TimeSpan { Duration: (sec * 10_000_000.0) as i64 }
}

/// Our top-level window: the visible window owned by this process (Rune creates it after setup).
#[cfg(windows)]
fn find_window() -> Option<HWND> {
    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)); }
        if pid as u32 == lparam.0 as u32 && IsWindowVisible(hwnd).as_bool() {
            unsafe { *(lparam.0 as *mut HWND) = hwnd; }
            return false.into();
        }
        true.into()
    }
    let mut found = HWND(std::ptr::null_mut());
    unsafe { EnumWindows(Some(collect), LPARAM((&mut found as *mut HWND) as isize)); }
    (!found.0.is_null()).then_some(found)
}

/// SMTC button numbers are SystemMediaTransportControlsButton's values; the actions mirror
/// `on_key`'s Key::Media handling exactly (live channel up/down, queue next, restart-if-past-15s).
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
        6 => if live { s.channel(1); } else if queued { s.next(tx); }
        7 => if live { s.channel(-1); } else if t > 15.0 { s.seek_to(0.0); }
        8 => if live { s.channel(1); }
        9 => if live { s.channel(-1); }
        _ => {}
    }
}

#[cfg(windows)]
fn create(handle: AppHandle<State>) -> Option<Smtc> {
    // The framework may already have initialized WinRT on this thread; either way, ignore the result.
    let _ = unsafe { RoInitialize(RO_INIT_SINGLETHREADED) };
    let hwnd = find_window()?;
    let interop = factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>().ok()?;
    let controls: SystemMediaTransportControls = unsafe { interop.GetForWindow(hwnd).ok()? };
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
    if let Some(m) = slot.as_mut() {
        if snap.is_none() {
            if m.status != MediaPlaybackStatus::Closed.0 {
                let _ = m.controls.SetPlaybackStatus(MediaPlaybackStatus::Closed);
                m.status = MediaPlaybackStatus::Closed.0;
            }
            return;
        }
    }
    if slot.is_none() {
        *slot = create(s.handle.clone());
    }
    let Some(m) = slot.as_mut() else { return };
    let (title, artist, playing, live, queued, t, duration) = snap.unwrap();

    let status = if playing { MediaPlaybackStatus::Playing } else { MediaPlaybackStatus::Paused };
    if m.status != status.0 {
        let _ = m.controls.SetPlaybackStatus(status);
        m.status = status.0;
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
