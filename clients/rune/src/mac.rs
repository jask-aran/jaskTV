//! The player engine on macOS and Linux: libmpv (its C API, declared by hand below; no crate) decoding with `hwdec=auto-copy` and
//! drawing through its software render API into CPU pictures that Rune shows as a `NativeSurface`. mpv plays the sound
//! itself and burns the subtitles into the picture. The first Mac build: working matters more than speed.
//!
//! The provider allows one connection at a time and counts a closed one for minutes, so a film that `backend::film`
//! gives is read through film.rs (as video.rs does with its hooks): mpv is handed the made-up address `jtv://film`
//! and asks this file's `stream_cb` for its bytes. Anything else (live, playlists, files on this device) is given to
//! mpv as an address. No address is ever logged: they contain logins.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use rune::native_surface::{ByteFrame, ColorInfo, Format, Matrix, PlaneRecycler, Transfer};
use rune::{NativeSurface, Waker};

use crate::backend::{self, Backend, Place, Reading, Track};
use crate::film::Film;
use crate::remote::Got;
use crate::subs::{How, Subtitles};

// ---- libmpv (client.h, render.h, stream_cb.h) ----

#[repr(C)] struct MpvHandle { _p: [u8; 0] }
#[repr(C)] struct MpvRender { _p: [u8; 0] }
#[repr(C)] struct RenderParam { kind: c_int, data: *mut c_void }
#[repr(C)] struct Event { id: c_int, error: c_int, reply_userdata: u64, data: *mut c_void }
#[repr(C)] struct LogMessage { prefix: *const c_char, level: *const c_char, text: *const c_char, log_level: c_int }
#[repr(C)] struct EndFile { reason: c_int, error: c_int }
#[repr(C)] struct StreamInfo {
    cookie: *mut c_void,
    read_fn: extern "C" fn(*mut c_void, *mut c_char, u64) -> i64,
    seek_fn: extern "C" fn(*mut c_void, i64) -> i64,
    size_fn: extern "C" fn(*mut c_void) -> i64,
    close_fn: extern "C" fn(*mut c_void),
    cancel_fn: extern "C" fn(*mut c_void),
}

const FORMAT_FLAG: c_int = 3;
const FORMAT_INT64: c_int = 4;
const FORMAT_DOUBLE: c_int = 5;
const EVENT_SHUTDOWN: c_int = 1;
const EVENT_LOG: c_int = 2;
const EVENT_END_FILE: c_int = 7;
const EVENT_FILE_LOADED: c_int = 8;
const END_EOF: c_int = 0;
const END_ERROR: c_int = 4;
const RENDER_API_TYPE: c_int = 1;
const RENDER_SW_SIZE: c_int = 17;
const RENDER_SW_FORMAT: c_int = 18;
const RENDER_SW_STRIDE: c_int = 19;
const RENDER_SW_POINTER: c_int = 20;
const UPDATE_FRAME: u64 = 1;
const ERROR_UNSUPPORTED: i64 = -18;

#[link(name = "mpv")]
unsafe extern "C" {
    fn mpv_create() -> *mut MpvHandle;
    fn mpv_initialize(h: *mut MpvHandle) -> c_int;
    fn mpv_terminate_destroy(h: *mut MpvHandle);
    fn mpv_set_option_string(h: *mut MpvHandle, name: *const c_char, data: *const c_char) -> c_int;
    fn mpv_command(h: *mut MpvHandle, args: *const *const c_char) -> c_int;
    fn mpv_command_async(h: *mut MpvHandle, reply: u64, args: *const *const c_char) -> c_int;
    fn mpv_set_property_async(h: *mut MpvHandle, reply: u64, name: *const c_char, format: c_int, data: *mut c_void) -> c_int;
    fn mpv_get_property(h: *mut MpvHandle, name: *const c_char, format: c_int, data: *mut c_void) -> c_int;
    fn mpv_get_property_string(h: *mut MpvHandle, name: *const c_char) -> *mut c_char;
    fn mpv_free(data: *mut c_void);
    fn mpv_wait_event(h: *mut MpvHandle, timeout: f64) -> *mut Event;
    fn mpv_error_string(code: c_int) -> *const c_char;
    fn mpv_request_log_messages(h: *mut MpvHandle, level: *const c_char) -> c_int;
    fn mpv_stream_cb_add_ro(h: *mut MpvHandle, protocol: *const c_char, user: *mut c_void,
        open: extern "C" fn(*mut c_void, *mut c_char, *mut StreamInfo) -> c_int) -> c_int;
    fn mpv_render_context_create(res: *mut *mut MpvRender, h: *mut MpvHandle, params: *mut RenderParam) -> c_int;
    fn mpv_render_context_set_update_callback(ctx: *mut MpvRender, cb: Option<extern "C" fn(*mut c_void)>, data: *mut c_void);
    fn mpv_render_context_update(ctx: *mut MpvRender) -> u64;
    fn mpv_render_context_render(ctx: *mut MpvRender, params: *mut RenderParam) -> c_int;
    fn mpv_render_context_free(ctx: *mut MpvRender);
}

fn c(s: &str) -> CString { CString::new(s.replace('\0', "")).unwrap_or_default() }
fn why(code: c_int) -> String {
    // SAFETY: mpv returns a static string for any code.
    unsafe { CStr::from_ptr(mpv_error_string(code)).to_string_lossy().into_owned() }
}

/// An mpv handle that may be used from any thread (libmpv's client API is thread safe).
#[derive(Clone, Copy)]
struct H(*mut MpvHandle);
unsafe impl Send for H {}
unsafe impl Sync for H {}

impl H {
    fn option(self, name: &str, value: &str) { unsafe { mpv_set_option_string(self.0, c(name).as_ptr(), c(value).as_ptr()); } }
    fn command(self, args: &[&str]) {
        let owned: Vec<CString> = args.iter().map(|a| c(a)).collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|a| a.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        // Asked, not waited for: the UI thread never blocks on the player.
        unsafe { mpv_command_async(self.0, 0, ptrs.as_ptr()); }
    }
    fn set_flag(self, name: &str, on: bool) { let mut v: c_int = on as c_int; unsafe { mpv_set_property_async(self.0, 0, c(name).as_ptr(), FORMAT_FLAG, (&mut v as *mut c_int).cast()); } }
    fn set_double(self, name: &str, value: f64) { let mut v = value; unsafe { mpv_set_property_async(self.0, 0, c(name).as_ptr(), FORMAT_DOUBLE, (&mut v as *mut f64).cast()); } }
    fn set_text(self, name: &str, value: &str) { self.command(&["set", name, value]); }
    fn double(self, name: &str) -> Option<f64> {
        let mut v = 0.0f64;
        (unsafe { mpv_get_property(self.0, c(name).as_ptr(), FORMAT_DOUBLE, (&mut v as *mut f64).cast()) } >= 0).then_some(v)
    }
    fn int(self, name: &str) -> Option<i64> {
        let mut v = 0i64;
        (unsafe { mpv_get_property(self.0, c(name).as_ptr(), FORMAT_INT64, (&mut v as *mut i64).cast()) } >= 0).then_some(v)
    }
    fn flag(self, name: &str) -> Option<bool> {
        let mut v: c_int = 0;
        (unsafe { mpv_get_property(self.0, c(name).as_ptr(), FORMAT_FLAG, (&mut v as *mut c_int).cast()) } >= 0).then_some(v != 0)
    }
    fn text(self, name: &str) -> Option<String> {
        let p = unsafe { mpv_get_property_string(self.0, c(name).as_ptr()) };
        if p.is_null() { return None; }
        let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
        unsafe { mpv_free(p.cast()); }
        Some(s)
    }
}

// ---- reading the film for mpv ----

/// What `jtv://film` opens: the film, and the flag that ends every wait when the player is closed.
struct Source { film: Arc<Film>, quit: Arc<AtomicBool>, broke: Arc<AtomicBool> }
struct Reader { film: Arc<Film>, quit: Arc<AtomicBool>, pos: u64, cancelled: AtomicBool, broke: Arc<AtomicBool> }

extern "C" fn stream_open(user: *mut c_void, uri: *mut c_char, info: *mut StreamInfo) -> c_int {
    // SAFETY: `user` is the Arc<Source> leaked by `play` until the player is gone; `info` is mpv's, to fill in.
    let (src, uri) = unsafe { (&*user.cast::<Source>(), CStr::from_ptr(uri).to_string_lossy().into_owned()) };
    if uri != "jtv://film" { return -13; }
    let reader = Box::new(Reader { film: src.film.clone(), quit: src.quit.clone(), pos: 0, cancelled: AtomicBool::new(false), broke: src.broke.clone() });
    unsafe {
        *info = StreamInfo { cookie: Box::into_raw(reader).cast(), read_fn: stream_read, seek_fn: stream_seek, size_fn: stream_size,
            close_fn: stream_close, cancel_fn: stream_cancel };
    }
    0
}

extern "C" fn stream_read(cookie: *mut c_void, buf: *mut c_char, n: u64) -> i64 {
    // SAFETY: the cookie is the Reader made by `stream_open`, and mpv gives `n` writable bytes at `buf`.
    let r = unsafe { &mut *cookie.cast::<Reader>() };
    let out = unsafe { std::slice::from_raw_parts_mut(buf.cast::<u8>(), (n as usize).min(1 << 20)) };
    loop {
        if r.quit.load(Ordering::Acquire) || r.cancelled.load(Ordering::Acquire) { return -1; }
        match r.film.read(r.pos, out) {
            Ok(Got::Bytes(0)) | Ok(Got::Waiting) => continue,
            Ok(Got::Bytes(k)) => { r.pos += k as u64; return k as i64; }
            Ok(Got::End) => return 0,
            // mpv takes this for the end of the film: `play` tells the two apart.
            Err(_) => { r.broke.store(true, Ordering::Release); return -1; }
        }
    }
}

extern "C" fn stream_seek(cookie: *mut c_void, to: i64) -> i64 {
    let r = unsafe { &mut *cookie.cast::<Reader>() };
    if to < 0 { return -1; }
    r.pos = to as u64;
    to
}

extern "C" fn stream_size(cookie: *mut c_void) -> i64 {
    let r = unsafe { &*cookie.cast::<Reader>() };
    r.film.size().map_or(ERROR_UNSUPPORTED, |s| s as i64)
}

extern "C" fn stream_close(cookie: *mut c_void) { drop(unsafe { Box::from_raw(cookie.cast::<Reader>()) }); }
extern "C" fn stream_cancel(cookie: *mut c_void) { unsafe { &*cookie.cast::<Reader>() }.cancelled.store(true, Ordering::Release); }

// ---- one stream at a time on each lane ----

static ACTIVE: Mutex<[bool; backend::LANES as usize]> = Mutex::new([false; backend::LANES as usize]);
static CLOSED: Condvar = Condvar::new();
struct Lease { lane: usize }
impl Lease {
    fn acquire(lane: u8, quit: &AtomicBool) -> Option<Lease> {
        let lane = usize::from(lane).min(backend::LANES as usize - 1);
        let mut active = ACTIVE.lock().unwrap();
        while active[lane] && !quit.load(Ordering::Acquire) { active = CLOSED.wait_timeout(active, Duration::from_millis(100)).unwrap().0; }
        if quit.load(Ordering::Acquire) { return None; }
        active[lane] = true;
        Some(Lease { lane })
    }
}
impl Drop for Lease { fn drop(&mut self) { ACTIVE.lock().unwrap()[self.lane] = false; CLOSED.notify_all(); } }

// ---- the player ----

/// What the UI thread reads: filled by the poll thread, so no getter ever waits on mpv.
#[derive(Default, Clone)]
struct Snap {
    time: f64, duration: f64, speed: f64, paused: bool, ended: bool, waiting: bool, loaded: bool, picture: bool,
    audio: i32, subtitle: i32, size: (u32, u32), cache_time: f64, fps: f64, dropped: u64,
    tracks: Option<Arc<[Track]>>, error: Option<String>,
}

/// What the UI asked of this pane's sound, kept with the player so a handle opened later starts with it.
struct Sound { volume: f32, audible: bool }

struct Shared {
    quit: Arc<AtomicBool>,
    snap: Mutex<Snap>,
    mpv: Mutex<Option<H>>,
    sound: Mutex<Sound>,
    /// Playback memory in MB and the film holding it, rebalanced by Multiview without reopening the stream.
    memory: Mutex<(u32, Weak<Film>)>,
    /// What was asked for before mpv was ready, and what the player has now.
    subtitle: Mutex<Option<How>>,
    waker: Option<Waker>,
    frames: AtomicU64,
    opened: Instant,
    /// A live stream that has only shown one flat colour since it opened, for long enough to say so.
    black: AtomicBool,
}

impl Shared {
    fn wake(&self) { if let Some(w) = &self.waker { w(); } }
    fn with(&self, f: impl FnOnce(H)) { if let Some(h) = *self.mpv.lock().unwrap() { f(h); } }
    /// Changes the film and packet-queue memory limits in place while the pane keeps playing.
    fn set_memory(&self, memory: (u32, u32)) {
        let mb = memory.0;
        let mut held = self.memory.lock().unwrap();
        held.0 = mb;
        if let Some(f) = held.1.upgrade() { f.set_limit(backend::film_share(mb)); }
        if let Some(h) = *self.mpv.lock().unwrap() { h.set_text("demuxer-max-bytes", &backend::queues(mb).to_string()); }
    }
    /// Sets the queue limit on a newly published handle from the latest memory budget, even if rebalanced during open.
    fn apply_memory(&self, h: H) {
        let held = self.memory.lock().unwrap();
        h.set_text("demuxer-max-bytes", &backend::queues(held.0).to_string());
    }
    /// Publishes the mpv handle with the pane's sound and the latest subtitle settings already applied.
    fn publish(&self, h: H) {
        let sound = self.sound.lock().unwrap();
        let subtitle = *self.subtitle.lock().unwrap();
        let mut mpv = self.mpv.lock().unwrap();
        h.set_double("volume", f64::from(sound.volume.clamp(0.0, 2.0)) * 100.0);
        h.set_flag("mute", !sound.audible);
        if let Some(how) = subtitle { apply_subtitles(h, how); }
        *mpv = Some(h);
    }
    fn set_subtitles(&self, how: How) {
        let mut subtitle = self.subtitle.lock().unwrap();
        if *subtitle == Some(how) { return; }
        *subtitle = Some(how);
        let mpv = self.mpv.lock().unwrap();
        if let Some(h) = *mpv { apply_subtitles(h, how); }
    }
}

pub struct Mac { surface: NativeSurface, shared: Arc<Shared> }

/// Pictures handed back by Rune, to draw the next into without allocating 8 MB each time.
struct Pool(Mutex<Vec<Vec<u8>>>);
impl PlaneRecycler for Pool { fn recycle(&self, planes: [Vec<u8>; 2]) { let [a, _] = planes; let mut p = self.0.lock().unwrap(); if p.len() < 6 { p.push(a); } } }

/// The app's settings that need a folder: macOS keeps them in Application Support and Linux in ~/.local/share, where Windows has %APPDATA%. Every
/// path in the app that asks for `APPDATA` then finds it. Called first, before any other thread runs.
pub fn init() {
    // mpv formats numbers by the locale: "1.5" must not become "1,5". Once, before any player thread runs.
    unsafe { libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr()); }
    app_folder();
    keep_log();
}

/// An app opened from the Finder has nowhere to write what it says: it goes to jaskTV/jasktv.log beside its settings, that
/// never gets big, as on Windows (tray.rs). One started in a terminal says it there.
fn keep_log() {
    use std::os::fd::IntoRawFd;
    // SAFETY: a question about a descriptor, and a copy of one just opened over it.
    if unsafe { libc::isatty(2) } == 1 { return; }
    let Some(path) = std::env::var_os("APPDATA").map(|d| std::path::PathBuf::from(d).join("jaskTV").join("jasktv.log")) else { return };
    let _ = path.parent().map(std::fs::create_dir_all);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 4_000_000) { let _ = std::fs::rename(&path, path.with_extension("old.log")); }
    if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) { unsafe { libc::dup2(f.into_raw_fd(), 2); } }
}

fn app_folder() {
    if std::env::var_os("APPDATA").is_some() { return; }
    if let Some(home) = std::env::var_os("HOME") {
        let home = std::path::PathBuf::from(home);
        #[cfg(target_os = "macos")]
        let dir = home.join("Library").join("Application Support");
        #[cfg(not(target_os = "macos"))]
        let dir = std::env::var_os("XDG_DATA_HOME").map(std::path::PathBuf::from).filter(|d| d.is_absolute()).unwrap_or_else(|| home.join(".local/share"));
        // SAFETY: before the app starts any thread of its own.
        unsafe { std::env::set_var("APPDATA", dir); }
    }
}

/// The local time `seconds` from now ("9:41 PM"), as the other engines show it.
pub fn wall_time(seconds: f64) -> String {
    // SAFETY: plain C time calls on values of ours.
    unsafe {
        let t = libc::time(std::ptr::null_mut()) + seconds.max(0.0) as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() { return String::new(); }
        let hour = tm.tm_hour;
        format!("{}:{:02} {}", (hour + 11) % 12 + 1, tm.tm_min, if hour < 12 { "AM" } else { "PM" })
    }
}

fn new_shared(quit: Arc<AtomicBool>, start: f64, volume: f32, waker: Option<Waker>) -> Arc<Shared> {
    Arc::new(Shared {
        quit,
        snap: Mutex::new(Snap { speed: 1.0, audio: -1, subtitle: -1, time: start, ..Default::default() }),
        mpv: Mutex::new(None),
        sound: Mutex::new(Sound { volume, audible: true }),
        memory: Mutex::new((0, Weak::new())),
        subtitle: Mutex::new(None),
        waker,
        frames: AtomicU64::new(0),
        opened: Instant::now(),
        black: AtomicBool::new(false),
    })
}

impl Mac {
    pub fn open_after(url: String, start: f64, waker: Option<Waker>, prefs: crate::prefs::Prefs, delay: Duration) -> Mac {
        Self::open_after_lane(0, url, start, waker, prefs, delay)
    }

    pub fn open_after_lane(lane: u8, url: String, start: f64, waker: Option<Waker>, prefs: crate::prefs::Prefs, delay: Duration) -> Mac {
        let surface = NativeSurface::new();
        if let Some(w) = &waker { surface.set_waker(w.clone()); }
        let quit = Arc::new(AtomicBool::new(false));
        let shared = new_shared(quit.clone(), start, prefs.volume, waker);
        shared.memory.lock().unwrap().0 = prefs.film_memory(false);
        let (s, surf) = (shared.clone(), surface.clone());
        std::thread::Builder::new().name("mpv-open".into()).spawn(move || {
            std::thread::sleep(delay);
            if s.quit.load(Ordering::Acquire) { return; }
            if let Err(e) = play(&url, start, &s, surf, prefs, lane) {
                if !s.quit.load(Ordering::Acquire) && e != "closed" { s.snap.lock().unwrap().error = Some(e); }
            }
            s.wake();
        }).ok();
        Mac { surface, shared }
    }
}

/// The mpv properties for the app's subtitle look (size, height, colour, weight and background).
fn subtitle_props(how: &How) -> Vec<(&'static str, String)> {
    let strength = how.strength.min(2) as usize;
    let mut p = vec![
        ("sub-delay", format!("{:.3}", f64::from(how.later_ms) / 1000.0)),
        ("sub-scale", format!("{:.2}", how.scale.max(0.1))),
        ("sub-pos", match how.height.min(2) { 0 => "100", 1 => "94", _ => "86" }.to_string()),
        ("sub-ass-override", if how.own { "no" } else { "force" }.to_string()),
        ("sub-color", format!("#{:06X}", crate::subs::INKS[how.ink.min(3) as usize].1)),
        ("sub-bold", if how.weight >= 1 { "yes" } else { "no" }.to_string()),
    ];
    match how.back.min(3) {
        crate::subs::NO_BACK => {
            p.extend([("sub-border-style", "outline-and-shadow".to_string()), ("sub-border-size", "0".to_string()), ("sub-shadow-offset", "0".to_string())]);
        }
        crate::subs::SHADOW => {
            p.extend([("sub-border-style", "outline-and-shadow".to_string()), ("sub-border-size", "0".to_string()), ("sub-shadow-offset", ["1", "2", "3"][strength].to_string()), ("sub-shadow-color", "#000000".to_string())]);
        }
        crate::subs::OUTLINE => {
            p.extend([("sub-border-style", "outline-and-shadow".to_string()), ("sub-border-size", ["1.5", "2.5", "3.5"][strength].to_string()), ("sub-shadow-offset", "0".to_string()), ("sub-border-color", "#000000".to_string())]);
        }
        _ => {
            p.extend([("sub-border-style", "opaque-box".to_string()), ("sub-back-color", "#000000".to_string()), ("sub-border-color", "#000000".to_string()), ("sub-border-size", "0".to_string()), ("sub-shadow-offset", "0".to_string())]);
        }
    }
    p
}

fn apply_subtitles(h: H, how: How) {
    for (name, value) in subtitle_props(&how) {
        match name {
            "sub-delay" | "sub-scale" => h.set_double(name, value.parse().unwrap_or(0.0)),
            "sub-bold" => h.set_flag(name, value == "yes"),
            _ => h.set_text(name, &value),
        }
    }
}

impl Drop for Mac {
    fn drop(&mut self) {
        // Everything that waits looks at this flag; the threads of `play` then let go of mpv and of the provider.
        self.shared.quit.store(true, Ordering::Release);
        self.surface.clear();
    }
}

/// Opens the film and plays it until `quit`: runs on its own thread, returns when the player is closed or failed.
fn play(url: &str, start: f64, s: &Arc<Shared>, surface: NativeSurface, prefs: crate::prefs::Prefs, lane: u8) -> Result<(), String> {
    let quit = s.quit.clone();
    let _lease = Lease::acquire(lane, &quit).ok_or("closed")?;
    let key = backend::media_key(url);
    let live = key.is_some_and(|k| k.starts_with("live%7C"));
    let kept = !prefs.disk_cache && backend::kept(url);
    let (resolved, place) = if kept { (url.to_string(), Place::Internet) } else { backend::find(url)? };
    if quit.load(Ordering::Acquire) { return Err("closed".into()); }
    let memory = s.memory.lock().unwrap().0;
    let mut film = backend::film(url, &resolved, place, memory, Duration::ZERO).map(Arc::new);
    if let Some(f) = &film {
        {
            let mut held = s.memory.lock().unwrap();
            held.1 = Arc::downgrade(f);
            let mb = held.0;
            f.set_limit(backend::film_share(mb));
        }
        // Wait for the size, as video.rs's hooks do; a server that can't give parts of a file is read from end to end.
        let mut begun = Instant::now();
        let mut fall_back = false;
        loop {
            if quit.load(Ordering::Acquire) { return Err("closed".into()); }
            // A provider that says it is busy has answered: that is waited out (remote.rs), and shown meanwhile.
            if key.is_some_and(|k| crate::film::busy(k).is_some()) { begun = Instant::now(); }
            match f.head() {
                Ok(Got::Bytes(_)) => break,
                Ok(_) => if begun.elapsed() > Duration::from_secs(90) { return Err(f.said().unwrap_or_else(|| crate::t!("the provider didn't answer").into())); },
                Err(_) => { if let Some(said) = f.said() { return Err(said); } fall_back = true; break; }
            }
        }
        if fall_back {
            film = None;
            s.memory.lock().unwrap().1 = Weak::new();
        }
    }

    let h = H(unsafe { mpv_create() });
    if h.0.is_null() { return Err(crate::t!("couldn't start the player").into()); }
    let memory = s.memory.lock().unwrap().0;
    for (k, v) in [("vo", "libmpv"), ("hwdec", "auto-copy"), ("terminal", "no"), ("config", "no"), ("osc", "no"), ("input-default-bindings", "no"),
        ("input-vo-keyboard", "no"), ("sub-auto", "no"), ("keep-open", "yes"), ("volume-max", "200"), ("audio-client-name", "zedTV"), ("user-agent", crate::remote::USER_AGENT), ("network-timeout", "15"),
        ("msg-level", "all=no"), ("cache", "yes"), ("demuxer-max-bytes", &backend::queues(memory).to_string()), ("load-scripts", "no"), ("ytdl", "no")] { h.option(k, v); }
    #[cfg(test)]
    h.option("ao", "null");
    if start > 0.5 { h.option("start", &format!("{start:.3}")); }
    h.option("volume", &format!("{:.0}", prefs.volume.clamp(0.0, 2.0) * 100.0));
    let code = unsafe { mpv_initialize(h.0) };
    if code < 0 { unsafe { mpv_terminate_destroy(h.0); } return Err(crate::tf!("os.couldntStartPlayer", "why" => why(code))); }

    // The film's bytes come from film.rs; its Arc<Source> stays leaked until the end of this function.
    let broke = Arc::new(AtomicBool::new(false));
    let source = film.as_ref().map(|f| Arc::into_raw(Arc::new(Source { film: f.clone(), quit: quit.clone(), broke: broke.clone() })));
    if let Some(p) = source { unsafe { mpv_stream_cb_add_ro(h.0, c"jtv".as_ptr(), p.cast_mut().cast(), stream_open); } }

    // What it opens by itself says only there what a server answered.
    if film.is_none() { unsafe { mpv_request_log_messages(h.0, c"warn".as_ptr()); } }
    let mut refused = None;

    // The software renderer: pictures arrive on this thread's wait for mpv's update callback.
    let mut render: *mut MpvRender = std::ptr::null_mut();
    let kind = c"sw";
    let mut params = [RenderParam { kind: RENDER_API_TYPE, data: kind.as_ptr().cast_mut().cast() }, RenderParam { kind: 0, data: std::ptr::null_mut() }];
    let code = unsafe { mpv_render_context_create(&mut render, h.0, params.as_mut_ptr()) };
    if code < 0 { unsafe { mpv_terminate_destroy(h.0); } return Err(crate::tf!("os.couldntStartPicture", "why" => why(code))); }
    let signal = Arc::new((Mutex::new(false), Condvar::new()));
    extern "C" fn updated(data: *mut c_void) {
        // SAFETY: the pointer is the Arc's, alive until the render context is freed.
        let (flag, cv) = unsafe { &*data.cast::<(Mutex<bool>, Condvar)>() };
        *flag.lock().unwrap() = true;
        cv.notify_all();
    }
    unsafe { mpv_render_context_set_update_callback(render, Some(updated), Arc::as_ptr(&signal).cast_mut().cast()); }
    s.publish(h);
    s.apply_memory(h);

    let target = if film.is_some() { "jtv://film".to_string() } else { resolved };
    let owned = c(&target);
    let args = [c"loadfile".as_ptr(), owned.as_ptr(), std::ptr::null()];
    let code = unsafe { mpv_command(h.0, args.as_ptr()) };
    if code < 0 { *s.mpv.lock().unwrap() = None; unsafe { mpv_render_context_free(render); mpv_terminate_destroy(h.0); } return Err(crate::tf!("os.couldntOpenIt", "why" => why(code))); }

    // The picture thread.
    let drawer = {
        let (s, signal, surface, render) = (s.clone(), signal.clone(), surface, render as usize);
        std::thread::Builder::new().name("mpv-draw".into()).spawn(move || draw(&s, &signal, &surface, render as *mut MpvRender, live)).ok()
    };

    // This thread: events and the numbers the UI reads, until the player is closed.
    let mut last_mark = Instant::now();
    let english_first = prefs.audio_language;
    'run: while !quit.load(Ordering::Acquire) {
        // SAFETY: mpv_wait_event returns an event valid until the next call, on this thread only.
        let e = unsafe { &*mpv_wait_event(h.0, 0.1) };
        match e.id {
            EVENT_SHUTDOWN => break 'run,
            EVENT_LOG => {
                // SAFETY: a log event carries a LogMessage. Only the code is taken from it: the rest can hold an address.
                let said = unsafe { CStr::from_ptr((*e.data.cast::<LogMessage>()).text) }.to_string_lossy();
                refused = refused_with(&said).or(refused);
            }
            EVENT_FILE_LOADED => {
                let tracks: Arc<[Track]> = read_tracks(h).into();
                let audio = tracks.iter().filter(|t| t.kind == 1);
                let preferred = match english_first { 1 => audio.clone().find(|t| t.english), 2 => audio.clone().find(|t| t.original).or_else(|| audio.clone().next()), _ => None };
                if let Some(t) = preferred { h.set_text("aid", &t.index.to_string()); }
                let aid = preferred.map(|t| t.index).or_else(|| h.int("aid").map(|v| v as i32)).unwrap_or(-1);
                let english_audio = tracks.iter().any(|t| t.index == aid && t.english);
                let sid = backend::first_subtitles(&tracks, prefs.subtitles, english_audio);
                h.set_text("sid", &if sid >= 0 { sid.to_string() } else { "no".into() });
                let mut sn = s.snap.lock().unwrap();
                sn.tracks = Some(tracks); sn.audio = aid; sn.subtitle = sid; sn.loaded = true;
                drop(sn);
                s.wake();
            }
            EVENT_END_FILE => {
                // SAFETY: an end-of-file event carries an EndFile.
                let end = unsafe { &*e.data.cast::<EndFile>() };
                let mut sn = s.snap.lock().unwrap();
                if end.reason == END_EOF { sn.ended = true; }
                else if end.reason == END_ERROR {
                    sn.error = Some(match film.as_ref().and_then(|f| f.said()).or_else(|| refused.map(refusal)) { Some(said) => said, None => crate::tf!("os.couldntPlayIt", "why" => why(end.error)) });
                }
                drop(sn);
                s.wake();
            }
            _ => {}
        }
        // The numbers.
        let mut sn = s.snap.lock().unwrap().clone();
        if let Some(t) = h.double("time-pos") { sn.time = t; }
        if let Some(d) = h.double("duration") { sn.duration = if live { 0.0 } else { d }; }
        if let Some(p) = h.flag("pause") { sn.paused = p; }
        if let Some(w) = h.flag("paused-for-cache") { sn.waiting = w; }
        // Kept open, it stands still at the end, and also where the film stopped coming: that is opened again from there.
        if let Some(v) = h.flag("eof-reached") {
            let cut = broke.load(Ordering::Acquire) && sn.time < sn.duration - 3.0;
            if v && cut { sn.error = Some(film.as_ref().and_then(|f| f.said()).unwrap_or_else(|| crate::t!("the connection was lost").into())); }
            sn.ended = v && !cut && h.flag("seeking") != Some(true);
        }
        if let Some(sp) = h.double("speed") { sn.speed = sp; }
        if sn.loaded {
            if let Some(a) = h.int("aid") { sn.audio = a as i32; } else { sn.audio = -1; }
            if let Some(v) = h.int("sid") { sn.subtitle = v as i32; } else { sn.subtitle = -1; }
        }
        sn.cache_time = h.double("demuxer-cache-time").unwrap_or(sn.cache_time);
        sn.fps = h.double("estimated-vf-fps").unwrap_or(0.0);
        sn.dropped = h.int("frame-drop-count").unwrap_or(0).max(0) as u64;
        let (w, hh) = (h.int("dwidth").unwrap_or(0), h.int("dheight").unwrap_or(0));
        if w > 0 && hh > 0 { sn.size = (w as u32, hh as u32); }
        {
            let mut cur = s.snap.lock().unwrap();
            // What the UI set meanwhile (a pause, a seek) stays until mpv says the same.
            let (error, tracks) = (cur.error.take().or(sn.error.take()), cur.tracks.clone());
            let changed = error.is_some() || cur.paused != sn.paused || cur.waiting != sn.waiting || cur.ended != sn.ended;
            *cur = Snap { error, tracks, picture: cur.picture, ..sn };
            drop(cur);
            if changed { s.wake(); }
        }
        if film.is_some() && last_mark.elapsed() > Duration::from_secs(1) {
            let sn = s.snap.lock().unwrap().clone();
            if let Some(f) = &film { f.mark(sn.time, sn.cache_time.max(sn.time), sn.duration); }
            last_mark = Instant::now();
        }
    }

    // Closing: end every wait, then let go of mpv and so of the provider.
    quit.store(true, Ordering::Release);
    { let (flag, cv) = &*signal; *flag.lock().unwrap() = true; cv.notify_all(); }
    if let Some(d) = drawer { let _ = d.join(); }
    *s.mpv.lock().unwrap() = None;
    unsafe {
        mpv_render_context_set_update_callback(render, None, std::ptr::null_mut());
        mpv_render_context_free(render);
        mpv_terminate_destroy(h.0);
        if let Some(p) = source { drop(Arc::from_raw(p)); }
    }
    drop(film);
    s.memory.lock().unwrap().1 = Weak::new();
    Ok(())
}

// ---- the window's buttons ----

/// The few questions the window is asked, by the Objective-C runtime's own functions. On an ARM Mac a point and a rectangle
/// of doubles come back as they are written here.
#[cfg(target_os = "macos")]
mod objc {
    use std::ffi::{c_char, c_void};
    pub type Id = *mut c_void;
    #[repr(C)] #[derive(Clone, Copy)] pub struct Point { pub x: f64, pub y: f64 }
    #[repr(C)] #[derive(Clone, Copy)] pub struct Rect { pub x: f64, pub y: f64, pub w: f64, pub h: f64 }
    #[link(name = "objc")]
    unsafe extern "C" {
        pub fn objc_getClass(name: *const c_char) -> Id;
        pub fn sel_registerName(name: *const c_char) -> *const c_void;
        pub fn objc_msgSend();
    }
    /// `[to what]`, with what comes back as `R`.
    macro_rules! ask {
        ($to:expr, $what:literal => $r:ty $(, $arg:expr => $t:ty)*) => {{
            let f: unsafe extern "C" fn(objc::Id, *const std::ffi::c_void $(, $t)*) -> $r = std::mem::transmute(objc::objc_msgSend as *const ());
            f($to, objc::sel_registerName($what.as_ptr()) $(, $arg)*)
        }};
    }
    pub(super) use ask;
}

/// The app's window: null while there is none.
#[cfg(target_os = "macos")]
unsafe fn window() -> objc::Id {
    unsafe {
        let app = objc::ask!(objc::objc_getClass(c"NSApplication".as_ptr()), c"sharedApplication" => objc::Id);
        objc::ask!(app, c"mainWindow" => objc::Id)
    }
}

/// Whether the pointer is in `[left, top, width, height]` of the window, whoever has it: over the window's buttons the app
/// itself isn't told of it.
#[cfg(target_os = "macos")]
pub fn pointer_in([x, y, w, h]: [f32; 4]) -> bool {
    // SAFETY: called by the app's poll, on the main thread; the messages are as AppKit declares them.
    unsafe {
        let window = window();
        if window.is_null() { return false; }
        let at = objc::ask!(objc::objc_getClass(c"NSEvent".as_ptr()), c"mouseLocation" => objc::Point);
        let f = objc::ask!(window, c"frame" => objc::Rect);
        // The screen's own points count up from the bottom.
        let (px, py) = ((at.x - f.x) as f32, (f.y + f.h - at.y) as f32);
        px >= x && px < x + w && py >= y && py < y + h
    }
}

/// Fades the window's three buttons in or out.
#[cfg(target_os = "macos")]
pub fn fade_buttons(shown: bool) {
    // SAFETY: as above.
    unsafe {
        let window = window();
        if window.is_null() { return; }
        for which in 0..3usize {
            let button = objc::ask!(window, c"standardWindowButton:" => objc::Id, which => usize);
            if button.is_null() { continue; }
            if shown { objc::ask!(button, c"setAlphaValue:" => (), 0.0 => f64); }
            let slowly = objc::ask!(button, c"animator" => objc::Id);
            objc::ask!(slowly, c"setAlphaValue:" => (), if shown { 1.0 } else { 0.0 } => f64);
        }
    }
}

/// Minutes since midnight here, `seconds` from now.
#[cfg(any(target_os = "macos", feature = "mpv"))]
pub fn local_minutes(seconds: i64) -> i64 {
    // SAFETY: plain C time calls on values of ours.
    unsafe {
        let t = libc::time(std::ptr::null_mut()) + seconds as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() { return (t as i64).div_euclid(60).rem_euclid(1440); }
        i64::from(tm.tm_hour) * 60 + i64::from(tm.tm_min)
    }
}

/// The code in what FFmpeg says of a server's refusal: "http: HTTP error 460 Busy".
fn refused_with(said: &str) -> Option<u16> { said.split_once("HTTP error ")?.1.split(' ').next()?.trim().parse().ok() }

/// As the other players put it: "5XX" is a busy provider, asked again.
fn refusal(code: u16) -> String { if code >= 500 || jasktv_core::codes::taken(code) { format!("5XX: {code}") } else { format!("HTTP {code}") } }

/// The properties a loaded file's tracks are read from: mpv's, or a fake list in a test.
trait TrackProps {
    fn prop_text(&self, name: &str) -> Option<String>;
    fn prop_int(&self, name: &str) -> Option<i64>;
}

impl TrackProps for H {
    fn prop_text(&self, name: &str) -> Option<String> { H::text(*self, name) }
    fn prop_int(&self, name: &str) -> Option<i64> { H::int(*self, name) }
}

fn read_tracks(h: impl TrackProps) -> Vec<Track> {
    let count = h.prop_int("track-list/count").unwrap_or(0).clamp(0, 256);
    let mut out = Vec::new();
    for i in 0..count {
        let get = |k: &str| h.prop_text(&format!("track-list/{i}/{k}")).unwrap_or_default();
        let kind = match get("type").as_str() { "video" => 0, "audio" => 1, "sub" => 2, _ => continue };
        if kind == 0 { continue; }
        let Some(index) = h.prop_int(&format!("track-list/{i}/id")) else { continue };
        let (lang, title, codec) = (get("lang"), get("title"), get("codec"));
        let forced = get("forced") == "yes";
        let english = crate::subs::language_name(&lang) == Some("English");
        let picture = matches!(codec.as_str(), "dvd_subtitle" | "hdmv_pgs_subtitle" | "dvb_subtitle" | "xsub");
        let channels = if kind == 1 { h.prop_int(&format!("track-list/{i}/demux-channel-count")) } else { None };
        let label = crate::subs::track_label(kind, index as i32, &lang, &title, &codec, channels, get("default") == "yes", forced);
        out.push(Track { index: index as i32, kind, label, readable: true, picture, english, original: false, forced });
    }
    out
}

/// Whether a picture is one flat colour, looked at 64x36 across: a channel can be "on" and send black, picture after picture.
fn one_colour(bytes: &[u8], w: u32, h: u32) -> Option<bool> {
    let (w, h) = (w as usize, h as usize);
    if w < 64 || h < 36 || bytes.len() < w * h * 4 { return None; }
    let (mut sum, mut squares) = (0.0, 0.0);
    for y in 0..36 {
        let row = &bytes[(2 * y + 1) * h / 72 * w * 4..];
        for x in 0..64 {
            let at = (2 * x + 1) * w / 128 * 4;
            let (r, g, b) = (f64::from(row[at]), f64::from(row[at + 1]), f64::from(row[at + 2]));
            let v = 0.299 * r + 0.587 * g + 0.114 * b;
            sum += v;
            squares += v * v;
        }
    }
    let n = 64.0 * 36.0;
    let mean = sum / n;
    Some(squares / n - mean * mean < 4.0)
}

/// A live stream's first pictures are looked at, one a second: a picture settles it, five of one colour are black.
#[derive(Default)]
struct BlackWatch { next: Option<Instant>, seen: u8, missed: u8, settled: bool }

impl BlackWatch {
    /// Looks at a picture if one is due; true once the stream is known to be black.
    fn look(&mut self, now: Instant, bytes: &[u8], w: u32, h: u32) -> bool {
        if self.settled { return false; }
        if self.next.is_some_and(|at| now < at) { return false; }
        self.next = Some(now + Duration::from_secs(1));
        match one_colour(bytes, w, h) {
            Some(false) => self.settled = true,
            Some(true) => { self.seen += 1; if self.seen >= 5 { self.settled = true; return true; } }
            None => { self.missed += 1; if self.missed >= 5 { self.settled = true; } }
        }
        false
    }
}

/// Draws each picture mpv has for us and gives it to Rune: at the video's own size, within 1920x1080.
fn draw(s: &Shared, signal: &(Mutex<bool>, Condvar), surface: &NativeSurface, render: *mut MpvRender, live: bool) {
    let mut watch = BlackWatch::default();
    let pool = Arc::new(Pool(Mutex::new(Vec::new())));
    let color = ColorInfo { matrix: Matrix::Bt709, transfer: Transfer::Srgb, gamut: rune::image::ColorGamut::Srgb };
    let mut id = 0u64;
    loop {
        {
            let (flag, cv) = signal;
            let mut on = flag.lock().unwrap();
            while !*on && !s.quit.load(Ordering::Acquire) { on = cv.wait_timeout(on, Duration::from_millis(200)).unwrap().0; }
            *on = false;
        }
        if s.quit.load(Ordering::Acquire) { return; }
        // SAFETY: the context lives until this thread is joined.
        if unsafe { mpv_render_context_update(render) } & UPDATE_FRAME == 0 { continue; }
        let (mut w, mut h) = s.snap.lock().unwrap().size;
        if w == 0 || h == 0 { (w, h) = (1280, 720); }
        if w > 1920 || h > 1080 {
            let k = (1920.0 / w as f64).min(1080.0 / h as f64);
            (w, h) = (((w as f64 * k) as u32).max(2), ((h as f64 * k) as u32).max(2));
        }
        let (w, h) = (w & !1, h & !1);
        let len = w as usize * h as usize * 4;
        let mut buf = pool.0.lock().unwrap().pop().unwrap_or_default();
        buf.resize(len, 0);
        let mut size = [w as c_int, h as c_int];
        let mut stride = w as usize * 4;
        let mut params = [
            RenderParam { kind: RENDER_SW_SIZE, data: size.as_mut_ptr().cast() },
            RenderParam { kind: RENDER_SW_FORMAT, data: c"rgb0".as_ptr().cast_mut().cast() },
            RenderParam { kind: RENDER_SW_STRIDE, data: (&mut stride as *mut usize).cast() },
            RenderParam { kind: RENDER_SW_POINTER, data: buf.as_mut_ptr().cast() },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        // SAFETY: `buf` holds w*h*4 bytes, as the size, stride and format say.
        if unsafe { mpv_render_context_render(render, params.as_mut_ptr()) } < 0 { pool.0.lock().unwrap().push(buf); continue; }
        if live && !s.black.load(Ordering::Relaxed) && watch.look(Instant::now(), &buf, w, h) {
            s.black.store(true, Ordering::Relaxed);
            s.wake();
        }
        id += 1;
        let pushed = surface.push_bytes_with_recycler(ByteFrame::new(w, h, Format::Rgbx, color, [buf, Vec::new()]), id, pool.clone());
        match pushed {
            Ok(()) => { s.frames.fetch_add(1, Ordering::Relaxed); s.snap.lock().unwrap().picture = true; }
            Err(e) => { s.snap.lock().unwrap().error.get_or_insert(crate::tf!("os.pictureImportFailed", "error" => e)); s.wake(); }
        }
    }
}

impl Backend for Mac {
    fn surface(&self) -> &NativeSurface { &self.surface }
    fn picture_aspect(&self) -> Option<f32> {
        let (w, h) = self.shared.snap.lock().unwrap().size;
        (w > 0 && h > 0).then(|| w as f32 / h as f32)
    }
    fn failed(&self) -> Option<String> { self.shared.snap.lock().unwrap().error.clone() }
    fn loading(&self) -> bool { let s = self.shared.snap.lock().unwrap(); !s.picture && s.error.is_none() }
    fn open_timed_out(&self) -> bool { self.loading() && self.shared.opened.elapsed() > Duration::from_secs(120) }
    fn stalled(&self) -> bool { let s = self.shared.snap.lock().unwrap(); s.picture && s.waiting }
    fn ended(&self) -> bool { self.shared.snap.lock().unwrap().ended }
    fn black(&self) -> bool { self.shared.black.load(Ordering::Relaxed) }
    fn playing(&self) -> bool { let s = self.shared.snap.lock().unwrap(); s.loaded && !s.paused && !s.ended }
    fn going(&self) -> bool { let s = self.shared.snap.lock().unwrap(); !s.paused && !s.ended && s.error.is_none() }
    fn time(&self) -> f64 { self.shared.snap.lock().unwrap().time }
    fn duration(&self) -> f64 { self.shared.snap.lock().unwrap().duration }
    fn speed(&self) -> f64 { self.shared.snap.lock().unwrap().speed }

    fn set_playing(&self, play: bool) {
        { let mut s = self.shared.snap.lock().unwrap(); s.paused = !play; if play { s.ended = false; } }
        self.shared.with(|h| h.set_flag("pause", !play));
    }
    fn seek(&self, to: f64) {
        let to = to.max(0.0);
        { let mut s = self.shared.snap.lock().unwrap(); s.time = to; s.ended = false; }
        self.shared.with(|h| h.command(&["seek", &format!("{to:.3}"), "absolute+exact"]));
    }
    fn set_speed(&self, speed: f64) {
        self.shared.snap.lock().unwrap().speed = speed;
        self.shared.with(|h| h.set_double("speed", speed.clamp(0.25, 4.0)));
    }
    fn set_volume(&self, volume: f32) {
        let mut sound = self.shared.sound.lock().unwrap();
        sound.volume = volume;
        self.shared.with(|h| h.set_double("volume", f64::from(volume.clamp(0.0, 2.0)) * 100.0));
    }
    // A silent pane stays muted whatever volume it is given: setting one pane's volume to 0 can never unmute another.
    fn set_audible(&self, on: bool, volume: f32) {
        let mut sound = self.shared.sound.lock().unwrap();
        sound.volume = volume;
        sound.audible = on;
        self.shared.with(|h| {
            h.set_double("volume", f64::from(volume.clamp(0.0, 2.0)) * 100.0);
            h.set_flag("mute", !on);
        });
    }
    fn set_memory(&self, memory: (u32, u32)) { self.shared.set_memory(memory); }
    fn tracks(&self) -> Arc<[Track]> { self.shared.snap.lock().unwrap().tracks.clone().unwrap_or_else(|| Arc::from(Vec::new())) }
    fn audio_track(&self) -> i32 { self.shared.snap.lock().unwrap().audio }
    fn select_audio(&self, index: i32) {
        self.shared.snap.lock().unwrap().audio = index;
        self.shared.with(|h| h.set_text("aid", &if index >= 0 { index.to_string() } else { "no".into() }));
    }
    fn subtitle_track(&self) -> i32 { self.shared.snap.lock().unwrap().subtitle }
    fn select_subtitle(&self, index: i32) {
        self.shared.snap.lock().unwrap().subtitle = index;
        self.shared.with(|h| h.set_text("sid", &if index >= 0 { index.to_string() } else { "no".into() }));
    }
    // mpv draws the subtitles into the picture itself, so there is nothing for the app to draw over it.
    fn subtitles(&self, _at: f64) -> Subtitles { Subtitles::default() }
    fn set_subtitles(&self, how: How) { self.shared.set_subtitles(how); }

    fn badge(&self) -> Option<String> {
        let (_, h) = self.shared.snap.lock().unwrap().size;
        (h >= 2000).then(|| "4K".to_string())
    }
    fn reading(&self) -> Option<Reading> {
        let s = self.shared.snap.lock().unwrap();
        Some(Reading { read_to: s.cache_time, fps: s.fps, shown: self.shared.frames.load(Ordering::Relaxed), dropped: s.dropped, ..Default::default() })
    }
    fn facts(&self, _fps: f64) -> Vec<(&'static str, String)> {
        let (w, h) = self.shared.snap.lock().unwrap().size;
        vec![(crate::t!("Engine"), "libmpv".to_string()), (crate::t!("Size"), format!("{w}x{h}"))]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn numeric_locale() -> String {
        // SAFETY: a null name asks setlocale for the current locale's static name.
        let p = unsafe { libc::setlocale(libc::LC_NUMERIC, std::ptr::null()) };
        if p.is_null() { return String::new(); }
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }

    /// Sets a numeric locale other than C so a pin to C is visible, and returns its name as setlocale reports it.
    fn use_non_c_numeric_locale() -> String {
        for name in ["C.UTF-8", "C.utf8", "en_US.UTF-8", "en_US.utf8", "en_GB.UTF-8", "de_DE.UTF-8"] {
            if unsafe { libc::setlocale(libc::LC_NUMERIC, c(name).as_ptr()) }.is_null() { continue; }
            let now = numeric_locale();
            if now != "C" && now != "POSIX" { return now; }
        }
        panic!("no non-C numeric locale on this machine to tell the pin apart");
    }

    struct RestoreNumericLocale(String);
    impl Drop for RestoreNumericLocale {
        fn drop(&mut self) {
            let old = c(&self.0);
            unsafe { libc::setlocale(libc::LC_NUMERIC, old.as_ptr()); }
        }
    }

    /// What the provider does wrong.
    #[derive(Clone, Copy, PartialEq)]
    enum Does { Refuses(u64), LosesTheMiddle }

    /// A provider with the film at JASKTV_TEST_FILM. How many requests it had.
    fn provider(does: Does) -> (u16, Arc<AtomicU64>) {
        let film = Arc::new(std::fs::read(std::env::var("JASKTV_TEST_FILM").expect("a film")).unwrap());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (port, asked) = (listener.local_addr().unwrap().port(), Arc::new(AtomicU64::new(0)));
        let count = asked.clone();
        std::thread::spawn(move || for tcp in listener.incoming() {
            let (mut tcp, film, count) = (tcp.unwrap(), film.clone(), count.clone());
            std::thread::spawn(move || loop {
                let (mut ask, mut one) = (Vec::new(), [0u8; 1]);
                while !ask.ends_with(b"\r\n\r\n") { if tcp.read(&mut one).unwrap_or(0) == 0 { return; } ask.push(one[0]); }
                let ask = String::from_utf8_lossy(&ask).to_ascii_lowercase();
                // Core's part: it says to play from the address itself.
                if ask.contains("resolve=1") { let _ = tcp.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"); continue; }
                let n = count.fetch_add(1, Ordering::SeqCst);
                if matches!(does, Does::Refuses(times) if n < times) { let _ = tcp.write_all(b"HTTP/1.1 460 X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"); return; }
                let range = ask.split("bytes=").nth(1).unwrap().split("\r\n").next().unwrap().to_string();
                let (from, to) = range.split_once('-').unwrap();
                let from: usize = from.parse().unwrap();
                let mut to = to.parse::<usize>().map_or(film.len(), |t| (t + 1).min(film.len()));
                let (half, end) = (film.len() / 2, film.len() * 9 / 10);
                let lost = does == Does::LosesTheMiddle && from < end && to > half;
                if lost && from >= half { return; }
                let head = format!("HTTP/1.1 206 P\r\nContent-Range: bytes {from}-{}/{}\r\nContent-Length: {}\r\n\r\n", to - 1, film.len(), to - from);
                if lost { to = half; }
                if tcp.write_all(head.as_bytes()).and_then(|()| tcp.write_all(&film[from..to])).is_err() || lost { return; }
            });
        });
        (port, asked)
    }

    fn play(port: u16, key: &str, at: f64) -> Mac { Mac::open_after(format!("http://127.0.0.1:{port}/api/direct?k={key}"), at, None, Default::default(), Duration::ZERO) }

    /// Waits for the player itself to reach `done`; the generous limit is only the guard against a hung test.
    fn until(v: &Mac, what: &str, done: impl Fn() -> bool) {
        let t = Instant::now();
        while !done() {
            assert!(t.elapsed() < Duration::from_secs(120), "{what}: at {:.2}, {:?}, ended {}", v.time(), v.failed(), v.ended());
            std::thread::sleep(Duration::from_millis(10));
        }
        println!("MAC {what}: {} ms, at {:.2} of {:.2}, {:?}", t.elapsed().as_millis(), v.time(), v.duration(), v.reading().map(|r| (r.shown, r.dropped)));
    }
    fn shown(v: &Mac) -> u64 { v.reading().map_or(0, |r| r.shown) }

    static TEST_LANES: Mutex<()> = Mutex::new(());

    fn silent_mac(volume: f32) -> Mac {
        Mac { surface: NativeSurface::new(), shared: new_shared(Arc::new(AtomicBool::new(false)), 0.0, volume, None) }
    }

    fn bare_shared(start: f64) -> Arc<Shared> {
        new_shared(Arc::new(AtomicBool::new(false)), start, 1.0, None)
    }

    fn until_property(what: &str, mut done: impl FnMut() -> bool) {
        let t = Instant::now();
        while !done() {
            assert!(t.elapsed() < Duration::from_secs(5), "mpv never {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    // Lanes open side by side; a second lease on one lane waits, and quitting wakes it without taking the lane.
    #[test]
    fn lanes_open_together_and_one_lane_waits_or_cancels() {
        let _serial = TEST_LANES.lock().unwrap();
        let quit = Arc::new(AtomicBool::new(false));
        let one = Lease::acquire(1, &quit).expect("lane 1");
        let two = Lease::acquire(2, &quit).expect("lane 2 opens while lane 1 is held");
        let done = Arc::new(AtomicBool::new(false));
        let (q, d) = (quit.clone(), done.clone());
        let waiter = std::thread::spawn(move || {
            let lease = Lease::acquire(1, &q).expect("lane 1 after it is let go");
            d.store(true, Ordering::Release);
            drop(lease);
        });
        std::thread::sleep(Duration::from_millis(150));
        assert!(!done.load(Ordering::Acquire), "a second lease on lane 1 waited");
        drop(one);
        waiter.join().unwrap();
        assert!(done.load(Ordering::Acquire), "lane 1 opened after the first let go");
        drop(two);

        let quit = Arc::new(AtomicBool::new(false));
        let held = Lease::acquire(3, &quit).expect("lane 3");
        let started = Arc::new(AtomicBool::new(false));
        let got = Arc::new(AtomicBool::new(true));
        let (q, st, g) = (quit.clone(), started.clone(), got.clone());
        let waiter = std::thread::spawn(move || {
            st.store(true, Ordering::Release);
            let lease = Lease::acquire(3, &q);
            g.store(lease.is_some(), Ordering::Release);
        });
        while !started.load(Ordering::Acquire) { std::thread::sleep(Duration::from_millis(1)); }
        quit.store(true, Ordering::Release);
        waiter.join().unwrap();
        assert!(!got.load(Ordering::Acquire), "quitting woke the wait without taking the lane");
        drop(held);
    }

    // An open that fails before mpv still gives its lane back, with no handle left behind.
    #[test]
    fn a_failed_open_gives_its_lane_back() {
        let _serial = TEST_LANES.lock().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut tcp, _) = listener.accept().unwrap();
            let (mut ask, mut one) = (Vec::new(), [0u8; 1]);
            while !ask.ends_with(b"\r\n\r\n") { if tcp.read(&mut one).unwrap_or(0) == 0 { break; } ask.push(one[0]); }
            let _ = tcp.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        });
        let quit = AtomicBool::new(false);
        let s = bare_shared(0.0);
        let url = format!("http://127.0.0.1:{port}/api/direct?k=live%7C9");
        let err = super::play(&url, 0.0, &s, NativeSurface::new(), Default::default(), 2).unwrap_err();
        assert!(err.contains("404"), "the refusal is passed on: {err}");
        assert!(s.mpv.lock().unwrap().is_none());
        server.join().unwrap();
        let lease = Lease::acquire(2, &quit).expect("a failed open lets go of its lane");
        drop(lease);
    }

    // Closing a pane clears its mpv handle before its lane is free, and its sound is mpv mute and volume.
    #[test]
    fn a_closed_pane_clears_its_handle_before_its_lane_is_free() {
        let _serial = TEST_LANES.lock().unwrap();
        let v = Mac::open_after_lane(3, "http://127.0.0.1:9/never.m3u8".into(), 0.0, None, Default::default(), Duration::ZERO);
        let shared = v.shared.clone();
        let start = Instant::now();
        while shared.mpv.lock().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(15), "mpv did not start: {:?}", v.failed());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ACTIVE.lock().unwrap()[3], "the lane is held while mpv has a handle");
        let h = shared.mpv.lock().unwrap().unwrap();
        v.set_audible(false, 0.75);
        until_property("muted", || h.flag("mute") == Some(true));
        v.set_audible(true, 0.55);
        until_property("unmuted at its volume", || h.flag("mute") == Some(false) && h.double("volume").is_some_and(|v| (v - 55.0).abs() < 0.5));
        v.set_audible(false, 0.55);
        until_property("muted again", || h.flag("mute") == Some(true));
        drop(v);
        let start = Instant::now();
        loop {
            let free = !ACTIVE.lock().unwrap()[3];
            if free {
                assert!(shared.mpv.lock().unwrap().is_none(), "the mpv handle was cleared before the lane was let go");
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(15), "the lane was not let go");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    // Muting or zeroing one pane's volume never unmutes another pane, and unmuting restores the volume asked for.
    #[test]
    fn zero_volume_does_not_unmute_another_pane() {
        let chosen = silent_mac(0.8);
        let other = silent_mac(0.8);
        other.set_audible(false, 0.5);
        chosen.set_audible(true, 0.0);
        chosen.set_volume(0.0);
        {
            let s = other.shared.sound.lock().unwrap();
            assert!(!s.audible && s.volume == 0.5, "the silent pane stays silent");
        }
        {
            let s = chosen.shared.sound.lock().unwrap();
            assert!(s.audible && s.volume == 0.0, "a chosen pane at volume 0 is unmuted but silent");
        }
        other.set_volume(0.0);
        assert!(!other.shared.sound.lock().unwrap().audible, "changing a silent pane's volume never unmutes it");
        other.set_audible(true, 0.7);
        let s = other.shared.sound.lock().unwrap();
        assert!(s.audible && s.volume == 0.7, "unmuting restores the volume asked for");
    }

    #[test]
    fn a_volume_and_subtitles_set_before_mpv_opens_are_kept_for_it() {
        let mut prefs = crate::prefs::Prefs::default();
        prefs.volume = 0.0;
        // Opening is held until after the handover sets the volume and look, as a preview becoming Watch does.
        let mac = Mac::open_after("http://127.0.0.1:9/".into(), 0.0, None, prefs, Duration::from_millis(500));
        let shared = mac.shared.clone();
        mac.set_volume(0.4);
        assert_eq!(shared.sound.lock().unwrap().volume, 0.4, "kept for the handle when it is published");
        let how = How { later_ms: 500, scale: 1.55, own: false, ink: 1, back: 3, strength: 2, weight: 2, height: 2, ..Default::default() };
        mac.set_subtitles(how);
        assert_eq!(*shared.subtitle.lock().unwrap(), Some(how));
        let t = Instant::now();
        let h = loop {
            if let Some(h) = *shared.mpv.lock().unwrap() { break h; }
            assert!(t.elapsed() < Duration::from_secs(40), "mpv was never published");
            std::thread::sleep(Duration::from_millis(10));
        };
        // mpv keeps sub-scale as a 32-bit float, so 1.55 reads back as 1.5499999.
        let near = |v: Option<f64>, want: f64| v.is_some_and(|v| (v - want).abs() < 0.001);
        let t = Instant::now();
        while !(near(h.double("volume"), 40.0) && near(h.double("sub-scale"), 1.55)) {
            assert!(t.elapsed() < Duration::from_secs(15), "published handle has volume {:?} sub-scale {:?}", h.double("volume"), h.double("sub-scale"));
            std::thread::sleep(Duration::from_millis(10));
        }
        let props = subtitle_props(&how);
        assert!(props.contains(&("sub-delay", "0.500".to_string())) && props.contains(&("sub-scale", "1.55".to_string())));
        assert!(props.contains(&("sub-color", "#FFE45C".to_string())) && props.contains(&("sub-pos", "86".to_string())));
        assert!(props.contains(&("sub-border-style", "opaque-box".to_string())) && props.contains(&("sub-bold", "yes".to_string())));
        for weight in 0..=2 {
            let p = subtitle_props(&How { weight, ..how });
            assert_eq!(p.contains(&("sub-bold", "yes".to_string())), weight >= 1, "weight {weight}");
        }
        let outlined = How { own: true, ink: 0, back: crate::subs::OUTLINE, strength: 1, weight: 0, height: 0, ..how };
        let p = subtitle_props(&outlined);
        assert!(p.contains(&("sub-ass-override", "no".to_string())) && p.contains(&("sub-border-size", "2.5".to_string())) && p.contains(&("sub-pos", "100".to_string())));
    }

    #[test]
    fn subtitle_backgrounds_use_mpv_names_and_reset_each_other() {
        let how = How { strength: 1, ..Default::default() };
        fn prop<'a>(p: &'a [(&str, String)], name: &str) -> Option<&'a str> { p.iter().rev().find(|(k, _)| *k == name).map(|(_, v)| v.as_str()) }
        for (back, style) in [(crate::subs::NO_BACK, "outline-and-shadow"), (crate::subs::SHADOW, "outline-and-shadow"),
            (crate::subs::OUTLINE, "outline-and-shadow"), (crate::subs::BOX, "opaque-box")] {
            let p = subtitle_props(&How { back, ..how });
            assert_eq!(prop(&p, "sub-border-style"), Some(style), "background {back}");
        }
        let boxed = subtitle_props(&How { back: crate::subs::BOX, ..how });
        assert_eq!(prop(&boxed, "sub-shadow-offset"), Some("0"), "a box has no shadow offset");
        assert_eq!(prop(&boxed, "sub-back-color"), Some("#000000"));
        assert_eq!(prop(&boxed, "sub-border-color"), Some("#000000"));
        // Choosing an outline after a box puts mpv's style back and clears the box's offset.
        let mut applied: std::collections::HashMap<&str, String> = std::collections::HashMap::new();
        for (k, v) in subtitle_props(&How { back: crate::subs::BOX, ..how }) { applied.insert(k, v); }
        for (k, v) in subtitle_props(&How { back: crate::subs::OUTLINE, ..how }) { applied.insert(k, v); }
        assert_eq!(applied.get("sub-border-style").map(String::as_str), Some("outline-and-shadow"));
        assert_eq!(applied.get("sub-shadow-offset").map(String::as_str), Some("0"));
        assert_eq!(applied.get("sub-border-size").map(String::as_str), Some("2.5"));
        let after_shadow = subtitle_props(&How { back: crate::subs::BOX, strength: 2, ..how });
        assert_eq!(prop(&after_shadow, "sub-shadow-offset"), Some("0"), "a box after a shadow has no offset");
    }

    #[test]
    fn a_live_stream_that_only_shows_one_flat_colour_is_black() {
        let (w, h) = (128u32, 72u32);
        let black = vec![0u8; (w * h * 4) as usize];
        assert_eq!(one_colour(&black, w, h), Some(true), "black is one colour");
        let mut varied = black.clone();
        for (i, b) in varied.iter_mut().enumerate() { *b = (i % 251) as u8; }
        assert_eq!(one_colour(&varied, w, h), Some(false), "a picture varies");
        assert_eq!(one_colour(&black, 32, 18), None, "too small to look at");

        let start = Instant::now();
        let mut watch = BlackWatch::default();
        assert!(!watch.look(start, &black, w, h), "the first picture is looked at");
        for i in 1..5 { assert_eq!(watch.look(start + Duration::from_secs(i), &black, w, h), i == 4, "five flat pictures are black"); }

        let mut watch = BlackWatch::default();
        assert!(!watch.look(start, &varied, w, h));
        assert!(!watch.look(start + Duration::from_secs(2), &black, w, h), "a picture with something in it settles it");
        assert!(!watch.look(start + Duration::from_secs(3), &black, w, h));

        let mac = silent_mac(1.0);
        assert!(!mac.black());
        mac.shared.black.store(true, Ordering::Relaxed);
        assert!(mac.black(), "the backend reports what the draw thread found");
    }

    // One at a time on one lane, as in the app: the players share that lane's stream (`Lease`).
    #[test]
    fn plays_as_the_others_do() {
        let (port, _) = provider(Does::Refuses(2));
        let v = play(port, "movie%7C1", 5.0);
        until(&v, "refused twice, begins where it was left", || !v.loading() && v.playing() && v.time() >= 5.0);
        until(&v, "goes on", || v.time() > 6.5 && shown(&v) > 20);
        assert!(v.failed().is_none() && v.time() < 9.0 && v.duration() > 10.0 && v.picture_aspect().is_some());
        v.set_playing(false);
        until(&v, "pauses", || !v.playing());
        std::thread::sleep(Duration::from_millis(400));
        let at = v.time();
        std::thread::sleep(Duration::from_millis(500));
        assert!((v.time() - at).abs() < 0.05, "stands still");
        v.set_playing(true);
        let before = shown(&v);
        v.seek(1.0);
        until(&v, "jumps back", || v.time() > 1.5 && v.time() < 4.0 && shown(&v) > before + 5);
        assert!(!v.tracks().is_empty(), "its sound is listed");
        v.seek(v.duration() - 1.0);
        until(&v, "ends", || v.ended());
        v.seek(3.0);
        v.set_playing(true);
        until(&v, "plays again from the end", || v.time() > 4.0 && v.time() < 8.0);
        assert!(!v.ended() && v.playing(), "and hasn't ended any more");
        drop(v);

        let (port, _) = provider(Does::LosesTheMiddle);
        let v = play(port, "movie%7C2", 12.0);
        // All that came is played, and then it stands on the last picture while the rest is asked for again.
        until(&v, "the connection is lost: it says so", || v.stalled() || v.failed().is_some() || v.ended());
        assert!(!v.ended() && v.failed().is_none(), "a film cut short has neither ended nor failed: at {:.1} of {:.1}, {:?}", v.time(), v.duration(), v.failed());
        assert!(v.time() > 17.0, "what there was has been shown: at {:.1}", v.time());
        until(&v, "and it is known why", || crate::film::line_key("movie|2").is_some_and(|l| !l.busy && l.dry));
        drop(v);

        let (port, _) = provider(Does::Refuses(u64::MAX));
        let v = play(port, "live%7Cp%7C1", 0.0);
        until(&v, "a channel is refused", || v.failed().is_some());
        let why = v.failed().unwrap();
        assert!(why.contains("5XX") && why.contains("460"), "as busy: {why}");
        assert!(!why.contains("127.0.0.1"), "without its address: {why}");
    }

    struct FakeProps(Vec<(&'static str, &'static str)>);
    impl TrackProps for FakeProps {
        fn prop_text(&self, name: &str) -> Option<String> {
            self.0.iter().find(|entry| entry.0 == name).map(|entry| entry.1.to_string())
        }
        fn prop_int(&self, name: &str) -> Option<i64> {
            self.0.iter().find(|entry| entry.0 == name)?.1.parse().ok()
        }
    }

    // The real `read_tracks` path, under a French UI: a file's own "Stereo" is not doubled with the translated word.
    #[test]
    fn tracks_are_labelled_through_the_shared_rule_once() {
        let _lock = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        crate::i18n::install(crate::i18n::LanguagePref::Fr);
        let props = FakeProps(vec![
            ("track-list/count", "3"),
            ("track-list/0/type", "audio"), ("track-list/0/id", "0"), ("track-list/0/lang", "fra"),
            ("track-list/0/title", "Stereo"), ("track-list/0/codec", "aac"), ("track-list/0/demux-channel-count", "2"),
            ("track-list/1/type", "audio"), ("track-list/1/id", "1"), ("track-list/1/lang", "fra"),
            ("track-list/1/title", "Français"), ("track-list/1/codec", "aac"), ("track-list/1/demux-channel-count", "2"),
            ("track-list/1/default", "yes"),
            ("track-list/2/type", "sub"), ("track-list/2/id", "2"), ("track-list/2/lang", "eng"), ("track-list/2/codec", "subrip"),
        ]);
        let tracks = read_tracks(props);
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0].label, "Stereo · AAC", "a file's English stereo title isn't doubled in French");
        assert_eq!(tracks[1].label, format!("Français · Stéréo · AAC · {}", crate::t!("Default")));
        assert_eq!(crate::i18n::tag(), "fr", "the labels were built in the French UI");
        assert_eq!(tracks[2].label, "English");
        crate::i18n::install(crate::i18n::LanguagePref::En);
    }

    // `init` pins numeric formatting to C before any player thread exists; run in a child so its folder and log stay out of the tests.
    #[test]
    fn init_pins_the_numeric_locale_to_c() {
        if std::env::var_os("JASKTV_LOCALE_CHILD").is_some() {
            let before = use_non_c_numeric_locale();
            init();
            assert_eq!(numeric_locale(), "C", "init leaves the numeric locale in C after {before}");
            return;
        }
        let dir = std::env::temp_dir().join(format!("jasktv-init-locale-{}-{}", std::process::id(), std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())));
        std::fs::create_dir_all(&dir).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--test-threads", "1", "--nocapture", "init_pins_the_numeric_locale_to_c"])
            .env("JASKTV_LOCALE_CHILD", "1")
            .env("APPDATA", &dir)
            .env("HOME", &dir)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(out.status.success(), "init did not pin the numeric locale to C:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }

    // Opening a player must not call setlocale from its thread; multiview lanes can reach it at the same moment. Run in a child so the
    // non-C locale is never process-wide while other player tests run in the shared test binary.
    #[test]
    fn opening_a_player_never_changes_the_process_numeric_locale() {
        if std::env::var_os("JASKTV_PLAYER_LOCALE_CHILD").is_some() {
            let _restore = RestoreNumericLocale(numeric_locale());
            let non_c = use_non_c_numeric_locale();
            let v = Mac::open_after_lane(1, "http://127.0.0.1:9/never.m3u8".into(), 0.0, None, Default::default(), Duration::ZERO);
            let start = Instant::now();
            loop {
                let started = v.shared.mpv.lock().unwrap().is_some() || v.failed().is_some();
                if started { break; }
                assert!(start.elapsed() < Duration::from_secs(15), "the player never started; locale {}", numeric_locale());
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(numeric_locale(), non_c, "the player thread changed the process numeric locale");
            drop(v);
            let start = Instant::now();
            while ACTIVE.lock().unwrap()[1] {
                assert!(start.elapsed() < Duration::from_secs(15), "lane 1 was not let go");
                std::thread::sleep(Duration::from_millis(10));
            }
            return;
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--test-threads", "1", "--nocapture", "opening_a_player_never_changes_the_process_numeric_locale"])
            .env("JASKTV_PLAYER_LOCALE_CHILD", "1")
            .output()
            .unwrap();
        assert!(out.status.success(), "opening a player changed the numeric locale:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }

    // A fall-back leaves mpv to read the address itself; the film and its fetcher must not survive in the held backend.
    #[test]
    fn a_fall_back_drops_the_film_while_the_backend_is_held() {
        let _serial = TEST_LANES.lock().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let go = Arc::new((Mutex::new(false), Condvar::new()));
        let release = go.clone();
        let server = std::thread::spawn(move || {
            for tcp in listener.incoming() {
                let Ok(mut tcp) = tcp else { break };
                let (mut ask, mut one) = (Vec::new(), [0u8; 1]);
                while !ask.ends_with(b"\r\n\r\n") { if tcp.read(&mut one).unwrap_or(0) == 0 { return; } ask.push(one[0]); }
                let text = String::from_utf8_lossy(&ask);
                if text.contains("resolve=1") {
                    let _ = tcp.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                // Hold the film's first read until the test has seen it, then say parts can't be given: mpv reads the rest.
                let (lock, cv) = &*release;
                let mut ready = lock.lock().unwrap();
                while !*ready { ready = cv.wait(ready).unwrap(); }
                let _ = tcp.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                return;
            }
        });
        let url = format!("http://127.0.0.1:{port}/api/direct?k=movie%7C1");
        let mac = Mac::open_after_lane(2, url, 0.0, None, Default::default(), Duration::ZERO);
        let shared = mac.shared.clone();
        let t = Instant::now();
        while shared.memory.lock().unwrap().1.upgrade().is_none() {
            assert!(t.elapsed() < Duration::from_secs(10), "the film never opened: {:?}", mac.failed());
            std::thread::sleep(Duration::from_millis(5));
        }
        *go.0.lock().unwrap() = true;
        go.1.notify_all();
        let t = Instant::now();
        while shared.memory.lock().unwrap().1.upgrade().is_some() {
            assert!(t.elapsed() < Duration::from_secs(10), "the film outlived the fall-back: {:?}", mac.failed());
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(mac);
        let t = Instant::now();
        while ACTIVE.lock().unwrap()[2] {
            assert!(t.elapsed() < Duration::from_secs(15), "the lane was not let go");
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = server.join();
    }
}
