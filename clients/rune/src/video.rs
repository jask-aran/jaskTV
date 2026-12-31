//! The player's engine on Windows, behind `Backend` (backend.rs): FFmpeg (native/jp.c) reads the file straight from its
//! URL and decodes the picture (on the GPU where it can) and the sound to 48 kHz stereo; this module keeps the clock,
//! hands each picture to Rune as it falls due and plays the sound through Rune's audio output, whose heard-sample count
//! is the clock. A D3D11VA or NVDEC picture stays on the GPU (`D3d11FrameBridge` copies the decoder's texture slice, or
//! jp.c's own copy of an NVDEC picture, into a shared texture); one from the software decoder, or from NVDEC when the
//! GPU copy can't run, reaches Rune as NV12 or P010 planes in reused buffers (`Planes`). A decoding thread works up to
//! three pictures ahead of the presenting one, which hands each to Rune as it falls due.

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use rune::native_surface::windows::{D3d11FrameBridge, SharedTexture, adapter_luid};
// Rune takes its own COM wrappers; ours come from the `windows` crate. Both are the same raw COM pointers.
use rune::gpu::win_com::{DxWrapper, ID3D11Device as RuneDevice, ID3D11DeviceContext as RuneContext, ID3D11Texture2D as RuneTexture};
use rune::native_surface::{ByteFrame, ColorInfo, Format, Matrix, PlaneRecycler, Transfer};
use rune::{AudioOutput, AudioOutputSpec, NativeSurface, SampleFormat, Waker};

use crate::backend::{self, Backend, Place, Reading, Track};
use crate::subs::{self, Cue, How, Subtitles};
use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
use windows::core::Interface;

#[repr(C)]
#[derive(Default)]
struct JpInfo {
    duration: f64,
    width: c_int,
    height: c_int,
    transfer: c_int,
    primaries: c_int,
    matrix: c_int,
    full_range: c_int,
    audio_stream: c_int,
    bit_rate: i64,
    vcodec: [c_char; 32],
}

#[repr(C)]
struct JpVideo {
    texture: *mut c_void,
    slice: c_int,
    width: c_int,
    height: c_int,
    serial: c_int,
    pts: f64,
    frame: *mut c_void,
    transfer: c_int,
    primaries: c_int,
    matrix: c_int,
    full_range: c_int,
    peak_nits: f32,
    /// 0: `texture`/`slice` is a D3D11 picture. 1: planes for `jp_copy_planes` (NV12, or P010's layout when `wide`).
    kind: c_int,
    wide: c_int,
    /// Width of one pixel over its height.
    pixel_ratio: f32,
}

#[repr(C)]
#[derive(Clone)]
pub struct JpTrack {
    pub index: c_int,
    /// 0 video, 1 audio, 2 subtitle.
    pub kind: c_int,
    pub channels: c_int,
    pub is_default: c_int,
    original: c_int,
    forced: c_int,
    /// 1 text, 2 pictures, 0 one that can't be read.
    subtitle: c_int,
    codec: [c_char; 32],
    lang: [c_char; 16],
    title: [c_char; 96],
}

/// The places of a picture subtitle's parts, on a picture of `wide` by `tall`.
#[repr(C)]
#[derive(Default)]
struct JpPicture {
    id: c_int,
    wide: c_int,
    tall: c_int,
    count: c_int,
    x: [c_int; 4],
    y: [c_int; 4],
    w: [c_int; 4],
    h: [c_int; 4],
}

// The engine's C functions. By default they are jp.c built into this exe against the stock FFmpeg DLLs. With
// JASKTV_FFMPEG=deckard they come from jasktv-jp-deckard.dll beside the exe instead: the same jp.c built against
// Deckard's FFmpeg fork (built by build.rs when DECKARD_FFMPEG_DIR is set; see tools/deckard-ffmpeg.ps1). The two
// FFmpeg versions have different DLL names (avcodec-62 and avcodec-63 …), so both sets sit beside the exe.
macro_rules! engine {
    ($($name:ident($($arg:ident: $ty:ty),*) $(-> $ret:ty)?;)*) => {
        mod stock {
            use super::*;
            unsafe extern "C" { $(pub fn $name($($arg: $ty),*) $(-> $ret)?;)* }
        }
        struct Engine {
            /// Why the engine asked for (JASKTV_FFMPEG) isn't the one running, for the stats.
            note: Option<String>,
            $($name: unsafe extern "C" fn($($ty),*) $(-> $ret)?,)*
        }
        impl Engine {
            fn stock(note: Option<String>) -> Engine { Engine { note, $($name: stock::$name,)* } }
            /// SAFETY: `lib` must be a loaded jp.c engine DLL, whose exports have exactly these signatures.
            unsafe fn from(lib: windows::Win32::Foundation::HMODULE) -> Result<Engine, &'static str> {
                use windows::Win32::System::LibraryLoader::GetProcAddress;
                $(let $name = unsafe { GetProcAddress(lib, windows::core::PCSTR(concat!(stringify!($name), "\0").as_ptr())) }
                    .ok_or(stringify!($name))?;)*
                // SAFETY: each export is the jp.c function of that name (caller's contract).
                Ok(Engine { note: None, $($name: unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "C" fn($($ty),*) $(-> $ret)?>($name) },)* })
            }
        }
        $(#[allow(clippy::too_many_arguments)]
        unsafe fn $name($($arg: $ty),*) $(-> $ret)? { unsafe { (engine().$name)($($arg),*) } })*
    };
}

engine! {
    jp_open(url: *const c_char, at: f64, device: *mut c_void, cancel: extern "C" fn(*mut c_void) -> c_int, token: *mut c_void, info: *mut JpInfo, err: *mut c_char, errlen: c_int) -> *mut c_void;
    jp_open_cached(url: *const c_char, at: f64, device: *mut c_void, cancel: extern "C" fn(*mut c_void) -> c_int, token: *mut c_void, info: *mut JpInfo, err: *mut c_char, errlen: c_int, hooks: *const crate::disk_cache::CacheHooks) -> *mut c_void;
    jp_set_memory(j: *mut c_void, ahead: i64, back: i64, seconds: f64);
    jp_set_paused(j: *mut c_void, paused: c_int);
    jp_set_tap_enabled(j: *mut c_void, enabled: c_int);
    jp_watch_black(j: *mut c_void);
    jp_set_live(j: *mut c_void);
    jp_held(j: *mut c_void, from: *mut f64, to: *mut f64) -> c_int;
    jp_black(j: *mut c_void) -> c_int;
    jp_read_failed(j: *mut c_void) -> c_int;
    jp_cache_stats(j: *mut c_void, network: *mut i64, cached: *mut i64, size: *mut i64);
    jp_next_video(j: *mut c_void, out: *mut JpVideo, ms: c_int) -> c_int;
    jp_release_video(frame: *mut c_void);
    jp_copy_planes(frame: *mut c_void, y: *mut u8, uv: *mut u8, width: c_int, height: c_int, wide: c_int) -> c_int;
    jp_decoder(j: *mut c_void, threads: *mut c_int) -> c_int;
    jp_behind(j: *mut c_void, on: c_int);
    jp_next_audio(j: *mut c_void, data: *mut *const f32, pts: *mut f64, serial: *mut c_int, ms: c_int) -> c_int;
    jp_select_subtitle(j: *mut c_void, index: c_int);
    jp_subtitles_at(j: *mut c_void, at: f64, out: *mut c_char, max: c_int) -> c_int;
    jp_picture_at(j: *mut c_void, at: f64, out: *mut JpPicture) -> c_int;
    jp_picture_copy(j: *mut c_void, id: c_int, part: c_int, rgba: *mut u8, bytes: i64) -> c_int;
    jp_subtitle_next(j: *mut c_void, at: f64) -> f64;
    jp_subtitle_head(j: *mut c_void, index: c_int, out: *mut c_char, max: c_int) -> c_int;
    jp_start(j: *mut c_void, audio: c_int) -> c_int;
    jp_seek(j: *mut c_void, seconds: f64, forward: c_int, audio: c_int) -> c_int;
    jp_tracks(j: *mut c_void, out: *mut JpTrack, max: c_int) -> c_int;
    jp_close(j: *mut c_void);
    jp_set_speed(j: *mut c_void, speed: f64);
    jp_chapter(j: *mut c_void, index: c_int, start: *mut f64, end: *mut f64, title: *mut c_char, max: c_int) -> c_int;
    jp_stats(j: *mut c_void, bytes: *mut i64, read_to: *mut f64, fps: *mut f64, disk_ahead: *mut f64, ram_bytes: *mut i64);
    jp_ffmpeg_version() -> *const c_char;
    jp_local_minutes(seconds: c_int) -> c_int;
    jp_tap_state(j: *mut c_void, generation: *mut c_uint, total: *mut i64, total32: *mut i64, pts: *mut f64);
    jp_tap_read(j: *mut c_void, from: i64, out: *mut i16, max: i64) -> i64;
    jp_tap32_read(j: *mut c_void, from: i64, out: *mut i16, max: i64) -> i64;
}

/// The engine for this run, picked once from JASKTV_FFMPEG (stock unless it says deckard). A Deckard engine that
/// won't load falls back to stock, and the stats say why.
fn engine() -> &'static Engine {
    static ENGINE: std::sync::OnceLock<Engine> = std::sync::OnceLock::new();
    ENGINE.get_or_init(|| {
        if !std::env::var("JASKTV_FFMPEG").is_ok_and(|v| v.eq_ignore_ascii_case("deckard")) { return Engine::stock(None); }
        let Some(path) = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("jasktv-jp-deckard.dll"))) else {
            return Engine::stock(Some("no exe folder".into()));
        };
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: a NUL-terminated path; the DLL is ours (build.rs), and stays loaded for the life of the process.
        match unsafe { windows::Win32::System::LibraryLoader::LoadLibraryW(windows::core::PCWSTR(wide.as_ptr())) } {
            Ok(lib) => unsafe { Engine::from(lib) }.unwrap_or_else(|missing| Engine::stock(Some(format!("jasktv-jp-deckard.dll has no {missing}")))),
            Err(e) => Engine::stock(Some(format!("jasktv-jp-deckard.dll didn't load: {e}"))),
        }
    })
}

fn text(chars: &[c_char]) -> String {
    // SAFETY: the C side always NUL-terminates these fixed buffers (snprintf / memset).
    unsafe { CStr::from_ptr(chars.as_ptr()) }.to_string_lossy().into_owned()
}

/// Seek, presentation and sound submission share this lock. Never wait for packets under it.
struct Clock {
    serial: i32,
    shown: Option<i32>,
    audio_track: i32,
    subtitle_track: i32,
    audio_base: Option<f64>,
    /// Frames the output had played when `audio_base` was taken; and the playback speed since then.
    base_heard: u64,
    speed: f64,
    hold: f64,
    wall: Option<Instant>,
    paused: bool,
    /// A live stream ran dry: since when it's held for more to arrive ([`Shared::refill`]), and how often it has been.
    waiting: Option<Instant>,
    waits: u32,
    ended: bool,
    /// The pictures are PQ or HLG (their own tags, not the container's), their tags and HDR peak, for the stats.
    hdr: bool,
    tags: (i32, i32, i32, f32),
}

// One direct player per lane (a Multiview pane; lane 0 is the ordinary single player). Dropping Video requests
// cancellation, but workers may still own Shared. Only the opening thread waits, before even resolving the redirect
// (which can itself contact the provider). Different lanes open at once; the same lane waits for its old player.
static STREAM_ACTIVE: Mutex<[bool; backend::LANES as usize]> = Mutex::new([false; backend::LANES as usize]);
static STREAM_CLOSED: Condvar = Condvar::new();
struct StreamLease { lane: Option<usize> }

impl StreamLease {
    fn acquire(lane: u8, quit: &AtomicBool) -> Option<Self> {
        let lane = usize::from(lane.min(backend::LANES - 1));
        let mut active = STREAM_ACTIVE.lock().unwrap();
        while active[lane] && !quit.load(Ordering::Acquire) {
            active = STREAM_CLOSED.wait_timeout(active, Duration::from_millis(100)).unwrap().0;
        }
        if quit.load(Ordering::Acquire) { return None; }
        active[lane] = true;
        Some(Self { lane: Some(lane) })
    }

    /// Lets go once, so a second release or Drop cannot clear a newer stream that has taken the same lane.
    fn release(&mut self) {
        let Some(lane) = self.lane.take() else { return };
        STREAM_ACTIVE.lock().unwrap()[lane] = false;
        STREAM_CLOSED.notify_all();
    }
}

impl Drop for StreamLease {
    fn drop(&mut self) { self.release(); }
}

struct Shared {
    j: *mut c_void,
    surface: NativeSurface,
    audio: Option<AudioOutput>,
    clock: Mutex<Clock>,
    quit: Arc<AtomicBool>,
    gain: Arc<AtomicU32>,
    error: Mutex<Option<String>>,
    waker: Option<Waker>,
    info: JpInfo,
    tracks: Arc<[Track]>,
    /// Of each subtitle track: its language, and its styles when it is ASS.
    subtitles: Vec<(i32, String, Option<Arc<subs::Script>>)>,
    skips: (Option<[f64; 2]>, Option<[f64; 2]>),
    /// Pictures shown, and pictures dropped for arriving late.
    shown_frames: std::sync::atomic::AtomicU64,
    last_picture: std::sync::atomic::AtomicU64,
    dropped_frames: std::sync::atomic::AtomicU64,
    /// Width over height to show the picture at, when its pixels aren't square (`f32` bits; 0: they are).
    shown_aspect: AtomicU32,
    opened: Instant,
    live: bool,
    // Callback storage outlives the demux thread, which jp_close joins in Shared::drop.
    _cache: Option<Box<crate::disk_cache::DiskCache>>,
    film: Option<Box<crate::film::Film>>,
    place: Place,
    /// Playback memory in MB, shared with the UI owner so a Multiview rebalance reaches this player.
    memory_mb: Arc<AtomicU32>,
    // Release the stream lease only after the cache closes and releases its entry lock.
    _stream: StreamLease,
}

// SAFETY: each decoder has one worker (pictures: the decoding thread). jp_seek synchronizes with them via the C queue
// lock, and jp_behind is atomic.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Drop for Shared {
    fn drop(&mut self) {
        // Last reference, including both workers. The interrupt token lives through jp_close.
        self.quit.store(true, Ordering::Release);
        unsafe { jp_close(self.j) };
    }
}

impl Shared {
    /// Applies a new memory budget in MB to the open film and packet queues without reopening the stream.
    fn set_memory(&self, memory_mb: u32) {
        self.memory_mb.store(memory_mb, Ordering::Relaxed);
        if let Some(f) = &self.film { f.set_limit(backend::film_share(memory_mb)); }
        let (ahead, back, seconds) = if self.film.is_some() {
            let q = backend::queues(memory_mb) as i64;
            (q * 2 / 3, q / 3, 12.0)
        } else {
            let mib = i64::from(memory_mb) << 20;
            (mib / 7 * 3, mib / 7 * 4, 60.0)
        };
        // SAFETY: Shared owns j until Drop, and jp_set_memory takes j's lock before changing the queue limits.
        unsafe { jp_set_memory(self.j, ahead, back, seconds) };
    }

    fn position(&self, c: &Clock) -> f64 {
        if let (Some(a), Some(base)) = (&self.audio, c.audio_base) {
            return base + a.heard_frames().saturating_sub(c.base_heard) as f64 * c.speed / 48_000.0;
        }
        c.hold + c.wall.map_or(0.0, |at| at.elapsed().as_secs_f64() * c.speed)
    }

    fn time(&self) -> f64 { self.position(&self.clock.lock().unwrap()) }

    /// A live stream comes no faster than it plays, so once what was read ahead is used up it stays used up: played as it
    /// comes, every late piece is a gap in the sound. It's held instead, once, till there's some in hand again.
    fn ran_dry(&self, c: &mut Clock, out: &AudioOutput) {
        if !self.live || c.waiting.is_some() || c.paused || c.shown != Some(c.serial) || c.audio_base.is_none() { return; }
        if out.position().queued_frames() > 0 { return; }
        out.pause();
        c.waiting = Some(Instant::now());
        c.waits += 1;
        log(self.opened, &format!("live: ran dry, held for more ({})", c.waits));
        self.wake();
    }

    /// Plays on once there's enough in hand, or it has waited long enough for it.
    fn refill(&self, c: &mut Clock, out: &AudioOutput) {
        let Some(since) = c.waiting else { return };
        if c.paused { return; }
        let (mut bytes, mut read_to, mut fps, mut disk, mut ram) = (0i64, 0.0, 0.0, 0.0, 0i64);
        // SAFETY: the player outlives this call; the out-parameters are plain numbers.
        unsafe { jp_stats(self.j, &mut bytes, &mut read_to, &mut fps, &mut disk, &mut ram) };
        if read_to - self.position(c) < in_hand(c.waits) && since.elapsed() < Duration::from_secs(12) { return; }
        c.waiting = None;
        out.play();
        self.wake();
    }

    fn fail(&self, why: &str) {
        *self.error.lock().unwrap() = Some(why.into());
        self.wake();
    }

    fn wake(&self) {
        if let Some(w) = &self.waker { w(); }
    }
}

/// Seconds of a live stream to have before playing on, the `n`th time it ran dry: more each time it wasn't enough.
fn in_hand(n: u32) -> f64 { (n as f64 * 2.0).clamp(2.0, 6.0) }

/// One UI owner. Dropping it also cancels an open that hasn't published its handle yet.
pub struct Video {
    shared: Arc<Mutex<Option<Arc<Shared>>>>,
    surface: NativeSurface,
    opening_error: Arc<Mutex<Option<String>>>,
    start: f64,
    quit: Arc<AtomicBool>,
    gain: Arc<AtomicU32>,
    /// The requested playback memory in MB, kept before Shared exists too so a rebalance during open lands.
    memory_mb: Arc<AtomicU32>,
    opened_at: Instant,
    /// How much later the subtitles are, and the picture subtitle last made ready.
    how: Mutex<How>,
    last_picture: Mutex<Option<subs::Picture>>,
}

impl Drop for Video {
    fn drop(&mut self) {
        // Where it stopped, for what is kept of the film.
        let _ = self.reading();
        self.quit.store(true, Ordering::Release);
        if let Some(s) = self.shared.lock().unwrap().take() {
            let _clock = s.clock.lock().unwrap();
            if let Some(a) = &s.audio { a.pause(); }
        }
    }
}

extern "C" fn cancelled(token: *mut c_void) -> c_int {
    // SAFETY: start_playing and then Shared retain the Arc until the demuxer has joined.
    unsafe { &*token.cast::<AtomicBool>() }.load(Ordering::Acquire) as c_int
}

impl Video {
    /// Starts opening `url` (a server URL that redirects to the file, or the file) at `start` seconds after `delay`
    /// (a provider that was busy may need a few seconds to let go of the last connection), off the UI thread.
    /// `waker` redraws the app when a picture or a state change lands.
    pub fn open_after(url: String, start: f64, waker: Option<Waker>, prefs: crate::prefs::Prefs, delay: Duration) -> Video {
        Video::open_after_lane(0, url, start, waker, prefs, delay)
    }

    /// As `open_after`, in pane `lane` (0..`backend::LANES`): each lane is its own direct player, so lanes open at once
    /// while a new stream in the same lane waits for the old one to close. Lanes past the last are clamped to it.
    pub fn open_after_lane(lane: u8, url: String, start: f64, waker: Option<Waker>, prefs: crate::prefs::Prefs, delay: Duration) -> Video {
        let lane = lane.min(backend::LANES - 1);
        let surface = NativeSurface::new();
        if let Some(w) = &waker { surface.set_waker(w.clone()); }
        let quit = Arc::new(AtomicBool::new(false));
        // As loud as it was left, from the first sound.
        let gain = Arc::new(AtomicU32::new(prefs.volume.to_bits()));
        let memory_mb = Arc::new(AtomicU32::new(prefs.film_memory(false)));
        let v = Video { gain: gain.clone(), quit: quit.clone(), memory_mb: memory_mb.clone(), shared: Arc::new(Mutex::new(None)), surface: surface.clone(), opening_error: Arc::new(Mutex::new(None)), start, opened_at: Instant::now(), how: Default::default(), last_picture: Default::default() };
        let (slot, failed) = (Arc::downgrade(&v.shared), v.opening_error.clone());
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            if quit.load(Ordering::Relaxed) { return; }
            let opened = start_playing(lane, &url, start, surface, waker.clone(), quit, gain, prefs, memory_mb.clone());
            match opened {
                Ok(shared) => match slot.upgrade() {
                    Some(slot) => {
                        // JASKTV_SPEED=1.5 starts at that speed, for checking speed without the mouse.
                        if let Some(r) = std::env::var("JASKTV_SPEED").ok().and_then(|v| v.parse::<f64>().ok()) {
                            shared.clock.lock().unwrap().speed = r;
                            unsafe { jp_set_speed(shared.j, r) };
                        }
                        *slot.lock().unwrap() = Some(shared.clone());
                        shared.set_memory(memory_mb.load(Ordering::Relaxed));
                    }
                    None => shared.quit.store(true, Ordering::Relaxed),
                },
                Err(e) => { *failed.lock().unwrap() = Some(e); }
            }
            if let Some(w) = waker { w(); }
        });
        v
    }

    fn get(&self) -> Option<Arc<Shared>> { self.shared.lock().unwrap().clone() }

    pub fn surface(&self) -> &NativeSurface { &self.surface }

    /// Why it can't play (FFmpeg couldn't open the file), for falling back to the server's stream.
    pub fn failed(&self) -> Option<String> {
        // push_shared queues a frame. DX12 imports it later, on the renderer thread.
        self.opening_error.lock().unwrap().clone()
            .or_else(|| self.get().and_then(|s| s.error.lock().unwrap().clone()))
            .or_else(|| self.surface.last_error().map(|e| crate::tf!("os.pictureImportFailed", "error" => e)))
    }

    pub fn loading(&self) -> bool {
        self.get().is_none_or(|s| s.clock.lock().unwrap().shown.is_none())
    }

    /// Still no first picture this long after the open started: the open thread is stalled (a
    /// provider that accepts the connection but sends nothing, e.g. while the previous stream's
    /// connection is still dying at a single-connection provider), which `failed()` never reports.
    /// Poll treats a timed-out open as a busy failure so retry/fallback engages instead of an
    /// endless spinner.
    pub fn open_timed_out(&self) -> bool {
        self.loading() && self.opened_at.elapsed() > Duration::from_secs(20)
    }

    pub fn time(&self) -> f64 { self.get().map(|s| s.time()).unwrap_or(self.start) }
    pub fn checkpoint(&self) -> f64 {
        self.get().map(|s| f64::from_bits(s.last_picture.load(Ordering::Relaxed))).unwrap_or(self.start)
    }

    pub fn duration(&self) -> f64 { self.get().map(|s| s.info.duration).unwrap_or(0.0) }
    pub fn ended(&self) -> bool { self.get().is_some_and(|s| s.clock.lock().unwrap().ended) }
    pub fn playing(&self) -> bool { self.get().is_some_and(|s| !s.clock.lock().unwrap().paused) }
    /// "4K HDR" and the like, for the player's badge.
    pub fn badge(&self) -> Option<String> {
        let s = self.get()?;
        let res = match s.info.height.max(s.info.width * 9 / 16) { h if h >= 2000 => "4K", h if h >= 1000 => "FHD", h if h >= 700 => "HD", _ => "SD" };
        let hdr = s.clock.lock().unwrap().hdr;
        Some(if hdr { format!("{res} HDR") } else { res.to_string() })
    }

    pub fn set_playing(&self, play: bool) {
        let Some(s) = self.get() else { return };
        let mut c = s.clock.lock().unwrap();
        if c.paused != play { return; }
        c.paused = !play;
        unsafe { jp_set_paused(s.j, (!play) as c_int) };
        if let Some(a) = &s.audio {
            if play && c.shown == Some(c.serial) && c.waiting.is_none() { a.play(); } else { a.pause(); }
        }
        if c.wall.is_some() || (s.audio.is_none() && c.shown == Some(c.serial)) {
            c.hold = s.position(&c);
            c.wall = play.then(Instant::now);
        }
    }

    pub fn seek(&self, to: f64) { self.reposition(Some(to), None); }

    /// Plays at `speed` (0.5–2), the sound kept at its pitch by FFmpeg's atempo. The clock rebases where it is now;
    /// the sound already queued (a few tens of ms) plays out at the old speed.
    pub fn set_speed(&self, speed: f64) {
        let Some(s) = self.get() else { return };
        let mut c = s.clock.lock().unwrap();
        if c.speed == speed { return; }
        let at = s.position(&c);
        if c.audio_base.is_some() { c.audio_base = Some(at); c.base_heard = s.audio.as_ref().map_or(0, |a| a.heard_frames()); }
        if c.wall.is_some() { c.wall = Some(Instant::now()); }
        c.hold = at;
        c.speed = speed;
        unsafe { jp_set_speed(s.j, speed) };
    }

    /// A raw reading for the stats panel and the seek bar.
    pub fn reading(&self) -> Option<Reading> {
        let s = self.get()?;
        let (mut bytes, mut read_to, mut fps, mut disk_ahead, mut ram_bytes) = (0i64, 0.0, 0.0, 0.0, 0i64);
        unsafe { jp_stats(s.j, &mut bytes, &mut read_to, &mut fps, &mut disk_ahead, &mut ram_bytes) };
        let (mut network, mut cached, mut size) = (-1i64, 0i64, 0i64);
        unsafe { jp_cache_stats(s.j, &mut network, &mut cached, &mut size) };
        // Where playback is, for what is kept of the film when it stops.
        let held = s.film.as_ref().map(|f| { f.mark(s.time(), read_to, s.info.duration); f.stats() });
        if let Some(h) = held { network = h.network as i64; ram_bytes += h.held as i64; }
        Some(Reading { bytes, read_to, fps, shown: s.shown_frames.load(Ordering::Relaxed), dropped: s.dropped_frames.load(Ordering::Relaxed),
            network_bytes: (network >= 0).then_some(network), cached_bytes: cached, cache_size: size, disk_ahead, ram_bytes: Some(ram_bytes), ram_limit: i64::from(s.memory_mb.load(Ordering::Relaxed)) << 20, ahead: held.map_or(0.0, |h| h.ahead), place: s.place })
    }

    /// What is playing: (name, value) rows.
    pub fn facts(&self, fps: f64) -> Vec<(&'static str, String)> {
        let Some(s) = self.get() else { return vec![] };
        let i = &s.info;
        let (hdr, (trc, pri, _mtx, peak), track) = { let c = s.clock.lock().unwrap(); (c.hdr, c.tags, c.audio_track) };
        let mut out = vec![(crate::t!("Resolution"), format!("{}×{}{}", i.width, i.height, if fps > 0.0 { format!(" · {} fps", (fps * 1000.0).round() / 1000.0) } else { String::new() }))];
        out.push((crate::t!("Video"), text(&i.vcodec).to_uppercase()));
        let range = match (trc, pri) { (16, _) => "HDR10 (PQ)", (18, _) => "HLG", (_, 9) => "SDR · BT.2020", _ => "SDR" };
        out.push((crate::t!("Dynamic range"), if hdr && peak > 0.0 { format!("{range} · {peak:.0} nits → SDR") } else { range.to_string() }));
        if let Some(t) = s.tracks.iter().find(|t| t.kind == 1 && t.index == track) { out.push((crate::t!("Audio"), t.label.clone())); }
        if i.bit_rate > 0 { out.push((crate::t!("File bitrate"), format!("{:.1} Mb/s", i.bit_rate as f64 / 1e6))); }
        let mut threads = 0;
        let decoder = match unsafe { jp_decoder(s.j, &mut threads) } {
            1 => "FFmpeg · D3D11VA (GPU)".to_string(),
            2 => "FFmpeg · NVDEC (GPU, copied back)".to_string(),
            4 => "FFmpeg · NVDEC (GPU, no copy to memory)".to_string(),
            3 if threads > 0 => crate::tf!("os.decoderSoftwareThreads", "threads" => threads),
            3 => crate::t!("os.decoderSoftware").to_string(),
            _ => "FFmpeg".to_string(),
        };
        out.push((crate::t!("Decoder"), decoder));

        // SAFETY: av_version_info's string is static.
        let version = unsafe { CStr::from_ptr(jp_ffmpeg_version()) }.to_string_lossy().into_owned();
        out.push(("FFmpeg", match &engine().note { Some(why) => crate::tf!("os.askedDeckard", "version" => version, "why" => why), None => version }));
        out
    }

    pub fn speed(&self) -> f64 { self.get().map(|s| s.clock.lock().unwrap().speed).unwrap_or(1.0) }

    pub fn select_audio(&self, index: i32) { self.reposition(None, Some(index)); }

    fn reposition(&self, target: Option<f64>, track: Option<i32>) {
        let Some(s) = self.get() else { return };
        let mut c = s.clock.lock().unwrap();
        if let Some(index) = track {
            if index == c.audio_track || !s.tracks.iter().any(|t| t.kind == 1 && t.index == index) { return; }
            c.audio_track = index;
        }
        let now = s.position(&c);
        let to = target.unwrap_or(now).max(0.0);
        if let Some(a) = &s.audio { a.pause(); a.flush(); }
        c.audio_base = None;
        c.waiting = None;
        c.wall = None;
        c.hold = to;
        c.ended = false;
        // SAFETY: the handle lives through this call. Direction uses the displayed clock.
        c.serial = unsafe { jp_seek(s.j, to, (to > now) as c_int, c.audio_track) };
    }

    pub fn set_volume(&self, v: f32) {
        // Keep mute/volume changes made before the audio device opens.
        self.gain.store(v.to_bits(), Ordering::Relaxed);
        if let Some(a) = self.get().and_then(|s| s.audio.clone()) { a.set_volume(v); }
    }

    /// Only the chosen pane is heard: a silent pane keeps decoding and its audio clock running, with gain and endpoint
    /// at zero. `volume` is the user's volume, not a boost.
    pub fn set_audible(&self, on: bool, volume: f32) { self.set_volume(if on { volume } else { 0.0 }); }

    pub fn tracks(&self) -> Arc<[Track]> { self.get().map(|s| s.tracks.clone()).unwrap_or_default() }

    pub fn select_subtitle(&self, index: i32) {
        let Some(s) = self.get() else { return };
        if index != -1 && !s.tracks.iter().any(|t| t.index == index && t.kind == 2 && t.readable) { return; }
        let mut c = s.clock.lock().unwrap();
        // SAFETY: shared owns the handle. The demuxer processes the request asynchronously.
        unsafe { jp_select_subtitle(s.j, index) };
        c.subtitle_track = index;
    }

    pub fn subtitle_track(&self) -> i32 {
        self.get().map_or(-1, |s| s.clock.lock().unwrap().subtitle_track)
    }

    /// The subtitles' own time for `at` on the film's clock, while the picture shown is of the place it is at.
    fn subtitles_time(&self, s: &Shared, at: f64) -> Option<(i32, f64)> {
        let c = s.clock.lock().unwrap();
        (c.subtitle_track >= 0 && c.shown == Some(c.serial)).then(|| (c.subtitle_track, crate::subs::asked(at, self.how.lock().unwrap().later_ms)))
    }

    pub fn subtitles(&self, at: f64) -> Subtitles {
        let Some(s) = self.get() else { return Default::default() };
        let Some((track, at)) = self.subtitles_time(&s, at) else { return Default::default() };
        let kept = s.subtitles.iter().find(|k| k.0 == track);
        let mut now = Subtitles { language: kept.map(|k| k.1.clone()).unwrap_or_default(), script: kept.and_then(|k| k.2.clone()), ..Default::default() };
        let mut buffer = vec![0u8; 32 * 1024];
        // SAFETY: C writes whole lines and a NUL within the buffer, under its lock, and says how long they are.
        let length = unsafe { jp_subtitles_at(s.j, at, buffer.as_mut_ptr().cast(), buffer.len() as c_int) }.max(0) as usize;
        for line in String::from_utf8_lossy(&buffer[..length.min(buffer.len())]).lines() {
            let mut f = line.splitn(3, '\t');
            if let (Some(Ok(from)), Some(Ok(to)), Some(event)) = (f.next().map(str::parse), f.next().map(str::parse), f.next()) { now.cues.push(Cue { from, to, event: event.to_string() }); }
        }
        let mut shown = JpPicture::default();
        // SAFETY: C fills in the struct it is given, which is laid out as its own.
        if unsafe { jp_picture_at(s.j, at, &mut shown) } != 0 { now.picture = self.picture(&s, &shown); }
        now
    }

    /// A picture subtitle, made ready once however often it is asked for.
    fn picture(&self, s: &Shared, at: &JpPicture) -> Option<subs::Picture> {
        let mut last = self.last_picture.lock().unwrap();
        if let Some(p) = last.as_ref().filter(|p| p.id == at.id) { return Some(p.clone()); }
        let (wide, tall) = (at.wide.max(1) as f32, at.tall.max(1) as f32);
        let parts = (0..at.count.clamp(0, 4) as usize).filter_map(|i| {
            let (w, h) = (u32::try_from(at.w[i]).ok()?, u32::try_from(at.h[i]).ok()?);
            let mut rgba = vec![0u8; w as usize * h as usize * 4];
            // SAFETY: C writes exactly as many bytes as it is told there are, or none.
            if unsafe { jp_picture_copy(s.j, at.id, i as c_int, rgba.as_mut_ptr(), rgba.len() as i64) } == 0 { return None; }
            Some(([at.x[i] as f32 / wide, at.y[i] as f32 / tall, w as f32 / wide, h as f32 / tall], rune::Pixels::from_rgba(w, h, rgba)))
        }).collect::<Vec<_>>();
        if parts.is_empty() { return None; }
        *last = Some(subs::Picture { id: at.id, parts });
        last.clone()
    }

    /// In how many seconds of the film what is up next changes, so it does so on time.
    pub fn subtitles_change(&self, at: f64) -> Option<f64> {
        let s = self.get()?;
        let (_, at) = self.subtitles_time(&s, at)?;
        // SAFETY: a read under C's own lock.
        let next = unsafe { jp_subtitle_next(s.j, at) };
        (next > at && next.is_finite()).then(|| next - at)
    }

    pub fn audio_track(&self) -> i32 { self.get().map(|s| s.clock.lock().unwrap().audio_track).unwrap_or(-1) }
}

fn read_tracks(j: *mut c_void) -> Vec<Track> {
    // SAFETY: query the count, then fill exactly that many entries before demux starts.
    let count = unsafe { jp_tracks(j, std::ptr::null_mut(), 0) };
    let mut buf: Vec<JpTrack> = vec![unsafe { std::mem::zeroed() }; count as usize];
    unsafe { jp_tracks(j, buf.as_mut_ptr(), count) };
    buf.iter().map(|t| {
        let (lang, title, codec) = (text(&t.lang), text(&t.title), text(&t.codec));
        let channels = if t.kind == 1 { Some(i64::from(t.channels)) } else { None };
        let label = subs::track_label(t.kind, t.index, &lang, &title, &codec, channels, t.is_default != 0, t.forced != 0);
        if t.kind == 2 {
            return Track { index: t.index, kind: 2, label, readable: t.subtitle != 0, picture: t.subtitle == 2,
                english: english(&lang), original: t.original != 0, forced: t.forced != 0 };
        }
        Track { index: t.index, kind: t.kind, label, readable: true, picture: false, english: english(&lang),
            original: t.original != 0, forced: t.forced != 0 }
    }).collect()
}

fn english(code: &str) -> bool { subs::language_name(code) == Some("English") }

/// Of every subtitle track: its language and, for ASS, its styles. Before the engine starts.
fn read_heads(j: *mut c_void) -> Vec<(i32, String, Option<Arc<subs::Script>>)> {
    // SAFETY: as in `read_tracks`; the head is copied into a buffer of the size C says it has.
    let count = unsafe { jp_tracks(j, std::ptr::null_mut(), 0) };
    let mut tracks: Vec<JpTrack> = vec![unsafe { std::mem::zeroed() }; count as usize];
    unsafe { jp_tracks(j, tracks.as_mut_ptr(), count) };
    tracks.iter().filter(|t| t.kind == 2).map(|t| {
        let size = unsafe { jp_subtitle_head(j, t.index, std::ptr::null_mut(), 0) };
        let head = (size > 0 && size < 4 << 20).then(|| {
            let mut head = vec![0u8; size as usize + 1];
            unsafe { jp_subtitle_head(j, t.index, head.as_mut_ptr().cast(), head.len() as c_int) };
            head.truncate(size as usize);
            Arc::new(subs::Script::of(&String::from_utf8_lossy(&head)))
        });
        (t.index, text(&t.lang), head)
    }).collect()
}

/// A D3D11 device on Rune's GPU, safe to use from the decoder's and our threads at once.
fn device() -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    // Rune names its GPU once its first window is up; a file opened at launch waits for that, up to 5 s.
    let mut luid = adapter_luid();
    #[cfg(test)]
    if luid.is_none() {
        // No window in a test: the first GPU.
        // SAFETY: plain DXGI calls with owned out-parameters.
        luid = unsafe { CreateDXGIFactory1::<IDXGIFactory4>().and_then(|f| f.EnumAdapters(0)).and_then(|a| a.GetDesc()) }.ok()
            .map(|d| (d.AdapterLuid.HighPart, d.AdapterLuid.LowPart));
    }
    for _ in 0..100 { if luid.is_some() { break; } std::thread::sleep(Duration::from_millis(50)); luid = adapter_luid(); }
    let (high, low) = luid.ok_or(crate::t!("the GPU isn't ready yet"))?;
    // SAFETY: plain DXGI/D3D11 creation calls with owned out-parameters.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1().map_err(|e| e.message())?;
        let adapter: IDXGIAdapter = factory.EnumAdapterByLuid(LUID { LowPart: low, HighPart: high }).map_err(|e| e.message())?;
        let (mut device, mut context) = (None, None);
        D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context)).map_err(|e| e.message())?;
        let (device, context) = (device.ok_or(crate::t!("no device"))?, context.ok_or(crate::t!("no context"))?);
        let mt: ID3D11Multithread = context.cast().map_err(|e| e.message())?;
        let _ = mt.SetMultithreadProtected(true);
        Ok((device, context))
    }
}

/// `JASKTV_PLAYLOG=1`: when each step of opening a file finished, in ms.
fn log(t0: Instant, what: &str) {
    if playlog() { eprintln!("jasktv play {:6} ms  {what}", t0.elapsed().as_millis()); }
}

fn playlog() -> bool {
    // The environment does not change during a run; avoid an OS environment lookup per frame.
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("JASKTV_PLAYLOG").is_some())
}

/// A frame copy/import at or over this is printed under `JASKTV_PLAYLOG`; shorter
/// ones only feed the aggregate counters (see `FillStat` and the `present` summary).
const COPY_LOG_MIN: Duration = Duration::from_millis(4);

fn slow_copy(elapsed: Duration) -> bool {
    elapsed >= COPY_LOG_MIN
}

fn start_playing(lane: u8, url: &str, start: f64, surface: NativeSurface, waker: Option<Waker>, quit: Arc<AtomicBool>, gain: Arc<AtomicU32>, prefs: crate::prefs::Prefs, memory_mb: Arc<AtomicU32>) -> Result<Arc<Shared>, String> {
    let t0 = Instant::now();
    let stream = StreamLease::acquire(lane, &quit).ok_or("closed")?;
    // The previous backend has closed. That the provider may count it for minutes yet is no reason to wait: it often lets the
    // next one in all the same, and one it refuses is asked for again.
    log(t0, "acquired provider connection");
    // Cache only finite movie/episode streams; live and HLS retain their normal demux path.
    let media_key = backend::media_key(url);
    let vod = media_key.is_some_and(|key| ["movie%7C", "ep%7C", "tor%3A"].iter().any(|kind| key.starts_with(kind)));
    let live = media_key.is_some_and(|key| key.starts_with("live%7C"));
    // What was kept of it is enough to start on, and leads to the rest by itself, so nothing waits for the provider.
    let kept = !prefs.disk_cache && backend::kept(url);
    let (resolved, place) = if kept { (url.to_string(), Place::Internet) } else { backend::find(url)? };
    let path = resolved.split('?').next().unwrap_or("").to_ascii_lowercase();
    // The disk cache is off unless asked for, and never for your own server's files (own:): a copy buys nothing there.
    let cacheable = prefs.disk_cache && vod && resolved.starts_with("http") && !path.ends_with(".m3u8");
    let mut cache = if cacheable {
        std::env::var_os("APPDATA").map(std::path::PathBuf::from)
            .and_then(|dir| crate::disk_cache::DiskCache::open(dir.join("jaskTV").join("video-cache"), media_key.unwrap_or(&resolved)))
    } else { None };
    let memory = memory_mb.load(Ordering::Relaxed);
    let mut film = if cache.is_none() { backend::film(url, &resolved, place, memory, Duration::ZERO).map(Box::new) } else { None };
    let url = resolved;
    if quit.load(Ordering::Acquire) { return Err("closed".into()); }
    log(t0, "found the file");
    let (device, context) = device()?;
    log(t0, "made the D3D11 device");
    let raw_device = device.as_raw();
    // SAFETY: `device` is live for this call; the bridge AddRefs what it keeps.
    let bridge = D3d11FrameBridge::new(unsafe { RuneDevice::from_raw_borrowed(&raw_device) }.ok_or(crate::t!("no D3D11 device"))?)?;
    let c_url = CString::new(url).map_err(|_| crate::t!("bad URL").to_string())?;
    let mut info = JpInfo::default();
    let mut err = [0 as c_char; 256];
    // SAFETY: valid pointers for the call; FFmpeg takes its own reference to the device.
    let mut open = |film: Option<&crate::film::Film>| unsafe {
        if let Some(hooks) = film.map(crate::film::hooks).or_else(|| cache.as_mut().map(|c| c.hooks())) {
            jp_open_cached(c_url.as_ptr(), start, device.as_raw(), cancelled, Arc::as_ptr(&quit).cast_mut().cast(), &mut info, err.as_mut_ptr(), 256, &hooks)
        } else {
            jp_open(c_url.as_ptr(), start, device.as_raw(), cancelled, Arc::as_ptr(&quit).cast_mut().cast(), &mut info, err.as_mut_ptr(), 256)
        }
    };
    let mut j = open(film.as_deref());
    if j.is_null() && film.as_ref().is_some_and(|f| f.head().is_err()) {
        // A server that can't give parts of a file: FFmpeg reads it from end to end.
        film = None;
        j = open(None);
    }
    if j.is_null() { return Err(film.as_ref().and_then(|f| f.said()).unwrap_or_else(|| text(&err))); }
    let mib = i64::from(memory) << 20;
    // The film itself is in memory, or the packets read from it are, 3 parts ahead to 4 behind.
    unsafe {
        if film.is_some() { let q = backend::queues(memory) as i64; jp_set_memory(j, q * 2 / 3, q / 3, 12.0) } else { jp_set_memory(j, mib / 7 * 3, mib / 7 * 4, 60.0) }
    }
    log(t0, "FFmpeg opened it");
    if live { unsafe { jp_set_tap_enabled(j, 0); jp_watch_black(j); jp_set_live(j) }; }
    // Choose before starting the demuxer so the first packets already match, without another seek.
    let tracks = read_tracks(j);
    let mut chapters = Vec::new();
    for index in 0..512 {
        let (mut start, mut end, mut title) = (0.0, 0.0, [0 as c_char; 256]);
        if unsafe { jp_chapter(j, index, &mut start, &mut end, title.as_mut_ptr(), 256) } == 0 { break; }
        chapters.push((start, end, text(&title)));
    }
    let skips = jasktv_core::chapter_skips(info.duration, chapters);
    let audio_tracks = tracks.iter().filter(|t| t.kind == 1);
    let preferred = match prefs.audio_language {
        1 => audio_tracks.clone().find(|t| t.english),
        2 => audio_tracks.clone().find(|t| t.original).or_else(|| audio_tracks.clone().next()),
        _ => None,
    };
    if let Some(track) = preferred { info.audio_stream = track.index; }
    let english_audio = tracks.iter().any(|t| t.index == info.audio_stream && t.english);
    let subtitle_track = backend::first_subtitles(&tracks, prefs.subtitles, english_audio);
    unsafe { jp_select_subtitle(j, subtitle_track) };
    let audio = (info.audio_stream >= 0).then(|| AudioOutput::open(AudioOutputSpec::new(SampleFormat::F32, 48_000, 2)
        .buffer_duration(Duration::from_millis(400)).app_name("zedTV"))).and_then(Result::ok);
    if let Some(a) = &audio { a.pause(); }
    let shared = Arc::new(Shared {
        live, _stream: stream, _cache: cache, film, place, memory_mb, j, surface, audio, quit, gain, opened: t0, tracks: tracks.into(), subtitles: read_heads(j), skips, shown_frames: Default::default(), last_picture: std::sync::atomic::AtomicU64::new(start.to_bits()), dropped_frames: Default::default(), shown_aspect: AtomicU32::new(0),
        error: Mutex::new(None), waker,
        clock: Mutex::new(Clock { serial: 0, shown: None, audio_track: info.audio_stream, subtitle_track,
            audio_base: None, base_heard: 0, speed: 1.0, hold: start, wall: None, paused: false, waiting: None, waits: 0, ended: false, hdr: false, tags: (2, 2, 2, 0.0) }), info,
    });
    if shared.quit.load(Ordering::Acquire) { return Err("closed".into()); }
    if shared.info.audio_stream >= 0 && shared.audio.is_none() { return Err(crate::t!("audio output unavailable").into()); }
    match unsafe { jp_start(j, shared.info.audio_stream) } {
        -1 => return Err(crate::t!("couldn't open the audio decoder").into()),
        0 => return Err(crate::t!("couldn't start demuxer").into()),
        _ => {}
    }
    let (sv, sa) = (shared.clone(), shared.clone());
    std::thread::Builder::new().name("jasktv-video".into()).spawn(move || video_loop(&sv, bridge, context, device))
        .map_err(|e| e.to_string())?;
    std::thread::Builder::new().name("jasktv-audio".into()).spawn(move || audio_loop(&sa))
        .map_err(|e| { shared.quit.store(true, Ordering::Release); e.to_string() })?;
    Ok(shared)
}

/// Rune's colour description of a picture from FFmpeg's tags. Untagged pictures are read as SDR: BT.601 below 720
/// lines, else BT.709.
fn color(transfer: i32, primaries: i32, matrix: i32, height: i32) -> ColorInfo {
    // AVCOL_TRC_SMPTE2084 16, ARIB_STD_B67 18; AVCOL_PRI_BT2020 9; AVCOL_SPC_BT2020_NCL 9 / CL 10; BT470BG 5, SMPTE170M 6.
    let transfer = match transfer { 16 => Transfer::Pq, 18 => Transfer::Hlg, _ => Transfer::Srgb };
    let matrix = match matrix { 9 | 10 => Matrix::Bt2020, 5 | 6 => Matrix::Bt601, 1 => Matrix::Bt709, _ if height < 720 => Matrix::Bt601, _ => Matrix::Bt709 };
    let gamut = if primaries == 9 || matches!(transfer, Transfer::Pq | Transfer::Hlg) { rune::image::ColorGamut::Bt2020 } else { rune::image::ColorGamut::Srgb };
    ColorInfo { matrix, transfer, gamut }
}

/// Timing counters for one `Planes::fill` origin (decode thread vs presenting thread).
#[derive(Default)]
struct FillStat {
    calls: std::sync::atomic::AtomicU64,
    total_us: std::sync::atomic::AtomicU64,
    max_us: std::sync::atomic::AtomicU64,
}

impl FillStat {
    fn note(&self, elapsed: Duration) {
        let us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.total_us.fetch_add(us, Ordering::Relaxed);
        let mut cur = self.max_us.load(Ordering::Relaxed);
        while us > cur {
            match self.max_us.compare_exchange_weak(cur, us, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }
}

/// Plane buffers Rune hands back once it has uploaded a picture, so a 4K picture (24 MB at 16 bits) isn't a fresh
/// allocation each time.
#[derive(Default)]
struct Planes {
    pool: Mutex<Vec<[Vec<u8>; 2]>>,
    /// Fills on the decode thread (the picture is not due yet): off the presenting path.
    decode: FillStat,
    /// Fills on the presenting thread (picture already due): charged to lateness.
    present: FillStat,
}

impl PlaneRecycler for Planes {
    fn recycle(&self, planes: [Vec<u8>; 2]) {
        let mut free = self.pool.lock().unwrap();
        if free.len() < 6 { free.push(planes); }
    }
}

impl Planes {
    /// Writes a kind-1 picture into tight planes of `width`×`height` (even). None if FFmpeg couldn't.
    fn fill(&self, v: &JpVideo, width: u32, height: u32, on_present_thread: bool) -> Option<[Vec<u8>; 2]> {
        let bpc = if v.wide != 0 { 2 } else { 1 };
        let sizes = [width as usize * height as usize * bpc, width as usize * (height as usize / 2) * bpc];
        let mut planes = self.pool.lock().unwrap().pop().unwrap_or_default();
        for (plane, size) in planes.iter_mut().zip(sizes) {
            plane.clear();
            plane.reserve_exact(size);
        }
        // SAFETY: both planes have room for the sizes jp_copy_planes writes; it writes every byte or fails.
        let started = Instant::now();
        let ok = unsafe { jp_copy_planes(v.frame, planes[0].as_mut_ptr(), planes[1].as_mut_ptr(), width as c_int, height as c_int, v.wide) } == 0;
        let elapsed = started.elapsed();
        let stat = if on_present_thread { &self.present } else { &self.decode };
        stat.note(elapsed);
        if slow_copy(elapsed) && playlog() {
            eprintln!("jasktv planes fill {} {:.1} ms {}x{} bytes={}",
                if on_present_thread { "present" } else { "decode" }, elapsed.as_secs_f64() * 1000.0,
                width, height, sizes[0] + sizes[1]);
        }
        if !ok { self.recycle(planes); return None; }
        for (plane, size) in planes.iter_mut().zip(sizes) { unsafe { plane.set_len(size) }; }
        Some(planes)
    }
}

enum Picture { Shared(SharedTexture), Bytes(ByteFrame) }

/// Pictures decoded ahead of the one waiting for its time. One wasn't enough: a 4K 12-bit picture can take longer
/// to decode than its 42 ms slot, and the next one was late. With three, in a test of the 12-bit sample at 1.25x,
/// the latest picture went from 50 to 20 ms late and none was dropped (3 of 432 before).
const AHEAD: usize = 3;

/// What the decoding thread hands the presenting one, in order.
enum Item {
    /// A picture, with its planes already written out when it is a picture in memory.
    Picture(JpVideo, Option<[Vec<u8>; 2]>),
    /// No more pictures for this seek.
    End(c_int),
    /// The decoder failed during this seek.
    Error(c_int),
}

// SAFETY: a picture's FFmpeg frame is reference counted, and freeing it is safe on any thread.
unsafe impl Send for Item {}

#[derive(Default)]
struct Ahead { items: Mutex<std::collections::VecDeque<Item>>, moved: Condvar, stop: AtomicBool }

impl Ahead {
    fn stopped(&self, s: &Shared) -> bool { self.stop.load(Ordering::Acquire) || s.quit.load(Ordering::Relaxed) }
}

/// Stops the decoding thread however the presenting one leaves.
struct StopOnDrop<'a>(&'a Ahead);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) { self.0.stop.store(true, Ordering::Release); self.0.moved.notify_all(); }
}

fn video_loop(s: &Shared, bridge: D3d11FrameBridge, context: ID3D11DeviceContext, _device: ID3D11Device) {
    let planes = Arc::new(Planes::default());
    let ahead = Ahead::default();
    std::thread::scope(|scope| {
        let stop = StopOnDrop(&ahead);
        let decoder = std::thread::Builder::new().name("jasktv-decode".into()).spawn_scoped(scope, || decode_loop(s, &ahead, &planes));
        if decoder.is_err() { s.fail(crate::t!("couldn't start the picture decoder")); return; }
        present(s, &ahead, &planes, bridge, context);
        drop(stop);
    });
    if playlog() {
        for (label, stat) in [("decode", &planes.decode), ("present", &planes.present)] {
            let calls = stat.calls.load(Ordering::Relaxed);
            if calls > 0 {
                eprintln!("jasktv planes fill totals {label} calls={calls} avg={:.1} ms max={:.1} ms",
                    stat.total_us.load(Ordering::Relaxed) as f64 / calls as f64 / 1000.0,
                    stat.max_us.load(Ordering::Relaxed) as f64 / 1000.0);
            }
        }
    }
    for item in ahead.items.into_inner().unwrap() {
        if let Item::Picture(v, _) = item { unsafe { jp_release_video(v.frame) } }
    }
}

/// Decodes up to AHEAD pictures ahead and writes out the ones in memory, so neither waits on the presenting thread.
fn decode_loop(s: &Shared, ahead: &Ahead, planes: &Planes) {
    // The seek whose end (or failure) was already passed on: the decoder keeps saying so until the next seek.
    let (mut ended, mut failed) = (None, None);
    while !ahead.stopped(s) {
        {
            let mut q = ahead.items.lock().unwrap();
            while q.len() >= AHEAD && !ahead.stopped(s) { q = ahead.moved.wait_timeout(q, Duration::from_millis(20)).unwrap().0; }
        }
        if ahead.stopped(s) { break; }
        let mut v: JpVideo = unsafe { std::mem::zeroed() };
        // SAFETY: the player outlives this thread, which is the only one decoding pictures.
        let item = match unsafe { jp_next_video(s.j, &mut v, 20) } {
            1 => {
                let mut prepared = None;
                if v.kind == 1 {
                    // Not one that will be dropped as late anyway.
                    let late = { let c = s.clock.lock().unwrap(); v.serial != c.serial || (c.shown == Some(v.serial) && !c.paused && v.pts - s.position(&c) < -0.06) };
                    if !late {
                        prepared = planes.fill(&v, (v.width as u32) & !1, (v.height as u32) & !1, false);
                        // The decoder can have its picture back now.
                        if prepared.is_some() { unsafe { jp_release_video(v.frame) }; v.frame = std::ptr::null_mut(); }
                    }
                }
                Item::Picture(v, prepared)
            }
            -1 if ended == Some(v.serial) => { std::thread::sleep(Duration::from_millis(20)); continue; }
            -1 => { ended = Some(v.serial); Item::End(v.serial) }
            -2 if failed == Some(v.serial) => { std::thread::sleep(Duration::from_millis(20)); continue; }
            -2 => { failed = Some(v.serial); Item::Error(v.serial) }
            _ => continue,
        };
        ahead.items.lock().unwrap().push_back(item);
        ahead.moved.notify_all();
    }
}

/// The shape to show a picture at when its pixels aren't square; `None` when its own size already is that shape.
fn shown_aspect(width: u32, height: u32, pixel_ratio: f32) -> Option<f32> {
    (height > 0 && pixel_ratio.is_finite() && pixel_ratio > 0.0 && (pixel_ratio - 1.0).abs() > 0.002)
        .then(|| width as f32 * pixel_ratio / height as f32)
}

/// Shows each decoded picture at its time, dropping late ones.
fn present(s: &Shared, ahead: &Ahead, planes: &Arc<Planes>, mut bridge: D3d11FrameBridge, context: ID3D11DeviceContext) {
    let raw_context = context.as_raw();
    // SAFETY: `context` outlives this loop.
    let Some(rune_context) = (unsafe { RuneContext::from_raw_borrowed(&raw_context) }) else { s.fail(crate::t!("no D3D11 context")); return };
    let mut said = None;
    // The picture waiting for its time, with its planes when it is a picture in memory.
    let mut pending: Option<(JpVideo, Option<[Vec<u8>; 2]>)> = None;
    // Decoder surfaces just copied into Rune's texture, freed two pictures later. FFmpeg hands the decoder the surface
    // freed last, and decoding into one the GPU is still copying from makes D3D11VA wait and retry (E_PENDING).
    let mut copied = std::collections::VecDeque::with_capacity(3);
    let mut id = 0u64;
    // Late pictures dropped in a row; from two, the decoder skips the pictures nothing refers to until one is on time.
    let (mut late_run, mut behind) = (0u32, false);
    // Hardware-path hand-off timing, to compare against the memory-frame fills in `Planes`.
    let (mut hw_calls, mut hw_total_us, mut hw_max_us) = (0u64, 0u64, 0u64);
    let release = |v: JpVideo| unsafe { jp_release_video(v.frame) };
    while !s.quit.load(Ordering::Relaxed) {
        if pending.is_none() {
            let item = {
                let mut q = ahead.items.lock().unwrap();
                if q.is_empty() { q = ahead.moved.wait_timeout(q, Duration::from_millis(20)).unwrap().0; }
                let item = q.pop_front();
                if item.is_some() { ahead.moved.notify_all(); }
                item
            };
            match item {
                None => continue,
                Some(Item::Picture(v, p)) => pending = Some((v, p)),
                Some(Item::End(serial)) => {
                    let mut c = s.clock.lock().unwrap();
                    if c.serial == serial && !c.ended {
                        if c.shown != Some(c.serial) { drop(c); s.fail(crate::t!("no picture after seeking")); break; }
                        c.ended = true;
                        drop(c);
                        s.wake();
                    }
                    continue;
                }
                Some(Item::Error(serial)) => {
                    if serial != s.clock.lock().unwrap().serial { continue; }
                    // SAFETY: a plain read of a live player's flag.
                    s.fail(if unsafe { jp_read_failed(s.j) } != 0 { crate::t!("the connection was lost") } else { crate::t!("the picture couldn't be decoded") });
                    break;
                }
            }
        }
        let (v, mut prepared) = pending.take().unwrap();
        let c = s.clock.lock().unwrap();
        if v.serial != c.serial { release(v); if let Some(p) = prepared.take() { planes.recycle(p); } continue; }
        let first = c.shown != Some(v.serial);
        if !first {
            let delay = v.pts - s.position(&c);
            if c.paused || delay > 0.003 {
                let wait = if c.paused { 0.02 } else { delay.min(0.02) };
                drop(c);
                pending = Some((v, prepared));
                std::thread::sleep(Duration::from_secs_f64(wait));
                continue;
            }
            if delay < -0.06 {
                if playlog() {
                    eprintln!("jasktv present drop late kind={} delay={:.1} ms prepared={}", v.kind, delay * 1000.0, prepared.is_some());
                }
                s.dropped_frames.fetch_add(1, Ordering::Relaxed);
                release(v);
                if let Some(p) = prepared.take() { planes.recycle(p); }
                late_run += 1;
                if late_run >= 2 && !behind { behind = true; unsafe { jp_behind(s.j, 1) }; }
                continue;
            }
            if delay > -0.02 {
                late_run = 0;
                if behind { behind = false; unsafe { jp_behind(s.j, 0) }; }
            }
        } else {
            // A seek: the decoder is back to every picture.
            late_run = 0;
            behind = false;
        }
        drop(c);
        let (width, height) = ((v.width as u32) & !1, (v.height as u32) & !1);
        let (pts, serial) = (v.pts, v.serial);
        let aspect = shown_aspect(width, height, v.pixel_ratio).map_or(0, f32::to_bits);
        if s.shown_aspect.swap(aspect, Ordering::Relaxed) != aspect { s.wake(); }
        // The colour tags live on the pictures: many files leave the container's empty (an HDR10 MKV said
        // "unspecified" there, and showed its raw PQ signal as SDR, grey and flat).
        let color = color(v.transfer, v.primaries, v.matrix, v.height);
        let (full, peak) = (v.full_range != 0, v.peak_nits);
        let frame = if v.kind == 0 {
            // The cloned AVFrame owns this texture through the GPU copy.
            let tex = unsafe { RuneTexture::from_raw_borrowed(&v.texture) };
            let started = Instant::now();
            let imported = tex.map(|tex| bridge.import_slice_rect(rune_context, tex, v.slice as u32, [0, 0, width, height]).map(Picture::Shared));
            let elapsed = started.elapsed();
            hw_calls += 1;
            hw_total_us = hw_total_us.saturating_add(u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX));
            hw_max_us = hw_max_us.max(u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX));
            if slow_copy(elapsed) && playlog() {
                eprintln!("jasktv hw import {:.1} ms {}x{}", elapsed.as_secs_f64() * 1000.0, width, height);
            }
            imported
        } else {
            // 12-bit arrives as 16-bit samples in the high bits, the same layout and values as P010, so Rune's
            // P010 path shows it exactly.
            let format = match (v.wide != 0, full) { (true, true) => Format::P010Full, (true, false) => Format::P010Video, (false, true) => Format::Nv12Full, (false, false) => Format::Nv12Video };
            let p = prepared.take().or_else(|| planes.fill(&v, width, height, true));
            Some(p.map(|p| Picture::Bytes(ByteFrame::new(width, height, format, color, p))).ok_or_else(|| crate::t!("couldn't copy the decoded picture").to_string()))
        };
        if said != Some((color, full)) {
            said = Some((color, full));
            { let mut c = s.clock.lock().unwrap(); c.hdr = matches!(color.transfer, Transfer::Pq | Transfer::Hlg); c.tags = (v.transfer, v.primaries, v.matrix, peak); }
            log(s.opened, &format!("colour: trc {} pri {} mtx {} full {full} peak {peak} -> {color:?}", v.transfer, v.primaries, v.matrix));
        }
        if v.kind == 0 {
            copied.push_back(v.frame);
            if copied.len() > 2 { unsafe { jp_release_video(copied.pop_front().unwrap()) } }
        } else { release(v); }
        if s.clock.lock().unwrap().serial != serial || s.quit.load(Ordering::Acquire) { continue; }
        let frame = match frame {
            Some(Ok(frame)) => frame,
            Some(Err(e)) => { s.fail(&crate::tf!("os.pictureHandoffFailed", "error" => e)); break; }
            None => { s.fail(crate::t!("missing decoder texture")); break; }
        };
        id += 1;
        s.shown_frames.fetch_add(1, Ordering::Relaxed);
        // Never hand a picture to Rune while holding the clock: the UI reads the clock every frame, and a hand-off
        // that waits on the UI thread would stop both (the player and the whole window froze).
        let pushed = match frame {
            Picture::Shared(frame) => s.surface.push_shared({ let f = frame.with_color(color).with_full_range(full); if peak > 0.0 { f.with_hdr_peak_nits(peak) } else { f } }, id),
            // HDR pictures reuse their planes too (rune-bytes-recycler-peak.patch): fresh 25 MB planes for each 4K
            // picture cost about 10 ms of page faults on their own.
            Picture::Bytes(frame) if peak > 0.0 => s.surface.push_bytes_with_recycler_and_peak_nits(frame, id, planes.clone(), peak),
            Picture::Bytes(frame) => s.surface.push_bytes_with_recycler(frame, id, planes.clone()),
        };
        if pushed.is_err() {
            s.fail(crate::t!("couldn't show the picture"));
            break;
        }
        s.last_picture.store(pts.to_bits(), Ordering::Relaxed);
        if first {
            {
                let mut c = s.clock.lock().unwrap();
                if c.serial != serial { continue; }
                c.shown = Some(serial);
                c.hold = pts;
                if s.audio.is_none() && !c.paused { c.wall = Some(Instant::now()); }
            }
            log(s.opened, &format!("picture shown (seek {serial}, {pts:.2} s)"));
            s.wake();
        }
    }
    if playlog() && hw_calls > 0 {
        eprintln!("jasktv hw import totals calls={hw_calls} avg={:.1} ms max={:.1} ms",
            hw_total_us as f64 / hw_calls as f64 / 1000.0, hw_max_us as f64 / 1000.0);
    }
    if let Some((v, p)) = pending { release(v); if let Some(p) = p { planes.recycle(p); } }
    for frame in copied { unsafe { jp_release_video(frame) } }
}

fn audio_loop(s: &Shared) {
    let Some(out) = &s.audio else { return };
    // Where the next sound should be, of a live stream: it can jump, over what was missed or as its source starts anew.
    let mut next: Option<(i32, f64)> = None;
    while !s.quit.load(Ordering::Acquire) {
        let (mut data, mut pts, mut serial) = (std::ptr::null::<f32>(), 0.0, 0);
        // SAFETY: the player outlives this thread. Only this worker touches the sample buffer.
        let n = unsafe { jp_next_audio(s.j, &mut data, &mut pts, &mut serial, 20) };
        if n == -2 {
            if serial != s.clock.lock().unwrap().serial { continue; }
            s.fail(crate::t!("couldn't decode audio"));
            return;
        }
        if s.live && n <= 0 {
            let mut c = s.clock.lock().unwrap();
            if n == 0 { s.ran_dry(&mut c, out); s.refill(&mut c, out); } else if c.waiting.take().is_some() && !c.paused { out.play(); }
        }
        if n == -1 {
            // Continue on the wall clock when the sound ends before the picture.
            let mut c = s.clock.lock().unwrap();
            if serial == c.serial && c.shown == Some(serial) && !c.paused && c.wall.is_none()
                && out.position().queued_frames() == 0 && out.accepted_frames() == out.heard_frames() {
                c.hold = s.position(&c);
                c.audio_base = None;
                c.wall = Some(Instant::now());
            }
            drop(c);
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        if n <= 0 { continue; }
        if s.live {
            if next.is_some_and(|(of, at)| of == serial && (pts - at).abs() > 1.0) {
                // The clock goes by the sound heard: what's left of it plays out, then the clock goes along.
                while !s.quit.load(Ordering::Acquire) {
                    let mut c = s.clock.lock().unwrap();
                    if c.serial != serial { break; }
                    if out.position().queued_frames() == 0 && out.accepted_frames() == out.heard_frames() {
                        (c.audio_base, c.hold) = (None, pts);
                        break;
                    }
                    s.refill(&mut c, out);
                    drop(c);
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            next = Some((serial, pts + n as f64 * s.clock.lock().unwrap().speed / 48_000.0));
        }
        let samples = unsafe { std::slice::from_raw_parts_mut(data.cast_mut(), n as usize * 2) };
        // Boost above 100% can't go through the endpoint volume (clamped 0..1 in Rune), so scale
        // the samples themselves once per buffer; the endpoint then sits at min(gain, 1) below.
        let boost = f32::from_bits(s.gain.load(Ordering::Relaxed)).max(1.0);
        if boost > 1.0 {
            for x in samples.iter_mut() { *x *= boost; }
        }
        let mut done = 0usize;
        while done < n as usize && !s.quit.load(Ordering::Acquire) {
            let mut c = s.clock.lock().unwrap();
            if c.serial != serial || s.quit.load(Ordering::Acquire) { break; }
            s.refill(&mut c, out);
            if c.shown == Some(serial) {
                // Discard only sound preceding the actual landing picture, never the requested time.
                if c.audio_base.is_none() {
                    done = ((c.hold - pts) * 48_000.0 / c.speed).round().max(0.0) as usize;
                    if done >= n as usize { break; }
                    out.set_volume(f32::from_bits(s.gain.load(Ordering::Relaxed)).min(1.0));
                    c.audio_base = Some(pts + done as f64 * c.speed / 48_000.0);
                    c.base_heard = out.heard_frames();
                }
                match out.push_f32(&samples[done * 2..]) {
                    Ok(k) if k > 0 => {
                        done += k;
                        if !c.paused && c.waiting.is_none() && !out.is_playing() { out.play(); }
                        continue;
                    }
                    Ok(_) | Err(rune::AudioPushError::Full) => {}
                    Err(_) => { drop(c); s.fail(crate::t!("audio output failed")); return; }
                }
            }
            drop(c);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// How many of the `max` requested samples an engine tap read actually wrote.
fn tap_count(written: i64, max: usize) -> usize {
    if written <= 0 { 0 } else { (written as usize).min(max) }
}

/// Copies up to `max` tap samples from the engine into a fresh vector, without
/// zero-filling the tail the engine does not write: it returns how many it wrote
/// (at most `max`), and only those are initialized. No backend, no allocation.
fn tap_collect(shared: Option<Arc<Shared>>, from: u64, max: usize,
               read: unsafe fn(*mut c_void, i64, *mut i16, i64) -> i64, kind: &'static str) -> Vec<i16> {
    let Some(s) = shared else { return Vec::new() };
    if max == 0 { return Vec::new(); }
    let started = Instant::now();
    let mut out: Vec<i16> = Vec::with_capacity(max);
    let spare: *mut i16 = out.spare_capacity_mut().as_mut_ptr().cast();
    // SAFETY: `spare` addresses `max` uninitialized i16 slots; the engine writes at
    // most `max` initialized samples there and returns the count it wrote.
    let written = unsafe { read(s.j, from as i64, spare, max as i64) };
    let n = tap_count(written, max);
    // SAFETY: the engine initialized the first `n` slots.
    unsafe { out.set_len(n); }
    let elapsed = started.elapsed();
    if slow_copy(elapsed) && playlog() {
        eprintln!("jasktv tap {kind} read {:.1} ms n={n} max={max}", elapsed.as_secs_f64() * 1000.0);
    }
    out
}

impl Backend for Video {
    fn surface(&self) -> &NativeSurface { Video::surface(self) }
    fn shown_aspect(&self) -> Option<f32> {
        self.get().map(|s| f32::from_bits(s.shown_aspect.load(Ordering::Relaxed))).filter(|a| *a > 0.0)
    }
    fn failed(&self) -> Option<String> { Video::failed(self) }
    fn loading(&self) -> bool { Video::loading(self) }
    fn open_timed_out(&self) -> bool { Video::open_timed_out(self) }
    fn held(&self) -> Option<(f64, f64)> {
        let s = self.get().filter(|s| s.live)?;
        let (mut from, mut to) = (0.0, 0.0);
        // SAFETY: the player outlives the call, which fills in two numbers.
        (unsafe { jp_held(s.j, &mut from, &mut to) } != 0).then_some((from, to))
    }
    fn stalled(&self) -> bool {
        let Some(s) = self.get() else { return false };
        // A film stands still by itself on the last picture there was.
        if s.film.as_ref().and_then(|f| f.line()).is_some_and(|l| l.dry) {
            let (mut bytes, mut read_to, mut fps, mut disk, mut ram) = (0i64, 0.0, 0.0, 0.0, 0i64);
            // SAFETY: the player outlives this call; the out-parameters are plain numbers.
            unsafe { jp_stats(s.j, &mut bytes, &mut read_to, &mut fps, &mut disk, &mut ram) };
            return read_to - s.time() < 0.5;
        }
        let waiting = s.clock.lock().unwrap().waiting;
        waiting.is_some_and(|at| at.elapsed() > Duration::from_millis(400))
    }
    fn ended(&self) -> bool { Video::ended(self) }
    // SAFETY: a plain read of a live player's flag.
    fn black(&self) -> bool { self.get().is_some_and(|s| unsafe { jp_black(s.j) } == 2) }
    fn playing(&self) -> bool { Video::playing(self) }
    fn time(&self) -> f64 { Video::time(self) }
    fn checkpoint(&self) -> f64 { Video::checkpoint(self) }
    fn skips(&self) -> (Option<[f64; 2]>, Option<[f64; 2]>) {
        self.get().map(|s| s.skips).unwrap_or_default()
    }
    fn tap_state(&self) -> (u32, u64, u64, f64) {
        self.get().map(|s| {
            let (mut g, mut t, mut t32, mut pts) = (0u32, 0i64, 0i64, -1.0f64);
            unsafe { jp_tap_state(s.j, &mut g, &mut t, &mut t32, &mut pts); }
            (g, t.max(0) as u64, t32.max(0) as u64, pts)
        }).unwrap_or((0, 0, 0, -1.0))
    }
    fn tap_read(&self, from: u64, max: usize) -> Vec<i16> {
        tap_collect(self.get(), from, max, jp_tap_read, "8k")
    }
    fn tap32_read(&self, from: u64, max: usize) -> Vec<i16> {
        tap_collect(self.get(), from, max, jp_tap32_read, "32k")
    }
    fn duration(&self) -> f64 { Video::duration(self) }
    fn speed(&self) -> f64 { Video::speed(self) }
    fn set_playing(&self, play: bool) { Video::set_playing(self, play) }
    fn seek(&self, to: f64) { Video::seek(self, to) }
    fn set_speed(&self, speed: f64) { Video::set_speed(self, speed) }
    fn set_volume(&self, volume: f32) { Video::set_volume(self, volume) }
    fn set_audible(&self, on: bool, volume: f32) { Video::set_audible(self, on, volume) }
    fn set_memory(&self, memory: (u32, u32)) {
        self.memory_mb.store(memory.0, Ordering::Relaxed);
        if let Some(s) = self.get() { s.set_memory(memory.0); }
    }
    fn tracks(&self) -> Arc<[Track]> { Video::tracks(self) }
    fn audio_track(&self) -> i32 { Video::audio_track(self) }
    fn select_audio(&self, index: i32) { Video::select_audio(self, index) }
    fn subtitle_track(&self) -> i32 { Video::subtitle_track(self) }
    fn select_subtitle(&self, index: i32) { Video::select_subtitle(self, index) }
    fn subtitles(&self, at: f64) -> Subtitles { Video::subtitles(self, at) }
    fn subtitles_change(&self, at: f64) -> Option<f64> { Video::subtitles_change(self, at) }
    fn set_subtitles(&self, how: How) { *self.how.lock().unwrap() = how; }
    fn frame_aspect(&self) -> Option<f32> {
        self.shown_aspect().or_else(|| self.get().filter(|s| s.info.width > 0 && s.info.height > 0).map(|s| s.info.width as f32 / s.info.height as f32))
    }
    fn badge(&self) -> Option<String> { Video::badge(self) }
    fn reading(&self) -> Option<Reading> { Video::reading(self) }
    fn facts(&self, fps: f64) -> Vec<(&'static str, String)> { Video::facts(self, fps) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dvd_shows_at_its_real_shape() {
        // PAL and NTSC widescreen DVDs, and square pixels, which need nothing.
        assert!((shown_aspect(720, 576, 64.0 / 45.0).unwrap() - 16.0 / 9.0).abs() < 0.001);
        assert!((shown_aspect(720, 480, 32.0 / 27.0).unwrap() - 16.0 / 9.0).abs() < 0.001);
        assert_eq!(shown_aspect(3840, 1600, 1.0), None);
        assert_eq!(shown_aspect(3840, 1600, 0.0), None);
    }

    /// Plays the film named by JASKTV_FILM from a provider that allows one connection and is slow to notice it closed,
    /// and prints how long each jump takes; then stops, and plays on from disk while the provider refuses everything.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn jumps_on_one_connection() {
        use std::io::{Read, Seek, SeekFrom};
        let Ok(path) = std::env::var("JASKTV_FILM") else { return };
        let size = std::fs::metadata(&path).unwrap().len();
        let part = Arc::new(move |at, n| {
            let (mut f, mut out) = (std::fs::File::open(&path).unwrap(), vec![0; n]);
            f.seek(SeekFrom::Start(at)).unwrap();
            f.read_exact(&mut out).unwrap();
            out
        });
        let p = crate::remote::tests::serve(size, part.clone(), true, Duration::from_secs(3), 5 << 20);
        let play = |port: u16, at: f64| {
            let v = Video::open_after(format!("http://127.0.0.1:{port}/api/direct?k=movie%7Cjumps"), at, None, Default::default(), Duration::ZERO);
            v.set_volume(0.0);
            v
        };
        let settle = |v: &Video, p: &crate::remote::tests::Provider, name: &str, from: f64, to: f64| {
            let (t, shown) = (Instant::now(), v.reading().map_or(0, |r| r.shown));
            if to > 0.0 && from == 0.0 { v.seek(to); }
            while v.loading() || v.time() < to - 3.0 || v.reading().is_none_or(|r| r.shown < shown + 5) {
                if t.elapsed() > Duration::from_secs(25) || v.failed().is_some() { println!("FILM {name}: STUCK after {} ms at {:.1}, {:?}, asked {}, refused {}, {:?}", t.elapsed().as_millis(), v.time(), v.failed(),
                        p.asked.load(Ordering::SeqCst), p.refused.load(Ordering::SeqCst), v.reading().map(|r| (r.bytes, r.network_bytes, r.read_to, r.shown))); return; }
                std::thread::sleep(Duration::from_millis(5));
            }
            let r = v.reading().unwrap();
            println!("FILM {name}: {} ms, at {:.1}, asked {}, refused {}, memory {} MiB to {:.0} s", t.elapsed().as_millis(), v.time(),
                p.asked.load(Ordering::SeqCst), p.refused.load(Ordering::SeqCst), r.ram_bytes.unwrap_or(0) >> 20, r.read_to + r.ahead);
        };
        let v = play(p.port, 0.0);
        settle(&v, &p, "open", 0.0, 0.0);
        std::thread::sleep(Duration::from_secs(4));
        for (name, to) in [("far on", 200.0), ("back to seen", 2.0), ("on to unseen", 120.0), ("ten back", 110.0), ("ten on", 121.0)] {
            settle(&v, &p, name, 0.0, to);
            std::thread::sleep(Duration::from_secs(3));
        }
        let at = v.time();
        drop(v);
        std::thread::sleep(Duration::from_secs(2));
        // A provider that is busy for the next minute.
        let busy = crate::remote::tests::serve(size, part, true, Duration::from_secs(60), 5 << 20);
        let _held = std::net::TcpStream::connect(("127.0.0.1", busy.port)).map(|mut c| { use std::io::Write; let _ = c.write_all(b"GET /real HTTP/1.1\r\nRange: bytes=0-9\r\n\r\n"); c });
        std::thread::sleep(Duration::from_millis(200));
        let v = play(busy.port, at);
        settle(&v, &busy, "resumed from disk", at, at);
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(8) { std::thread::sleep(Duration::from_millis(200)); v.reading(); }
        println!("FILM eight seconds on: at {:.1} (began at {at:.1}), refused {}", v.time(), busy.refused.load(Ordering::SeqCst));
        drop(v);
        std::thread::sleep(Duration::from_secs(1));
    }

    /// A live stream that falls behind once and from then on comes only just in time. Silent, on the PC's sound output.
    #[test]
    fn a_live_stream_that_falls_behind_stops_once_and_not_at_every_piece() {
        use std::io::{Read, Write};
        let Ok(path) = std::env::var("JASKTV_LIVE_SAMPLE") else { return };
        let ts = std::fs::read(path).unwrap();
        let seconds: f64 = std::env::var("JASKTV_LIVE_SECONDS").unwrap().parse().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/live.ts?k=live%7Cx", listener.local_addr().unwrap());
        std::thread::spawn(move || for stream in listener.incoming().flatten() {
            let ts = ts.clone();
            std::thread::spawn(move || {
                let mut stream = stream;
                let _ = stream.read(&mut [0u8; 4096]);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n");
                // Pieces of 0.8 s, each when it's due: three at once, then one three seconds late, and the rest as late, give or take.
                let piece = (ts.len() as f64 * 0.8 / seconds) as usize / 188 * 188;
                let began = Instant::now();
                for (i, bytes) in ts.chunks(piece).enumerate() {
                    let due = if i < 3 { 0.0 } else { (i - 2) as f64 * 0.8 + if i >= 6 { 3.0 + [0.0, 0.5, 0.1, 0.7, 0.3][i % 5] } else { 0.0 } };
                    std::thread::sleep(Duration::from_secs_f64((due - began.elapsed().as_secs_f64()).max(0.0)));
                    if stream.write_all(bytes).is_err() { return; }
                }
                std::thread::sleep(Duration::from_secs(5));
            });
        });
        let v = Video::open_after(url, 0.0, None, crate::prefs::Prefs::default(), Duration::ZERO);
        v.set_volume(0.0);
        let began = Instant::now();
        while v.loading() && v.failed().is_none() && began.elapsed() < Duration::from_secs(15) { std::thread::sleep(Duration::from_millis(5)); }
        assert_eq!(v.failed(), None);
        let (mut at, mut moved, mut stops, began) = (v.time(), Instant::now(), Vec::new(), Instant::now());
        while began.elapsed() < Duration::from_secs(24) {
            std::thread::sleep(Duration::from_millis(4));
            let now = v.time();
            if now > at {
                if moved.elapsed() > Duration::from_millis(60) { stops.push((began.elapsed().as_secs_f64(), moved.elapsed().as_millis())); }
                (at, moved) = (now, Instant::now());
            }
        }
        eprintln!("stops (at s, ms): {stops:.1?}; played to {at:.1} s");
        assert!(at > 12.0, "it played on");
        assert_eq!(stops.len(), 1, "{stops:?}");
    }

    /// Back in a live stream and to live again, while it goes on arriving. Silent, with JASKTV_LIVE_SAMPLE as above.
    #[test]
    fn a_live_stream_is_gone_back_in_and_caught_up_with() {
        use std::io::{Read, Write};
        let Ok(path) = std::env::var("JASKTV_LIVE_SAMPLE") else { return };
        let ts = std::fs::read(path).unwrap();
        let seconds: f64 = std::env::var("JASKTV_LIVE_SECONDS").unwrap().parse().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/live.ts?k=live%7Cx", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap().0;
            let _ = stream.read(&mut [0u8; 4096]);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n");
            let piece = (ts.len() as f64 * 0.5 / seconds) as usize / 188 * 188;
            let began = Instant::now();
            for (i, bytes) in ts.chunks(piece).enumerate() {
                std::thread::sleep(Duration::from_secs_f64((i as f64 * 0.5 - 6.0 - began.elapsed().as_secs_f64()).max(0.0)));
                if stream.write_all(bytes).is_err() { return; }
            }
            std::thread::sleep(Duration::from_secs(20));
        });
        let v = Video::open_after(url, 0.0, None, crate::prefs::Prefs::default(), Duration::ZERO);
        v.set_volume(0.0);
        let wait = |s: f64| std::thread::sleep(Duration::from_secs_f64(s));
        let began = Instant::now();
        while v.loading() && v.failed().is_none() && began.elapsed() < Duration::from_secs(15) { wait(0.005); }
        assert_eq!(v.failed(), None);
        wait(10.0);
        let held = || Backend::held(&v).unwrap();
        let (t, (from, to)) = (v.time(), held());
        eprintln!("after 10 s: at {t:.1}, held {from:.1} to {to:.1}");
        assert!(t > 8.0 && from < 1.5 && to > t + 2.0);
        v.seek(t - 7.0);
        wait(1.5);
        let (back, (_, newer)) = (v.time(), held());
        eprintln!("back 7 s, 1.5 s later: at {back:.1}, held to {newer:.1}");
        assert!((back - (t - 5.5)).abs() < 2.0, "{back}");
        assert!(newer > to + 0.5, "it goes on arriving");
        // Paused, it goes on arriving too.
        v.set_playing(false);
        wait(2.5);
        assert!((v.time() - back).abs() < 0.3 && held().1 > newer + 1.5, "{} {:?}", v.time(), held());
        v.set_playing(true);
        v.seek(held().1 - 3.0);
        wait(1.0);
        let (now, (_, end)) = (v.time(), held());
        eprintln!("to live, 1 s later: at {now:.1}, held to {end:.1}");
        assert!(end - now < 5.0 && now > back + 5.0);
        // Before all there is, and after it: as far as it goes.
        v.seek(-50.0);
        wait(0.7);
        assert!(v.time() < 3.5, "{}", v.time());
        v.seek(9999.0);
        wait(0.7);
        assert!(v.time() > now - 1.5 && v.failed().is_none(), "{}", v.time());
    }

    #[test]
    fn tap_count_clamps_to_request() {
        assert_eq!(tap_count(-1, 10), 0);
        assert_eq!(tap_count(0, 10), 0);
        assert_eq!(tap_count(4, 10), 4);
        assert_eq!(tap_count(10, 10), 10);
        assert_eq!(tap_count(11, 10), 10);
        assert_eq!(tap_count(5, 0), 0);
    }

    #[test]
    fn slow_copy_threshold_boundary() {
        assert!(!slow_copy(Duration::ZERO));
        assert!(!slow_copy(Duration::from_millis(3)));
        assert!(slow_copy(Duration::from_millis(4)));
    }

    #[test]
    fn fill_stat_accumulates() {
        let stat = FillStat::default();
        stat.note(Duration::from_millis(2));
        stat.note(Duration::from_millis(5));
        stat.note(Duration::from_millis(1));
        assert_eq!(stat.calls.load(Ordering::Relaxed), 3);
        assert_eq!(stat.total_us.load(Ordering::Relaxed), 8_000);
        assert_eq!(stat.max_us.load(Ordering::Relaxed), 5_000);
    }

    /// Serialises the lease tests: they share the process-wide lanes.
    fn lane_test() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lane_held(lane: usize) -> bool { STREAM_ACTIVE.lock().unwrap()[lane] }

    #[test]
    fn streams_on_different_lanes_hold_their_leases_together() {
        let _guard = lane_test();
        let quit = AtomicBool::new(false);
        let a = StreamLease::acquire(0, &quit).expect("lane 0");
        let b = StreamLease::acquire(1, &quit).expect("lane 1");
        assert!(lane_held(0) && lane_held(1));
        drop((a, b));
        assert!(!lane_held(0) && !lane_held(1));
    }

    #[test]
    fn a_second_stream_on_the_same_lane_waits_until_the_first_is_dropped() {
        let _guard = lane_test();
        let quit = AtomicBool::new(false);
        let first = StreamLease::acquire(2, &quit).expect("lane 2");
        let (tx, rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let lease = StreamLease::acquire(2, &AtomicBool::new(false)).expect("lane 2 again");
            tx.send(()).unwrap();
            lease
        });
        assert!(rx.recv_timeout(Duration::from_millis(150)).is_err(), "the second stream took a held lane");
        drop(first);
        rx.recv_timeout(Duration::from_secs(2)).expect("the second stream woke when the first dropped");
        drop(waiter.join().unwrap());
        assert!(!lane_held(2));
    }

    #[test]
    fn quitting_wakes_a_waiter_and_gives_it_no_lease() {
        let _guard = lane_test();
        let held = StreamLease::acquire(3, &AtomicBool::new(false)).expect("lane 3");
        let quit = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let q = quit.clone();
        let waiter = std::thread::spawn(move || {
            let lease = StreamLease::acquire(3, &q);
            tx.send(lease.is_none()).unwrap();
            lease.is_none()
        });
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err(), "the waiter took a held lane");
        quit.store(true, Ordering::Release);
        assert!(rx.recv_timeout(Duration::from_secs(2)).expect("quit woke the waiter"));
        assert!(waiter.join().unwrap());
        drop(held);
        assert!(!lane_held(3));
    }

    #[test]
    fn releasing_a_lease_twice_never_frees_another_stream_on_its_lane() {
        let _guard = lane_test();
        let quit = AtomicBool::new(false);
        let mut old = StreamLease::acquire(0, &quit).expect("lane 0");
        let other = StreamLease::acquire(1, &quit).expect("lane 1");
        old.release();
        assert!(!lane_held(0));
        assert!(lane_held(1), "releasing lane 0 freed lane 1");
        let newer = StreamLease::acquire(0, &quit).expect("lane 0 again");
        old.release();
        assert!(lane_held(0), "the old lease cleared the newer one");
        drop(old);
        assert!(lane_held(0), "Drop cleared the newer one");
        drop((newer, other));
        assert!(!lane_held(0) && !lane_held(1));
    }

    #[test]
    fn a_cancelled_open_never_publishes_a_handle() {
        let _guard = lane_test();
        let v = Video::open_after_lane(3, "http://127.0.0.1:9/cancelled".into(), 0.0, None, Default::default(), Duration::from_millis(60));
        let shared = v.shared.clone();
        drop(v);
        std::thread::sleep(Duration::from_millis(200));
        assert!(shared.lock().unwrap().is_none(), "a cancelled open published a handle");
        assert!(!lane_held(3));
    }

}

pub fn wall_time(seconds: f64) -> String {
    let minutes = unsafe { jp_local_minutes(seconds.max(0.0) as c_int) };
    if minutes < 0 { return String::new(); }
    let hour = minutes / 60;
    format!("{}:{:02} {}", (hour + 11) % 12 + 1, minutes % 60, if hour < 12 { "AM" } else { "PM" })

}
