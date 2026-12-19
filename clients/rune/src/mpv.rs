//! The player engine on Android: libmpv (the same mpv build as Findroid's, `dev.jdtech.mpv:libmpv`, packaged into
//! the APK by tools/rune-android.sh), behind backend::Backend.
//!
//! Pictures: mpv decodes with MediaCodec (`hwdec=mediacodec`, zero copy through mpv's AImageReader interop, else
//! `mediacodec-copy`) and draws each picture with its OpenGL ES renderer (scaling, colour, tone mapping, subtitles)
//! into one of a few `AHardwareBuffer`s of our own. The buffer goes to Rune's `NativeSurface`, which samples it on its
//! Vulkan device without a copy (RGBA8 is sampled in place), so the player screen draws the picture like any other
//! element and the controls sit on top of it. An EGL native fence tells Rune when mpv's drawing has finished.
//!
//! Threads: one for mpv's events (state for the screen), one for drawing (the EGL context and mpv's render context
//! live there). Nothing here blocks the UI thread: opening, seeking and closing happen on those threads or inside mpv.

#![allow(non_camel_case_types, clippy::upper_case_acronyms)]

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use rune::native_surface::android::HardwareBuffer;
use rune::{NativeSurface, Waker};

use crate::backend::{Backend, Reading, Track};

// ---------------------------------------------------------------------------------------------------------------
// libmpv, loaded with dlopen so the app still starts (and says why it can't play) if the library is missing.

type mpv_handle = c_void;
type mpv_render_context = c_void;

const MPV_FORMAT_NONE: c_int = 0;
const MPV_FORMAT_STRING: c_int = 1;
const MPV_FORMAT_FLAG: c_int = 3;
const MPV_FORMAT_INT64: c_int = 4;
const MPV_FORMAT_DOUBLE: c_int = 5;

const MPV_EVENT_SHUTDOWN: c_int = 1;
const MPV_EVENT_END_FILE: c_int = 7;
const MPV_EVENT_FILE_LOADED: c_int = 8;
const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;

const MPV_END_FILE_REASON_ERROR: c_int = 4;

const MPV_RENDER_PARAM_INVALID: c_int = 0;
const MPV_RENDER_PARAM_API_TYPE: c_int = 1;
const MPV_RENDER_PARAM_OPENGL_INIT_PARAMS: c_int = 2;
const MPV_RENDER_PARAM_OPENGL_FBO: c_int = 3;
const MPV_RENDER_PARAM_FLIP_Y: c_int = 4;
const MPV_RENDER_PARAM_SKIP_RENDERING: c_int = 13;
const MPV_RENDER_UPDATE_FRAME: u64 = 1;

#[repr(C)]
struct mpv_event { event_id: c_int, error: c_int, reply_userdata: u64, data: *mut c_void }
#[repr(C)]
struct mpv_event_property { name: *const c_char, format: c_int, data: *mut c_void }
#[repr(C)]
struct mpv_event_end_file { reason: c_int, error: c_int, playlist_entry_id: i64, playlist_insert_id: i64, playlist_insert_num_entries: c_int }
#[repr(C)]
struct mpv_render_param { type_: c_int, data: *mut c_void }
#[repr(C)]
struct mpv_opengl_init_params { get_proc_address: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void, get_proc_address_ctx: *mut c_void }
#[repr(C)]
struct mpv_opengl_fbo { fbo: c_int, w: c_int, h: c_int, internal_format: c_int }

unsafe extern "C" {
    fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}
const RTLD_NOW: c_int = 2;

macro_rules! mpv_lib {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        struct Lib { $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)* }
        impl Lib {
            unsafe fn load(h: *mut c_void) -> Result<Lib, String> {
                Ok(Lib { $($name: {
                    let p = unsafe { dlsym(h, concat!(stringify!($name), "\0").as_ptr().cast()) };
                    if p.is_null() { return Err(format!("libmpv has no {}", stringify!($name))); }
                    // SAFETY: the symbol has this C signature in mpv/client.h and mpv/render.h (mpv 0.42).
                    unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) $(-> $ret)?>(p) }
                },)* })
            }
        }
    };
}

mpv_lib! {
    mpv_create: fn() -> *mut mpv_handle;
    mpv_initialize: fn(*mut mpv_handle) -> c_int;
    mpv_terminate_destroy: fn(*mut mpv_handle);
    mpv_set_option_string: fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int;
    mpv_set_property_string: fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int;
    mpv_set_property_async: fn(*mut mpv_handle, u64, *const c_char, c_int, *mut c_void) -> c_int;
    mpv_get_property: fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int;
    mpv_get_property_string: fn(*mut mpv_handle, *const c_char) -> *mut c_char;
    mpv_command_async: fn(*mut mpv_handle, u64, *mut *const c_char) -> c_int;
    mpv_observe_property: fn(*mut mpv_handle, u64, *const c_char, c_int) -> c_int;
    mpv_wait_event: fn(*mut mpv_handle, f64) -> *mut mpv_event;
    mpv_wakeup: fn(*mut mpv_handle);
    mpv_free: fn(*mut c_void);
    mpv_error_string: fn(c_int) -> *const c_char;
    mpv_render_context_create: fn(*mut *mut mpv_render_context, *mut mpv_handle, *mut mpv_render_param) -> c_int;
    mpv_render_context_set_update_callback: fn(*mut mpv_render_context, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void);
    mpv_render_context_update: fn(*mut mpv_render_context) -> u64;
    mpv_render_context_render: fn(*mut mpv_render_context, *mut mpv_render_param) -> c_int;
    mpv_render_context_report_swap: fn(*mut mpv_render_context);
    mpv_render_context_free: fn(*mut mpv_render_context);
}

static LIB: OnceLock<Result<Lib, String>> = OnceLock::new();

fn lib() -> Result<&'static Lib, String> {
    LIB.get_or_init(|| unsafe {
        // libmpv pulls in FFmpeg's libraries (and libc++_shared) from the APK's lib folder.
        let h = dlopen(c"libmpv.so".as_ptr(), RTLD_NOW);
        if h.is_null() { return Err(format!("couldn't load libmpv: {}", cstr(dlerror()))); }
        let lib = Lib::load(h)?;
        // FFmpeg's MediaCodec decoder and mpv's AudioTrack output reach Java through the JavaVM FFmpeg holds.
        let av = dlopen(c"libavcodec.so".as_ptr(), RTLD_NOW);
        let set_vm = if av.is_null() { std::ptr::null_mut() } else { dlsym(av, c"av_jni_set_java_vm".as_ptr()) };
        if !set_vm.is_null() && !crate::android::java_vm().is_null() {
            let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int = std::mem::transmute(set_vm);
            f(crate::android::java_vm(), std::ptr::null_mut());
        }
        Ok(lib)
    }).as_ref().map_err(Clone::clone)
}

unsafe fn cstr(p: *const c_char) -> String { if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() } }

/// mpv's handle, used from several threads (libmpv's API is thread-safe).
#[derive(Clone, Copy)]
struct Handle(*mut mpv_handle);
// SAFETY: every libmpv client API function may be called from any thread.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Handle {
    fn set_option(self, l: &Lib, name: &str, value: &str) {
        let (n, v) = (CString::new(name).unwrap(), CString::new(value).unwrap());
        let rc = unsafe { (l.mpv_set_option_string)(self.0, n.as_ptr(), v.as_ptr()) };
        if rc < 0 { eprintln!("jasktv: mpv option {name}={value}: {}", unsafe { cstr((l.mpv_error_string)(rc)) }); }
    }
    /// Sets a property without waiting for mpv's core (the UI thread calls this).
    fn set_async(self, l: &Lib, name: &str, value: &str) {
        let (n, v) = (CString::new(name).unwrap(), CString::new(value).unwrap());
        let mut p = v.as_ptr();
        // MPV_FORMAT_STRING takes a char**; mpv copies the string before returning.
        unsafe { (l.mpv_set_property_async)(self.0, 0, n.as_ptr(), MPV_FORMAT_STRING, (&raw mut p).cast()) };
    }
    fn command_async(self, l: &Lib, args: &[&str]) {
        let owned: Vec<CString> = args.iter().map(|a| CString::new(*a).unwrap()).collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|a| a.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        unsafe { (l.mpv_command_async)(self.0, 0, ptrs.as_mut_ptr()) };
    }
    fn get_string(self, l: &Lib, name: &str) -> Option<String> {
        let n = CString::new(name).unwrap();
        let p = unsafe { (l.mpv_get_property_string)(self.0, n.as_ptr()) };
        if p.is_null() { return None; }
        let s = unsafe { cstr(p) };
        unsafe { (l.mpv_free)(p.cast()) };
        Some(s)
    }
    fn get_f64(self, l: &Lib, name: &str) -> Option<f64> {
        let n = CString::new(name).unwrap();
        let mut v = 0f64;
        (unsafe { (l.mpv_get_property)(self.0, n.as_ptr(), MPV_FORMAT_DOUBLE, (&raw mut v).cast()) } >= 0).then_some(v)
    }
    fn get_i64(self, l: &Lib, name: &str) -> Option<i64> {
        let n = CString::new(name).unwrap();
        let mut v = 0i64;
        (unsafe { (l.mpv_get_property)(self.0, n.as_ptr(), MPV_FORMAT_INT64, (&raw mut v).cast()) } >= 0).then_some(v)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// What the player screen reads, kept up to date by the event thread.

#[derive(Default)]
struct St {
    time: f64,
    duration: f64,
    paused: bool,
    eof: bool,
    speed: f64,
    failed: Option<String>,
    shown_once: bool,
    tracks: Option<Arc<[Track]>>,
    aid: i32,
    sid: i32,
    /// The picture's display size (after aspect correction), 0 until known.
    width: i64,
    height: i64,
    gamma: String,
    vcodec: String,
    hwdec: String,
    acodec: String,
    cache_time: f64,
    stream_pos: i64,
    vfps: f64,
    dropped: i64,
    bitrate: f64,
}

struct Shared {
    lib: &'static Lib,
    h: Handle,
    surface: NativeSurface,
    waker: Option<Waker>,
    st: Mutex<St>,
    quit: AtomicBool,
    /// Set by mpv's render update callback; the drawing thread waits on it.
    update: (Mutex<bool>, Condvar),
    /// Free picture buffers: Rune hands each back (on_release) once it has finished sampling it.
    slots: (Mutex<SlotState>, Condvar),
    shown: AtomicU64,
    /// Settings: ask a TV for a refresh rate to suit this file.
    match_fps: AtomicBool,
    /// User playback intent and whether the display is resynchronising.
    playback: Mutex<(bool, bool)>,
}

#[derive(Default)]
struct SlotState { generation: u64, busy: Vec<bool> }

impl Shared {
    fn wake(&self) { if let Some(w) = &self.waker { w(); } }
    fn set_playing(&self, play: bool) {
        let mut state = self.playback.lock().unwrap();
        state.0 = play;
        self.h.set_async(self.lib, "pause", if play && !state.1 { "no" } else { "yes" });
    }
}

pub struct Mpv {
    surface: NativeSurface,
    cell: Arc<OnceLock<Arc<Owner>>>,
    early: Arc<Mutex<Option<String>>>,
    closed: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
}

impl Mpv {
    pub fn open_after(url: String, start: f64, waker: Option<Waker>, prefs: crate::prefs::Prefs, delay: Duration) -> Mpv {
        let surface = NativeSurface::new();
        if let Some(w) = &waker { surface.set_waker(w.clone()); }
        let me = Mpv { surface: surface.clone(), cell: Arc::default(), early: Arc::default(), closed: Arc::default(), volume: Arc::new(AtomicU32::new(1f32.to_bits())) };
        let (cell, early, closed, volume) = (me.cell.clone(), me.early.clone(), me.closed.clone(), me.volume.clone());
        let _ = std::thread::Builder::new().name("mpv-open".into()).spawn(move || {
            std::thread::sleep(delay);
            if closed.load(Ordering::Acquire) { return; }
            let lease = StreamLease::acquire();
            if closed.load(Ordering::Acquire) { return; }
            match start_mpv(surface, waker.clone(), lease) {
                Ok(owner) => {
                    let s = &owner.0;
                    if closed.load(Ordering::Acquire) { close(owner); return; }
                    configure_for_file(&s, &prefs, start, f32::from_bits(volume.load(Ordering::Relaxed)));
                    s.h.command_async(s.lib, &["loadfile", &url]);
                    let _ = cell.set(owner.clone());
                    // Closed while opening: shut this one down too.
                    if closed.load(Ordering::Acquire) { close(owner); }
                }
                Err(e) => { *early.lock().unwrap() = Some(e); if let Some(w) = waker { w(); } }
            }
        });
        me
    }

    fn get(&self) -> Option<&Arc<Shared>> { self.cell.get().map(|owner| &owner.0) }
    fn st<T>(&self, f: impl FnOnce(&St) -> T) -> Option<T> { self.get().map(|s| f(&s.st.lock().unwrap())) }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        if let Some(s) = self.cell.get() { close(s.clone()); }
        self.surface.clear();
    }
}

/// Stops both threads and destroys mpv, off the UI thread.
fn close(owner: Arc<Owner>) {
    if owner.0.quit.swap(true, Ordering::AcqRel) { return; }
    let _ = std::thread::Builder::new().name("mpv-close".into()).spawn(move || {
        let s = &owner.0;
        s.h.command_async(s.lib, &["stop"]);
        { let (m, c) = &s.update; *m.lock().unwrap() = true; c.notify_all(); }
        s.slots.1.notify_all();
        unsafe { (s.lib.mpv_wakeup)(s.h.0) };
        // The drawing and event threads each hold an Arc; mpv goes once the last one lets go (Drop for Owner).
    });
}

/// Destroys mpv once nothing uses it: the last of the event thread, drawing thread and closer to finish drops this.
static STREAM_ACTIVE: Mutex<bool> = Mutex::new(false);
static STREAM_CLOSED: Condvar = Condvar::new();
struct StreamLease;
impl StreamLease {
    fn acquire() -> Self {
        let mut active = STREAM_CLOSED.wait_while(STREAM_ACTIVE.lock().unwrap(), |busy| *busy).unwrap();
        *active = true;
        Self
    }
}
impl Drop for StreamLease {
    fn drop(&mut self) {
        *STREAM_ACTIVE.lock().unwrap() = false;
        STREAM_CLOSED.notify_one();
    }
}

// The lease is released only after libmpv has closed the previous input.
struct Owner(Arc<Shared>, StreamLease);
impl Drop for Owner {
    fn drop(&mut self) { unsafe { (self.0.lib.mpv_terminate_destroy)(self.0.h.0) }; }
}

fn start_mpv(surface: NativeSurface, waker: Option<Waker>, lease: StreamLease) -> Result<Arc<Owner>, String> {
    let lib = lib()?;
    let h = Handle(unsafe { (lib.mpv_create)() });
    if h.0.is_null() { return Err("couldn't start mpv".into()); }
    for (k, v) in [
        ("vo", "libmpv"),
        ("gpu-api", "opengl"),
        ("opengl-es", "yes"),
        // Zero copy (AImageReader into GL), else MediaCodec copying back, else software.
        ("hwdec", "mediacodec,mediacodec-copy"),
        ("hwdec-codecs", "all"),
        ("ao", "audiotrack,aaudio,opensles"),
        // The TV's GPU draws the UI too: mpv's cheap scalers.
        ("profile", "fast"),
        ("keep-open", "yes"),
        ("idle", "yes"),
        ("input-default-bindings", "no"),
        ("osc", "no"),
        ("cache", "yes"),
        ("demuxer-max-bytes", "64MiB"),
        ("demuxer-max-back-bytes", "16MiB"),
        ("network-timeout", "30"),
        ("tls-verify", "yes"),
        ("sub-auto", "no"),
    ] { h.set_option(lib, k, v); }
    let rc = unsafe { (lib.mpv_initialize)(h.0) };
    if rc < 0 { unsafe { (lib.mpv_terminate_destroy)(h.0) }; return Err(format!("mpv didn't start: {}", unsafe { cstr((lib.mpv_error_string)(rc)) })); }
    let s = Arc::new(Shared {
        lib, h, surface, waker,
        st: Mutex::new(St { speed: 1.0, aid: -1, sid: -1, ..Default::default() }),
        quit: AtomicBool::new(false),
        update: (Mutex::new(false), Condvar::new()),
        slots: (Mutex::new(SlotState::default()), Condvar::new()),
        shown: AtomicU64::new(0),
        match_fps: AtomicBool::new(false),
        playback: Mutex::new((true, false)),
    });
    let owner = Arc::new(Owner(s.clone(), lease));
    *CURRENT.lock().unwrap() = Arc::downgrade(&owner);
    for (id, name, format) in OBSERVED {
        let n = CString::new(*name).unwrap();
        unsafe { (lib.mpv_observe_property)(h.0, *id, n.as_ptr(), *format) };
    }
    // The drawing thread creates mpv's render context; wait for it so the first picture has somewhere to go.
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    {
        let (s, owner) = (s.clone(), owner.clone());
        std::thread::Builder::new().name("mpv-draw".into()).spawn(move || { draw_thread(&s, ready_tx); drop(owner); }).map_err(|e| e.to_string())?;
    }
    if let Err(e) = ready_rx.recv().unwrap_or_else(|_| Err("mpv's drawing thread stopped".into())) {
        s.quit.store(true, Ordering::Release);
        return Err(e);
    }
    {
        let s2 = s.clone();
        let events_owner = owner.clone();
        if let Err(e) = std::thread::Builder::new().name("mpv-events".into()).spawn(move || { event_thread(&s2, &events_owner); }) {
            close(owner);
            return Err(e.to_string());
        }
    }
    Ok(owner)
}

/// Per-file choices: where to start, the volume, and the track preferences from Settings.
fn configure_for_file(s: &Shared, prefs: &crate::prefs::Prefs, start: f64, volume: f32) {
    let (l, h) = (s.lib, s.h);
    s.match_fps.store(prefs.match_frame_rate, Ordering::Relaxed);
    h.set_async(l, "start", &format!("{start:.3}"));
    h.set_async(l, "volume", &format!("{:.0}", volume * 100.0));
    // Settings: audio 0 file's default, 1 English, 2 original (left to the file's default: mpv can't tell which
    // track is the original language). Subtitles 0 off, 1 English, 2 English when the audio isn't English.
    if prefs.audio_language == 1 { h.set_async(l, "alang", "en,eng"); }
    match prefs.subtitles {
        0 => h.set_async(l, "sid", "no"),
        1 => h.set_async(l, "slang", "en,eng"),
        _ => { h.set_async(l, "slang", "en,eng"); h.set_async(l, "subs-with-matching-audio", "no"); }
    }
}

const OBSERVED: &[(u64, &str, c_int)] = &[
    (1, "time-pos", MPV_FORMAT_DOUBLE),
    (2, "duration", MPV_FORMAT_DOUBLE),
    (3, "pause", MPV_FORMAT_FLAG),
    (4, "eof-reached", MPV_FORMAT_FLAG),
    (5, "speed", MPV_FORMAT_DOUBLE),
    (6, "track-list", MPV_FORMAT_NONE),
    (7, "aid", MPV_FORMAT_STRING),
    (8, "sid", MPV_FORMAT_STRING),
    (9, "dwidth", MPV_FORMAT_INT64),
    (10, "dheight", MPV_FORMAT_INT64),
    (11, "video-params/gamma", MPV_FORMAT_STRING),
    (12, "video-format", MPV_FORMAT_STRING),
    (13, "hwdec-current", MPV_FORMAT_STRING),
    (14, "audio-codec-name", MPV_FORMAT_STRING),
];

fn event_thread(s: &Shared, owner: &Arc<Owner>) {
    let (l, h) = (s.lib, s.h);
    let mut polled = std::time::Instant::now();
    while !s.quit.load(Ordering::Acquire) {
        let e = unsafe { &*(l.mpv_wait_event)(h.0, 0.5) };
        let mut changed = true;
        match e.event_id {
            MPV_EVENT_SHUTDOWN => break,
            MPV_EVENT_PROPERTY_CHANGE => {
                let p = unsafe { &*(e.data as *const mpv_event_property) };
                let mut st = s.st.lock().unwrap();
                // SAFETY: `data` points at a value of `format` (or is null when the property is unavailable).
                unsafe {
                    let f64v = || (p.format == MPV_FORMAT_DOUBLE && !p.data.is_null()).then(|| *(p.data as *const f64));
                    let flag = || p.format == MPV_FORMAT_FLAG && !p.data.is_null() && *(p.data as *const c_int) != 0;
                    let i64v = || (p.format == MPV_FORMAT_INT64 && !p.data.is_null()).then(|| *(p.data as *const i64)).unwrap_or(0);
                    let text = || if p.format == MPV_FORMAT_STRING && !p.data.is_null() { cstr(*(p.data as *const *const c_char)) } else { String::new() };
                    match e.reply_userdata {
                        1 => st.time = f64v().unwrap_or(st.time),
                        2 => st.duration = f64v().unwrap_or(0.0),
                        3 => st.paused = flag(),
                        4 => st.eof = flag(),
                        5 => st.speed = f64v().unwrap_or(1.0),
                        6 => st.tracks = None,
                        7 => st.aid = text().parse().unwrap_or(-1),
                        8 => st.sid = text().parse().unwrap_or(-1),
                        9 => st.width = i64v(),
                        10 => st.height = i64v(),
                        11 => st.gamma = text(),
                        12 => st.vcodec = text(),
                        13 => st.hwdec = text(),
                        14 => st.acodec = text(),
                        _ => changed = false,
                    }
                }
                if e.reply_userdata == 6 { drop(st); let t = read_tracks(s); s.st.lock().unwrap().tracks = Some(t); }
            }
            MPV_EVENT_END_FILE => {
                let ef = unsafe { &*(e.data as *const mpv_event_end_file) };
                if ef.reason == MPV_END_FILE_REASON_ERROR {
                    let why = unsafe { cstr((l.mpv_error_string)(ef.error)) };
                    s.st.lock().unwrap().failed = Some(format!("Couldn't play this ({why})"));
                }
            }
            MPV_EVENT_FILE_LOADED => {
                if s.match_fps.load(Ordering::Relaxed) {
                    let owner = owner.clone();
                    let _ = std::thread::Builder::new().name("mpv-fps".into()).spawn(move || match_frame_rate(&owner.0));
                }
            }
            MPV_EVENT_PLAYBACK_RESTART => {}
            _ => changed = false,
        }
        // Read-ahead and frame counts for the stats panel (not observable properties), twice a second.
        if polled.elapsed() >= Duration::from_millis(500) {
            polled = std::time::Instant::now();
            let (cache, pos, fps) = (h.get_f64(l, "demuxer-cache-time"), h.get_i64(l, "stream-pos"), h.get_f64(l, "estimated-vf-fps"));
            let dropped = h.get_i64(l, "frame-drop-count").unwrap_or(0) + h.get_i64(l, "decoder-frame-drop-count").unwrap_or(0);
            let bitrate = h.get_f64(l, "video-bitrate").unwrap_or(0.0) + h.get_f64(l, "audio-bitrate").unwrap_or(0.0);
            let mut st = s.st.lock().unwrap();
            st.cache_time = cache.unwrap_or(0.0);
            st.stream_pos = pos.unwrap_or(st.stream_pos);
            st.vfps = fps.unwrap_or(0.0);
            st.dropped = dropped;
            st.bitrate = bitrate;
        }
        if changed { s.wake(); }
    }
}

/// The player now open, for pausing it when the app goes to the background.
static CURRENT: Mutex<std::sync::Weak<Owner>> = Mutex::new(std::sync::Weak::new());

/// Pauses whatever is playing (the app stopped: home, screen off, picture in picture closed).
pub fn pause_now() {
    let Some(o) = CURRENT.lock().unwrap().upgrade() else { return };
    if !o.0.quit.load(Ordering::Acquire) { o.0.set_playing(false); }
}

/// The frame rate a file declares, else the one mpv measures, snapped to a standard rate (as the old app does).
fn snap_fps(f: f64) -> Option<f32> {
    const RATES: [f64; 10] = [23.976, 24.0, 25.0, 29.97, 30.0, 47.952, 48.0, 50.0, 59.94, 60.0];
    let best = RATES.iter().copied().min_by(|a, b| (a - f).abs().total_cmp(&(b - f).abs()))?;
    ((best - f).abs() / best < 0.015).then_some(best as f32)
}

/// Frame-rate matching on a TV: once the rate is known, ask for a display mode that suits it. Switching blanks the
/// TV for a moment, so playback holds while it re-syncs and starts again from where it was.
fn match_frame_rate(s: &Shared) {
    let (l, h) = (s.lib, s.h);
    let mut fps = None;
    for _ in 0..40 {
        if s.quit.load(Ordering::Acquire) { return; }
        let f = h.get_f64(l, "container-fps").filter(|f| *f > 0.0).or_else(|| h.get_f64(l, "estimated-vf-fps").filter(|f| *f > 0.0));
        if let Some(f) = f { fps = snap_fps(f); break; }
        std::thread::sleep(Duration::from_millis(100));
    }
    let Some(fps) = fps else { return };
    if s.quit.load(Ordering::Acquire) || !crate::android::match_frame_rate(fps) { return; }
    {
        let mut state = s.playback.lock().unwrap();
        state.1 = true;
        h.set_async(l, "pause", "yes");
    }
    // The TV re-syncs its HDMI input after the switch; anything played before then is lost.
    std::thread::sleep(Duration::from_millis(2500));
    if s.quit.load(Ordering::Acquire) { return; }
    {
        let mut state = s.playback.lock().unwrap();
        state.1 = false;
        if state.0 { h.set_async(l, "pause", "no"); }
    }
}

fn read_tracks(s: &Shared) -> Arc<[Track]> {
    let (l, h) = (s.lib, s.h);
    let n = h.get_i64(l, "track-list/count").unwrap_or(0);
    let mut out = Vec::new();
    for i in 0..n {
        let get = |k: &str| h.get_string(l, &format!("track-list/{i}/{k}"));
        let kind = match get("type").as_deref() { Some("video") => 0, Some("audio") => 1, Some("sub") => 2, _ => continue };
        let index: i32 = get("id").and_then(|v| v.parse().ok()).unwrap_or(-1);
        let lang = get("lang").unwrap_or_default();
        let title = get("title").unwrap_or_default();
        let codec = get("codec").unwrap_or_default();
        let channels = get("demux-channel-count").unwrap_or_default();
        let mut label = match (lang.is_empty(), title.is_empty()) {
            (false, false) => format!("{} · {title}", language(&lang)),
            (false, true) => language(&lang),
            (true, false) => title.clone(),
            (true, true) => format!("Track {index}"),
        };
        if kind == 1 && !codec.is_empty() { label = format!("{label} · {}{}", codec.to_uppercase(), if channels.is_empty() { String::new() } else { format!(" {channels}ch") }); }
        out.push(Track {
            index, kind, label,
            // mpv draws every subtitle into the picture itself (libass), so the screen draws none.
            text_subtitle: false,
            english: matches!(lang.as_str(), "en" | "eng"),
            original: false,
            forced: get("forced").as_deref() == Some("yes"),
        });
    }
    out.into()
}

fn language(code: &str) -> String {
    match code { "en" | "eng" => "English", "ja" | "jpn" => "Japanese", "ko" | "kor" => "Korean", "es" | "spa" => "Spanish",
        "fr" | "fre" | "fra" => "French", "de" | "ger" | "deu" => "German", "it" | "ita" => "Italian", "hi" | "hin" => "Hindi",
        "pa" | "pan" => "Punjabi", "zh" | "chi" | "zho" => "Chinese", "pt" | "por" => "Portuguese", "ru" | "rus" => "Russian",
        other => return other.to_string() }.to_string()
}

// ---------------------------------------------------------------------------------------------------------------
// Drawing: an EGL context of our own, mpv's OpenGL renderer, pictures in AHardwareBuffers handed to Rune.

type EGLDisplay = *mut c_void;
type EGLConfig = *mut c_void;
type EGLContext = *mut c_void;
type EGLSurface = *mut c_void;
type EGLImageKHR = *mut c_void;
type EGLSyncKHR = *mut c_void;
type EGLint = i32;

const EGL_NONE: EGLint = 0x3038;
const EGL_RED_SIZE: EGLint = 0x3024;
const EGL_GREEN_SIZE: EGLint = 0x3023;
const EGL_BLUE_SIZE: EGLint = 0x3022;
const EGL_ALPHA_SIZE: EGLint = 0x3021;
const EGL_RENDERABLE_TYPE: EGLint = 0x3040;
const EGL_OPENGL_ES3_BIT: EGLint = 0x40;
const EGL_SURFACE_TYPE: EGLint = 0x3033;
const EGL_PBUFFER_BIT: EGLint = 0x1;
const EGL_WIDTH: EGLint = 0x3057;
const EGL_HEIGHT: EGLint = 0x3056;
const EGL_CONTEXT_CLIENT_VERSION: EGLint = 0x3098;
const EGL_OPENGL_ES_API: u32 = 0x30A0;
const EGL_NATIVE_BUFFER_ANDROID: u32 = 0x3140;
const EGL_IMAGE_PRESERVED_KHR: EGLint = 0x30D2;
const EGL_SYNC_NATIVE_FENCE_ANDROID: u32 = 0x3144;

const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
const GL_RGBA8: c_int = 0x8058;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_LINEAR: c_int = 0x2601;

#[link(name = "EGL")]
unsafe extern "C" {
    fn eglGetDisplay(id: *mut c_void) -> EGLDisplay;
    fn eglInitialize(d: EGLDisplay, major: *mut EGLint, minor: *mut EGLint) -> u32;
    fn eglBindAPI(api: u32) -> u32;
    fn eglChooseConfig(d: EGLDisplay, attrs: *const EGLint, configs: *mut EGLConfig, size: EGLint, n: *mut EGLint) -> u32;
    fn eglCreateContext(d: EGLDisplay, c: EGLConfig, share: EGLContext, attrs: *const EGLint) -> EGLContext;
    fn eglCreatePbufferSurface(d: EGLDisplay, c: EGLConfig, attrs: *const EGLint) -> EGLSurface;
    fn eglMakeCurrent(d: EGLDisplay, draw: EGLSurface, read: EGLSurface, ctx: EGLContext) -> u32;
    fn eglDestroyContext(d: EGLDisplay, ctx: EGLContext) -> u32;
    fn eglDestroySurface(d: EGLDisplay, s: EGLSurface) -> u32;
    fn eglGetProcAddress(name: *const c_char) -> *mut c_void;
    fn eglGetError() -> EGLint;
}

#[link(name = "GLESv2")]
unsafe extern "C" {
    fn glGenTextures(n: c_int, out: *mut u32);
    fn glDeleteTextures(n: c_int, t: *const u32);
    fn glBindTexture(target: u32, t: u32);
    fn glTexParameteri(target: u32, name: u32, value: c_int);
    fn glGenFramebuffers(n: c_int, out: *mut u32);
    fn glDeleteFramebuffers(n: c_int, f: *const u32);
    fn glBindFramebuffer(target: u32, f: u32);
    fn glFramebufferTexture2D(target: u32, attachment: u32, textarget: u32, t: u32, level: c_int);
    fn glCheckFramebufferStatus(target: u32) -> u32;
    fn glFlush();
    fn glFinish();
}

#[repr(C)]
#[derive(Default)]
struct AHardwareBuffer_Desc { width: u32, height: u32, layers: u32, format: u32, usage: u64, stride: u32, rfu0: u32, rfu1: u64 }
const AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM: u32 = 1;
const AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE: u64 = 1 << 8;
const AHARDWAREBUFFER_USAGE_GPU_FRAMEBUFFER: u64 = 1 << 9;

#[link(name = "android")]
unsafe extern "C" {
    fn AHardwareBuffer_allocate(desc: *const AHardwareBuffer_Desc, out: *mut *mut c_void) -> c_int;
    fn AHardwareBuffer_release(b: *mut c_void);
}

/// EGL extension functions, looked up once the display is up.
struct Ext {
    get_client_buffer: unsafe extern "C" fn(*const c_void) -> *mut c_void,
    create_image: unsafe extern "C" fn(EGLDisplay, EGLContext, u32, *mut c_void, *const EGLint) -> EGLImageKHR,
    destroy_image: unsafe extern "C" fn(EGLDisplay, EGLImageKHR) -> u32,
    image_target_texture: unsafe extern "C" fn(u32, EGLImageKHR),
    /// Native fences (EGL_ANDROID_native_fence_sync); without them each picture waits for glFinish.
    fence: Option<(
        unsafe extern "C" fn(EGLDisplay, u32, *const EGLint) -> EGLSyncKHR,
        unsafe extern "C" fn(EGLDisplay, EGLSyncKHR) -> u32,
        unsafe extern "C" fn(EGLDisplay, EGLSyncKHR) -> EGLint,
    )>,
}

unsafe fn proc<T>(name: &CStr) -> Option<T> {
    let p = unsafe { eglGetProcAddress(name.as_ptr()) };
    // SAFETY: caller names the EGL/GL function whose signature `T` is.
    (!p.is_null()).then(|| unsafe { std::mem::transmute_copy::<*mut c_void, T>(&p) })
}

static GLES: OnceLock<usize> = OnceLock::new();

/// mpv's GL loader: EGL first (extensions, and core functions on Android), then libGLESv3 for core functions.
unsafe extern "C" fn get_proc_address(_ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    let p = unsafe { eglGetProcAddress(name) };
    if !p.is_null() { return p; }
    let h = *GLES.get_or_init(|| unsafe { dlopen(c"libGLESv3.so".as_ptr(), RTLD_NOW) } as usize);
    if h == 0 { return std::ptr::null_mut(); }
    unsafe { dlsym(h as *mut c_void, name) }
}

struct Slot { ahb: *mut c_void, image: EGLImageKHR, tex: u32, fbo: u32 }

struct Gl { dpy: EGLDisplay, ctx: EGLContext, surf: EGLSurface, ext: Ext, slots: Vec<Slot>, size: (i32, i32) }

impl Gl {
    unsafe fn new() -> Result<Gl, String> {
        unsafe {
            let dpy = eglGetDisplay(std::ptr::null_mut());
            if dpy.is_null() || eglInitialize(dpy, std::ptr::null_mut(), std::ptr::null_mut()) == 0 { return Err("no EGL display".into()); }
            eglBindAPI(EGL_OPENGL_ES_API);
            let attrs = [EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, 8,
                EGL_RENDERABLE_TYPE, EGL_OPENGL_ES3_BIT, EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_NONE];
            let (mut cfg, mut n) = (std::ptr::null_mut(), 0);
            if eglChooseConfig(dpy, attrs.as_ptr(), &mut cfg, 1, &mut n) == 0 || n < 1 { return Err("no GLES 3 EGL config".into()); }
            let cattrs = [EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE];
            let ctx = eglCreateContext(dpy, cfg, std::ptr::null_mut(), cattrs.as_ptr());
            if ctx.is_null() { return Err(format!("couldn't make a GLES 3 context (EGL 0x{:x})", eglGetError())); }
            let sattrs = [EGL_WIDTH, 1, EGL_HEIGHT, 1, EGL_NONE];
            let surf = eglCreatePbufferSurface(dpy, cfg, sattrs.as_ptr());
            if eglMakeCurrent(dpy, surf, surf, ctx) == 0 { return Err(format!("couldn't use the GLES context (EGL 0x{:x})", eglGetError())); }
            let ext = Ext {
                get_client_buffer: proc(c"eglGetNativeClientBufferANDROID").ok_or("no eglGetNativeClientBufferANDROID")?,
                create_image: proc(c"eglCreateImageKHR").ok_or("no eglCreateImageKHR")?,
                destroy_image: proc(c"eglDestroyImageKHR").ok_or("no eglDestroyImageKHR")?,
                image_target_texture: proc(c"glEGLImageTargetTexture2DOES").ok_or("no glEGLImageTargetTexture2DOES")?,
                fence: match (proc(c"eglCreateSyncKHR"), proc(c"eglDestroySyncKHR"), proc(c"eglDupNativeFenceFDANDROID")) {
                    (Some(a), Some(b), Some(c)) => Some((a, b, c)),
                    _ => None,
                },
            };
            Ok(Gl { dpy, ctx, surf, ext, slots: Vec::new(), size: (0, 0) })
        }
    }

    /// (Re)makes the picture buffers at `size`. Buffers Rune still holds stay alive until it lets go (it keeps its
    /// own reference); only our GL objects go now.
    unsafe fn resize(&mut self, s: &Shared, size: (i32, i32)) -> Result<(), String> {
        unsafe { self.free_slots(); }
        self.size = size;
        let mut slots = Vec::new();
        for _ in 0..SLOTS {
            let desc = AHardwareBuffer_Desc { width: size.0 as u32, height: size.1 as u32, layers: 1,
                format: AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM,
                usage: AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE | AHARDWAREBUFFER_USAGE_GPU_FRAMEBUFFER, ..Default::default() };
            let mut ahb = std::ptr::null_mut();
            unsafe {
                if AHardwareBuffer_allocate(&desc, &mut ahb) != 0 || ahb.is_null() { return Err(format!("couldn't allocate a {}×{} picture buffer", size.0, size.1)); }
                let buf = (self.ext.get_client_buffer)(ahb);
                let attrs = [EGL_IMAGE_PRESERVED_KHR, 1, EGL_NONE];
                let image = (self.ext.create_image)(self.dpy, std::ptr::null_mut(), EGL_NATIVE_BUFFER_ANDROID, buf, attrs.as_ptr());
                if image.is_null() { AHardwareBuffer_release(ahb); return Err(format!("couldn't wrap a picture buffer for GL (EGL 0x{:x})", eglGetError())); }
                let (mut tex, mut fbo) = (0, 0);
                glGenTextures(1, &mut tex);
                glBindTexture(GL_TEXTURE_2D, tex);
                (self.ext.image_target_texture)(GL_TEXTURE_2D, image);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                glGenFramebuffers(1, &mut fbo);
                glBindFramebuffer(GL_FRAMEBUFFER, fbo);
                glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
                let ok = glCheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
                glBindFramebuffer(GL_FRAMEBUFFER, 0);
                slots.push(Slot { ahb, image, tex, fbo });
                if !ok { self.slots = slots; return Err("picture buffer isn't renderable".into()); }
            }
        }
        self.slots = slots;
        let mut st = s.slots.0.lock().unwrap();
        st.generation += 1;
        st.busy = vec![false; SLOTS];
        Ok(())
    }

    unsafe fn free_slots(&mut self) {
        for sl in self.slots.drain(..) {
            unsafe {
                glDeleteFramebuffers(1, &sl.fbo);
                glDeleteTextures(1, &sl.tex);
                (self.ext.destroy_image)(self.dpy, sl.image);
                AHardwareBuffer_release(sl.ahb);
            }
        }
    }

    /// A sync_file fd that signals when the GL commands so far have run, or None after waiting for them here.
    unsafe fn fence(&self) -> Option<OwnedFd> {
        unsafe {
            if let Some((create, destroy, dup)) = self.ext.fence {
                let attrs = [EGL_NONE];
                let sync = create(self.dpy, EGL_SYNC_NATIVE_FENCE_ANDROID, attrs.as_ptr());
                if !sync.is_null() {
                    glFlush();
                    let fd = dup(self.dpy, sync);
                    destroy(self.dpy, sync);
                    if fd >= 0 { return Some(OwnedFd::from_raw_fd(fd)); }
                }
            }
            glFinish();
            None
        }
    }
}

impl Drop for Gl {
    fn drop(&mut self) {
        unsafe {
            self.free_slots();
            eglMakeCurrent(self.dpy, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            eglDestroySurface(self.dpy, self.surf);
            eglDestroyContext(self.dpy, self.ctx);
        }
    }
}

/// Picture buffers: one on screen, one being drawn, one spare.
const SLOTS: usize = 3;
/// The largest picture mpv draws. Rune shows the video inside its window, which Android TV draws at 1080p (the Fire
/// TV upscales the whole UI to 4K), so drawing larger only costs GPU time and memory.
const MAX_SIZE: (i64, i64) = (1920, 1080);

unsafe extern "C" fn on_update(ctx: *mut c_void) {
    // SAFETY: `ctx` is the `Shared` the drawing thread registered; it outlives the render context.
    let s = unsafe { &*(ctx as *const Shared) };
    let (m, c) = &s.update;
    *m.lock().unwrap() = true;
    c.notify_one();
}

fn draw_thread(s: &Arc<Shared>, ready: std::sync::mpsc::Sender<Result<(), String>>) {
    let l = s.lib;
    let mut gl = match unsafe { Gl::new() } { Ok(g) => g, Err(e) => { let _ = ready.send(Err(e)); return; } };
    let mut init = mpv_opengl_init_params { get_proc_address, get_proc_address_ctx: std::ptr::null_mut() };
    let mut params = [
        mpv_render_param { type_: MPV_RENDER_PARAM_API_TYPE, data: c"opengl".as_ptr() as *mut c_void },
        mpv_render_param { type_: MPV_RENDER_PARAM_OPENGL_INIT_PARAMS, data: (&raw mut init).cast() },
        mpv_render_param { type_: MPV_RENDER_PARAM_INVALID, data: std::ptr::null_mut() },
    ];
    let mut ctx = std::ptr::null_mut();
    let rc = unsafe { (l.mpv_render_context_create)(&mut ctx, s.h.0, params.as_mut_ptr()) };
    if rc < 0 { let _ = ready.send(Err(format!("mpv couldn't draw with GLES: {}", unsafe { cstr((l.mpv_error_string)(rc)) }))); return; }
    unsafe { (l.mpv_render_context_set_update_callback)(ctx, Some(on_update), Arc::as_ptr(s) as *mut c_void) };
    let _ = ready.send(Ok(()));
    let mut frame_id = 0u64;
    loop {
        {
            let (m, c) = &s.update;
            let mut pending = m.lock().unwrap();
            while !*pending && !s.quit.load(Ordering::Acquire) { pending = c.wait_timeout(pending, Duration::from_millis(250)).unwrap().0; }
            *pending = false;
        }
        if s.quit.load(Ordering::Acquire) { break; }
        if unsafe { (l.mpv_render_context_update)(ctx) } & MPV_RENDER_UPDATE_FRAME == 0 { continue; }
        let want = {
            let st = s.st.lock().unwrap();
            fit(st.width, st.height)
        };
        if want.0 > 0 && want != gl.size {
            if let Err(e) = unsafe { gl.resize(s, want) } {
                s.st.lock().unwrap().failed = Some(format!("Couldn't show the picture ({e})"));
                s.wake();
                break;
            }
        }
        // A free buffer, waiting a little for Rune to finish with one; else mpv skips this picture.
        let slot = if gl.size.0 > 0 && !gl.slots.is_empty() {
            let (m, c) = &s.slots;
            let mut st = m.lock().unwrap();
            let deadline = std::time::Instant::now() + Duration::from_millis(40);
            loop {
                if let Some(i) = st.busy.iter().position(|b| !b) { st.busy[i] = true; break Some((i, st.generation)); }
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() || s.quit.load(Ordering::Acquire) { break None; }
                st = c.wait_timeout(st, left).unwrap().0;
            }
        } else { None };
        let Some((i, generation)) = slot else {
            let mut skip: c_int = 1;
            let mut p = [mpv_render_param { type_: MPV_RENDER_PARAM_SKIP_RENDERING, data: (&raw mut skip).cast() },
                mpv_render_param { type_: MPV_RENDER_PARAM_INVALID, data: std::ptr::null_mut() }];
            unsafe { (l.mpv_render_context_render)(ctx, p.as_mut_ptr()) };
            continue;
        };
        let sl = &gl.slots[i];
        let mut fbo = mpv_opengl_fbo { fbo: sl.fbo as c_int, w: gl.size.0, h: gl.size.1, internal_format: GL_RGBA8 };
        // mpv draws an FBO top row first, which is how Vulkan reads the buffer: no flip.
        let mut flip: c_int = 0;
        let mut p = [
            mpv_render_param { type_: MPV_RENDER_PARAM_OPENGL_FBO, data: (&raw mut fbo).cast() },
            mpv_render_param { type_: MPV_RENDER_PARAM_FLIP_Y, data: (&raw mut flip).cast() },
            mpv_render_param { type_: MPV_RENDER_PARAM_INVALID, data: std::ptr::null_mut() },
        ];
        let rc = unsafe { (l.mpv_render_context_render)(ctx, p.as_mut_ptr()) };
        if rc < 0 {
            s.st.lock().unwrap().failed = Some(format!("Couldn't show the picture ({})", unsafe { cstr((l.mpv_error_string)(rc)) }));
            s.wake();
            break;
        }
        let fence = unsafe { gl.fence() };
        frame_id += 1;
        // SAFETY: `sl.ahb` is a live buffer we hold a reference to; Rune takes its own.
        match unsafe { HardwareBuffer::from_raw(sl.ahb) } {
            Ok(mut hb) => {
                if let Some(fd) = fence { hb = hb.acquire_fence(fd); }
                let back = Arc::downgrade(s);
                hb = hb.on_release(move || {
                    let Some(back) = back.upgrade() else { return };
                    let (m, c) = &back.slots;
                    let mut st = m.lock().unwrap();
                    if st.generation == generation { if let Some(b) = st.busy.get_mut(i) { *b = false; } }
                    c.notify_one();
                });
                if let Err(e) = s.surface.push_hardware_buffer(hb, frame_id) {
                    s.st.lock().unwrap().failed = Some(format!("Couldn't show the picture ({e})"));
                    s.wake();
                    break;
                }
            }
            Err(e) => {
                s.st.lock().unwrap().failed = Some(format!("Picture buffer refused: {e}"));
                s.wake();
                break;
            }
        }
        unsafe { (l.mpv_render_context_report_swap)(ctx) };
        s.shown.fetch_add(1, Ordering::Relaxed);
        let first = { let mut st = s.st.lock().unwrap(); !std::mem::replace(&mut st.shown_once, true) };
        if first { s.wake(); }
    }
    // The render context goes before mpv itself, with its GL context current.
    unsafe { (l.mpv_render_context_free)(ctx) };
    s.surface.clear();
    drop(gl);
}

/// The picture's size on its buffer: the video's display size, scaled down to fit MAX_SIZE.
fn fit(w: i64, h: i64) -> (i32, i32) {
    if w <= 0 || h <= 0 { return (0, 0); }
    let k = (MAX_SIZE.0 as f64 / w as f64).min(MAX_SIZE.1 as f64 / h as f64).min(1.0);
    (((w as f64 * k).round() as i32).max(2) & !1, ((h as f64 * k).round() as i32).max(2) & !1)
}

// ---------------------------------------------------------------------------------------------------------------

impl Backend for Mpv {
    fn surface(&self) -> &NativeSurface { &self.surface }
    fn failed(&self) -> Option<String> {
        self.early.lock().unwrap().clone().or_else(|| self.st(|s| s.failed.clone()).flatten())
    }
    fn loading(&self) -> bool { self.failed().is_none() && !self.st(|s| s.shown_once).unwrap_or(false) }
    fn ended(&self) -> bool { self.st(|s| s.eof).unwrap_or(false) }
    fn playing(&self) -> bool {
        let Some(s) = self.get() else { return false };
        let intent = s.playback.lock().unwrap();
        let st = s.st.lock().unwrap();
        (if intent.1 { intent.0 } else { !st.paused }) && !st.eof && st.shown_once
    }
    fn time(&self) -> f64 { self.st(|s| s.time).unwrap_or(0.0) }
    fn duration(&self) -> f64 { self.st(|s| s.duration).unwrap_or(0.0) }
    fn speed(&self) -> f64 { self.st(|s| s.speed).unwrap_or(1.0) }

    fn set_playing(&self, play: bool) {
        if let Some(s) = self.get() { s.set_playing(play); }
    }
    fn seek(&self, to: f64) {
        if let Some(s) = self.get() {
            { let mut st = s.st.lock().unwrap(); st.time = to; st.eof = false; }
            s.h.command_async(s.lib, &["seek", &format!("{to:.3}"), "absolute"]);
        }
    }
    fn set_speed(&self, speed: f64) {
        if let Some(s) = self.get() { s.h.set_async(s.lib, "speed", &format!("{speed:.3}")); }
    }
    fn set_volume(&self, volume: f32) {
        self.volume.store(volume.to_bits(), Ordering::Relaxed);
        if let Some(s) = self.get() { s.h.set_async(s.lib, "volume", &format!("{:.0}", volume.clamp(0.0, 1.0) * 100.0)); }
    }

    fn tracks(&self) -> Arc<[Track]> { self.st(|s| s.tracks.clone()).flatten().unwrap_or_else(|| Arc::from(Vec::new())) }
    fn audio_track(&self) -> i32 { self.st(|s| s.aid).unwrap_or(-1) }
    fn select_audio(&self, index: i32) {
        if let Some(s) = self.get() { s.h.set_async(s.lib, "aid", &index.to_string()); }
    }
    fn subtitle_track(&self) -> i32 { self.st(|s| s.sid).unwrap_or(-1) }
    fn select_subtitle(&self, index: i32) {
        if let Some(s) = self.get() { s.h.set_async(s.lib, "sid", &if index < 0 { "no".to_string() } else { index.to_string() }); }
    }
    fn subtitle_at(&self, _at: f64) -> Option<String> { None }

    fn badge(&self) -> Option<String> {
        self.st(|s| {
            if s.height <= 0 { return None; }
            let res = if s.width >= 3200 || s.height >= 1800 { "4K" } else if s.height >= 1000 { "1080p" } else if s.height >= 700 { "720p" } else { "SD" };
            let hdr = match s.gamma.as_str() { "pq" => " HDR", "hlg" => " HLG", _ => "" };
            Some(format!("{res}{hdr}"))
        }).flatten()
    }
    fn reading(&self) -> Option<Reading> {
        let s = self.get()?;
        let st = s.st.lock().unwrap();
        Some(Reading { bytes: st.stream_pos, read_to: st.time + st.cache_time, fps: st.vfps, shown: s.shown.load(Ordering::Relaxed), dropped: st.dropped.max(0) as u64, ..Default::default() })
    }
    fn facts(&self, fps: f64) -> Vec<(&'static str, String)> {
        let Some(s) = self.get() else { return vec![] };
        let st = s.st.lock().unwrap();
        let mut out = vec![("Resolution", format!("{}×{}{}", st.width, st.height, if fps > 0.0 { format!(" · {} fps", (fps * 1000.0).round() / 1000.0) } else { String::new() }))];
        if !st.vcodec.is_empty() { out.push(("Video", st.vcodec.to_uppercase())); }
        out.push(("Dynamic range", match st.gamma.as_str() { "pq" => "HDR10 (PQ) → SDR".to_string(), "hlg" => "HLG → SDR".to_string(), _ => "SDR".to_string() }));
        if !st.acodec.is_empty() { out.push(("Audio", st.acodec.to_uppercase())); }
        if st.bitrate > 0.0 { out.push(("Bitrate", format!("{:.1} Mb/s", st.bitrate / 1e6))); }
        let decoder = match st.hwdec.as_str() {
            "mediacodec" => "mpv · MediaCodec (GPU, zero copy)".to_string(),
            "mediacodec-copy" => "mpv · MediaCodec (GPU, copied back)".to_string(),
            "" | "no" => "mpv · software".to_string(),
            other => format!("mpv · {other}"),
        };
        out.push(("Decoder", decoder));
        out.push(("Drawn at", format!("{}×{}", fit(st.width, st.height).0, fit(st.width, st.height).1)));
        out
    }
}
