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
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference};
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
use windows::Win32::System::WinRT::{ISystemMediaTransportControlsInterop, RO_INIT_MULTITHREADED, RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize};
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
    subtitle: String,
    /// The poster's name in the film database.
    art: Option<String>,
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
    // The OS takes a signed 100 ns count and refuses nonsense: a length from the engine can be infinite or negative.
    let ticks = if sec.is_finite() { (sec.max(0.0) * 10_000_000.0).min(i64::MAX as f64) as i64 } else { 0 };
    TimeSpan { Duration: ticks }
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
pub(crate) fn find_window() -> Option<HWND> {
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

/// SMTC button numbers are SystemMediaTransportControlsButton's values; each does what its key on a keyboard does.
#[cfg(windows)]
fn command(s: &mut State, tx: &mut Tx, button: i32) {
    use rune::MediaKey;
    let key = match button {
        0 => MediaKey::Play,
        1 => MediaKey::Pause,
        2 => MediaKey::Stop,
        4 => MediaKey::FastForward,
        5 => MediaKey::Rewind,
        6 => MediaKey::Next,
        7 => MediaKey::Previous,
        8 | 9 if s.play.as_ref().is_some_and(crate::Play::is_live) => MediaKey::Next,
        _ => return,
    };
    crate::media_key_action(s, &key, tx);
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
        subtitle: String::new(),
        art: None,
        status: -1,
        next: false,
        prev: false,
        last_pos: -1.0,
        last_dur: -1.0,
        sent: Instant::now(),
    })
}

/// Gets the poster from core, which has it already when it was on a page, and hands it to Windows off the interface's thread.
#[cfg(windows)]
fn fetch(handle: &AppHandle<State>, art: String) {
    crate::net::image_bytes(handle, crate::net::image(&art, "w342"), false, move |_, bytes| {
        let Some(bytes) = bytes else { return };
        std::thread::spawn(move || {
            // SAFETY: this thread's own, and undone at its end.
            let ready = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
            if let Err(e) = show_picture(&art, &bytes) { log(&format!("picture: {e}")); }
            if ready { unsafe { RoUninitialize() }; }
        });
    });
}

#[cfg(windows)]
fn show_picture(art: &str, bytes: &[u8]) -> Result<()> {
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(bytes)?;
    writer.StoreAsync()?.join()?;
    writer.DetachStream()?;
    stream.Seek(0)?;
    let picture = RandomAccessStreamReference::CreateFromStream(&stream)?;
    let slot = SMTC.lock().unwrap();
    // Something else may play by now.
    let Some(m) = slot.as_ref().filter(|m| m.art.as_deref() == Some(art)) else { return Ok(()) };
    let up = m.controls.DisplayUpdater()?;
    up.SetThumbnail(&picture)?;
    up.Update()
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
    let mut slot = SMTC.lock().unwrap();
    // Nothing playing: relinquish the session if we have one, and don't create one at all.
    let Some(crate::outside::Now { title, detail: subtitle, going: playing, live, next: queued, at: t, length: duration, .. }) = crate::outside::Now::of(s) else {
        if let Some(m) = slot.as_mut() {
            if m.status != MediaPlaybackStatus::Closed.0 {
                let _ = m.controls.SetPlaybackStatus(MediaPlaybackStatus::Closed);
                m.status = MediaPlaybackStatus::Closed.0;
            }
        }
        return;
    };
    if slot.is_none() {
        let due = LAST_CREATE.lock().map(|t| t.map_or(true, |t| t.elapsed() >= Duration::from_secs(5))).unwrap_or(true);
        if due {
            if let Ok(mut t) = LAST_CREATE.lock() { *t = Some(Instant::now()); }
            *slot = create(s.handle.clone());
        }
    }
    let Some(m) = slot.as_mut() else { return };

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
    let art = crate::devices::playing_art(s);
    if m.title != title || m.subtitle != subtitle || m.art != art {
        if let Ok(up) = m.controls.DisplayUpdater() {
            if let Ok(v) = up.VideoProperties() {
                let _ = v.SetTitle(&HSTRING::from(title.as_str()));
                let _ = v.SetSubtitle(&HSTRING::from(subtitle.as_str()));
            }
            // The last one's picture, until this one's has come.
            if m.art != art { let _ = up.SetThumbnail(None::<&RandomAccessStreamReference>); }
            let _ = up.Update();
        }
        m.title = title;
        m.subtitle = subtitle;
        if m.art != art {
            m.art = art.clone();
            if let Some(art) = art { fetch(&s.handle, art); }
        }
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
