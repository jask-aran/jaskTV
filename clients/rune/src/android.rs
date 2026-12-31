//! What the Android build needs from Android itself, beyond what Rune gives: the JavaVM (Media3's
//! MediaCodec/AudioTrack output reaches Java through it), a Wi-Fi multicast lock (so core's mDNS sees
//! the other zedTV devices on the network; Android drops multicast without one) and the local time of day.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_void};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::sync::atomic::{AtomicPtr, Ordering};

static JAVA_VM: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

pub(crate) fn java_vm() -> *mut c_void { JAVA_VM.load(Ordering::Acquire) }

// ---------------------------------------------------------------------------------------------------------------
// Astra P0 sequence trace (JASKTV_TRACE): off unless exactly "1", read once. The env var reaches
// the app only from a wrapped/debug launch, so `adb shell setprop debug.jasktv.trace 1`
// (then restart the app) is the device gate; `forward_diag_env` also forwards the property
// to the env var (logged `jasktv-diag`).

static TRACE: OnceLock<bool> = OnceLock::new();

pub(crate) fn trace_enabled() -> bool {
    *TRACE.get_or_init(|| {
        std::env::var("JASKTV_TRACE").is_ok_and(|v| v == "1")
            || system_property("debug.jasktv.trace").is_some_and(|v| v.trim() == "1")
    })
}

unsafe extern "C" {
    fn __system_property_get(name: *const c_char, value: *mut c_char) -> c_int;
}

/// A `debug.*` system property's value, for device-side diagnostic knobs that shell env vars cannot
/// reach on Android (the Phase-2 stage selector reads `debug.jasktv.stage` this way; values are
/// capped at PROP_VALUE_MAX, 91 chars). None when unset or empty.
pub(crate) fn system_property(name: &str) -> Option<String> {
    let name = CString::new(name).ok()?;
    let mut buf = [0u8; 92];
    let n = unsafe { __system_property_get(name.as_ptr(), buf.as_mut_ptr().cast()) };
    if n <= 0 { return None; }
    let value = String::from_utf8_lossy(&buf[..n as usize]).trim().to_string();
    (!value.is_empty()).then_some(value)
}

/// Whether `ro.build.characteristics` carries the `tv` token (e.g. `"tv"`, `"default,tv"`),
/// read once. Lets the TV layout be known before the first view sets the chrome on an arm64
/// TV build; unset/`default`/unrecognised reads false, and Android arm32 needs no help here.
pub(crate) fn characteristics_tv() -> bool {
    static TV: OnceLock<bool> = OnceLock::new();
    *TV.get_or_init(|| system_property("ro.build.characteristics").is_some_and(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case("tv"))))
}

// ---------------------------------------------------------------------------------------------------------------
// Fire TV diagnostic knobs (`adb shell setprop debug.jasktv.* <value>`, then restart the app): Rune reads
// its GPU knobs from the process env, which Android shell launches cannot set, so selected properties
// are forwarded to fixed env names before `App::new` (see `start()` in lib.rs). Inert when unset
// (except `wholeframes`, which defaults on below): no env is touched and nothing is logged.
// Env names/values verified against the pinned Rune source:
// `RUNE_GPU_BACKEND` (`gl`/`gles` select wgpu's GL backend on Android), `WGPU_BACKEND`, `WGPU_ADAPTER_NAME`,
// `RUNE_GPU_LOG` (any value != "0"), `RUNE_PERF_WARN`, `RUNE_WINDOW_LOG`, `JASKTV_WAVES`, `RUNE_WHOLE_FRAMES`
// (forces whole-frame draws/presents; Rune honours exactly "1"), and `RUNE_FRAME_LOG` (only
// honoured by a `frame-profile` build, where it is a file path). Fixed mapping only: an arbitrary
// property value never reaches an arbitrary env name, and backend values are allow-listed.

fn prop_truthy(name: &str) -> bool {
    system_property(name).is_some_and(|v| {
        let v = v.trim();
        v.eq_ignore_ascii_case("1") || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("on")
    })
}

/// `debug.jasktv.diag=1`: the detailed Rust startup/platform evidence line (JaskActivity's `RuneDiag`
/// lifecycle lines are always-on low-volume logcat, with no property lookup).
pub(crate) fn diag_enabled() -> bool { prop_truthy("debug.jasktv.diag") }

/// Allow-list for the 0/1 atlas knobs (`debug.jasktv.preserve`, `debug.jasktv.uploadpad`):
/// only an explicit "0" or "1" forwards, so an explicit "0" can also turn a Rune-side
/// Android-on default back off. Anything else is ignored (no env touched).
fn allow01(raw: &str) -> Option<&'static str> {
    match raw.trim() {
        "0" => Some("0"),
        "1" => Some("1"),
        _ => None,
    }
}

/// Allow-list for the numeric pacing knobs (`debug.jasktv.uppf`, `debug.jasktv.upbytes`,
/// `debug.jasktv.artapply`): an unsigned decimal within `0..=max` forwards (re-rendered
/// canonically, so no whitespace/sign reaches the env); anything else is ignored.
fn allow_count(raw: &str, max: u64) -> Option<String> {
    let v = raw.trim().parse::<u64>().ok()?;
    (v <= max).then(|| v.to_string())
}

// ---------------------------------------------------------------------------------------------------------------
// Player engine: Media3 ExoPlayer is the sole Android decoder (ExoHost.kt + exo.rs). This helper stays
// for the untouched ui.rs Settings engine description; there is no longer a property/env switch.

pub(crate) fn player_engine_exo() -> bool { true }

/// Forwards the `debug.jasktv.*` GPU/log properties above to Rune/wgpu env vars. Call once, first in
/// `start()`: Rune's Android host invokes that entry before `App::new` and before any zedTV worker
/// threads exist (RuneView binding has already run, and Android framework threads are beyond our
/// control). Edition 2024 makes `set_var` unsafe; the unsafety is the concurrent-`getenv` caveat,
/// accepted here at this earliest app-controlled point, before GPU init reads these vars.
pub(crate) fn forward_diag_env() {
    let apply = |prop: &str, raw: &str, env_name: &str, value: &str| {
        // SAFETY: see the doc comment; runs on the Android entry thread before `App::new`.
        unsafe { std::env::set_var(env_name, value) };
        eprintln!("jasktv-diag: {prop}={raw} -> {env_name}={value}");
    };
    if let Some(raw) = system_property("debug.jasktv.gpu") {
        let v = raw.trim().to_ascii_lowercase();
        if matches!(v.as_str(), "gl" | "gles" | "vulkan" | "wgpu" | "metal") {
            apply("debug.jasktv.gpu", &raw, "RUNE_GPU_BACKEND", &v);
        } else {
            eprintln!("jasktv-diag: debug.jasktv.gpu={raw:?} ignored (expected gl/gles/vulkan/wgpu/metal)");
        }
    }
    if let Some(raw) = system_property("debug.jasktv.gpudev") {
        let v = raw.trim().to_ascii_lowercase();
        if matches!(v.as_str(), "gl" | "gles" | "opengl" | "vulkan") {
            apply("debug.jasktv.gpudev", &raw, "WGPU_BACKEND", &v);
        } else {
            eprintln!("jasktv-diag: debug.jasktv.gpudev={raw:?} ignored (expected gl/gles/opengl/vulkan)");
        }
    }
    if let Some(raw) = system_property("debug.jasktv.gpuadapter") {
        apply("debug.jasktv.gpuadapter", &raw, "WGPU_ADAPTER_NAME", raw.trim());
    }
    // Waves opt-in benchmark override: `debug.jasktv.waves=off|still|clock|live` forwards to
    // `JASKTV_WAVES` (the same allow-list `ui::waves_env` reads). Inert when unset — the
    // effective background (TV/arm32 default off) is untouched — so a clean-profile TV can
    // be measured with the explicit opt-in path forced on before launch.
    if let Some(raw) = system_property("debug.jasktv.waves") {
        let v = raw.trim().to_ascii_lowercase();
        if matches!(v.as_str(), "off" | "still" | "clock" | "live") {
            apply("debug.jasktv.waves", &raw, "JASKTV_WAVES", &v);
        } else {
            eprintln!("jasktv-diag: debug.jasktv.waves={raw:?} ignored (expected off/still/clock/live)");
        }
    }
    // Experimental TV zoom A/B only: `debug.jasktv.tvzoom=<0.75..=1.0>` forwards to
    // `JASKTV_TV_ZOOM`, which `ui::view` multiplies into the TV zoom. Unset (the normal
    // case) TV renders at native scale with the explicit `tv_metrics` tokens and no env
    // is touched; anything outside the allow-listed numeric range is ignored.
    if let Some(raw) = system_property("debug.jasktv.tvzoom") {
        match crate::ui::tv_metrics::debug_zoom_value(&raw) {
            Some(v) => apply("debug.jasktv.tvzoom", &raw, "JASKTV_TV_ZOOM", &v.to_string()),
            None => eprintln!("jasktv-diag: debug.jasktv.tvzoom={raw:?} ignored (expected numeric 0.75..=1.0)"),
        }
    }
    for (prop, env_name) in [
        ("debug.jasktv.gpulog", "RUNE_GPU_LOG"),
        ("debug.jasktv.perfwarn", "RUNE_PERF_WARN"),
        ("debug.jasktv.windowlog", "RUNE_WINDOW_LOG"),
    ] {
        if prop_truthy(prop) { apply(prop, "1", env_name, "1"); }
    }
    // Whole frames default ON on Android: Rune's damage tracking showed blank/white-block
    // partial frames on Fire TV, and Android has no incremental-present benefit to weigh
    // against it (damage only saves the instance draw), so correctness wins by default.
    // `debug.jasktv.wholeframes=0/false/off` disables it (Rune honours exactly "1"); any
    // other value, or unset, sets RUNE_WHOLE_FRAMES=1.
    let wholeframes = system_property("debug.jasktv.wholeframes");
    let wholeframes_off = wholeframes.as_deref().is_some_and(|v| {
        let v = v.trim().to_ascii_lowercase();
        matches!(v.as_str(), "0" | "false" | "off")
    });
    if wholeframes_off {
        apply("debug.jasktv.wholeframes", wholeframes.as_deref().map(str::trim).unwrap_or("0"), "RUNE_WHOLE_FRAMES", "0");
    } else if let Some(raw) = wholeframes.as_deref() {
        apply("debug.jasktv.wholeframes", raw.trim(), "RUNE_WHOLE_FRAMES", "1");
    } else {
        apply("debug.jasktv.wholeframes", "default", "RUNE_WHOLE_FRAMES", "1");
    }
    // A TV card that has just grown is on whole pixels at once (at most half a pixel's step) instead of easing there for
    // 0.1 s: while it eased, every frame of the shelf or page sliding under it painted the whole page again.
    if cfg!(target_arch = "arm") || characteristics_tv() {
        apply("tv", "default", "RUNE_SCALE_LANDS_AT_ONCE", "1");
    }
    // Atlas/upload pacing knobs (Rune reads these env vars; inert when unset except
    // Rune's own Android defaults for preserve/padding): diagnostics opt-in, the two
    // 0/1 placement knobs allow-listed to "0"/"1" (an explicit "0" must reach Rune to
    // defeat its Android default), and the numeric pacing caps range-checked.
    if prop_truthy("debug.jasktv.atlasdiag") {
        apply("debug.jasktv.atlasdiag", "1", "RUNE_ATLAS_DIAG", "1");
    }
    for (prop, env_name) in [
        ("debug.jasktv.preserve", "RUNE_PRESERVE_PLACEMENT"),
        ("debug.jasktv.uploadpad", "RUNE_UPLOAD_PAD"),
    ] {
        if let Some(raw) = system_property(prop) {
            match allow01(&raw) {
                Some(v) => apply(prop, raw.trim(), env_name, v),
                None => eprintln!("jasktv-diag: {prop}={raw:?} ignored (expected 0 or 1)"),
            }
        }
    }
    for (prop, env_name, max) in [
        ("debug.jasktv.uppf", "RUNE_UPLOAD_PER_FRAME", 1024u64),
        ("debug.jasktv.upbytes", "RUNE_UPLOAD_BYTES_PER_FRAME", 64 * 1024 * 1024u64),
        ("debug.jasktv.artapply", "JASKTV_ART_APPLY_PER_FRAME", 4096u64),
    ] {
        if let Some(raw) = system_property(prop) {
            match allow_count(&raw, max) {
                Some(v) => apply(prop, raw.trim(), env_name, &v),
                None => eprintln!("jasktv-diag: {prop}={raw:?} ignored (expected unsigned 0..={max})"),
            }
        }
    }
    // Astra P0 experiment switches: allow-listed values only, inert when unset (defaults
    // unchanged in the consumers: Rune present/CPU-first envs, `net` worker/ahead/quota
    // envs, `lib` GPU-only and prune-pin envs). The trace property forwards as exactly "1".
    let forward_allow = |prop: &str, env_name: &str, allowed: &[&str]| {
        if let Some(raw) = system_property(prop) {
            let v = raw.trim().to_ascii_lowercase();
            if allowed.contains(&v.as_str()) {
                apply(prop, &raw, env_name, &v);
            } else {
                eprintln!("jasktv-diag: {prop}={raw:?} ignored (expected {})", allowed.join("/"));
            }
        }
    };
    forward_allow("debug.jasktv.present", "RUNE_PRESENT_MODE", &["fifo", "mailbox", "fifo_relaxed", "auto_vsync"]);
    forward_allow("debug.jasktv.cpufirst", "RUNE_CPU_FIRST", &["off", "only", "auto", "gpu"]);
    if prop_truthy("debug.jasktv.trace") { apply("debug.jasktv.trace", "1", "JASKTV_TRACE", "1"); }
    forward_allow("debug.jasktv.artworkers", "JASKTV_ART_WORKERS", &["2", "4", "8"]);
    forward_allow("debug.jasktv.artahead", "JASKTV_ART_AHEAD", &["0", "1", "2"]);
    // Precedence, deliberately unchanged: when both are set, `JASKTV_APPLY_PER_FRAME`
    // (this prop) silently replaces both arrival quotas in `net::batcher_loop`, so
    // `debug.jasktv.artapply` -> `JASKTV_ART_APPLY_PER_FRAME` only takes effect when
    // `applyperframe` is unset or invalid. Both still forward (and log) independently.
    forward_allow("debug.jasktv.applyperframe", "JASKTV_APPLY_PER_FRAME", &["2", "4", "unlimited"]);
    for (prop, env_name) in [
        ("debug.jasktv.gpuonly", "JASKTV_GPU_ONLY"),
        ("debug.jasktv.prunevis", "JASKTV_PRUNE_VISIBLE_PIN"),
        // AHB import copy A/B on TV: Rune's ahb-color patch reads
        // `RUNE_AHB_FORCE_COPY` (1 = force copy everywhere, 0 = never, unset =
        // PowerVR auto-detect); allow-listed to 0/1 here so an explicit 0 reaches
        // it and defeats the auto-detection, like the atlas knobs above.
        ("debug.jasktv.ahbcopy", "RUNE_AHB_FORCE_COPY"),
    ] {
        if let Some(raw) = system_property(prop) {
            match allow01(&raw) {
                Some(v) => apply(prop, raw.trim(), env_name, v),
                None => eprintln!("jasktv-diag: {prop}={raw:?} ignored (expected 0 or 1)"),
            }
        }
    }
    // Rune pacing knobs (`rune-android-trace-knobs` patch reads `RUNE_ACQUIRE_TIMEOUT_MS`;
    // `RUNE_PRESENT_WAIT_MS` is read by the present-pacing patch): numeric, range-checked
    // here and re-clamped Rune-side.
    for (prop, env_name, lo, hi) in [
        ("debug.jasktv.presentwait", "RUNE_PRESENT_WAIT_MS", 1u64, 500u64),
        ("debug.jasktv.acquirems", "RUNE_ACQUIRE_TIMEOUT_MS", 1u64, 16u64),
    ] {
        if let Some(raw) = system_property(prop) {
            match raw.trim().parse::<u64>().ok().filter(|v| (lo..=hi).contains(v)) {
                Some(v) => apply(prop, raw.trim(), env_name, &v.to_string()),
                None => eprintln!("jasktv-diag: {prop}={raw:?} ignored (expected unsigned {lo}..={hi})"),
            }
        }
    }
    if prop_truthy("debug.jasktv.framelog") {
        match rune::android::cache_dir().or_else(rune::android::files_dir) {
            Some(dir) => {
                let path = dir.join("jasktv-frame.log");
                apply("debug.jasktv.framelog", "1", "RUNE_FRAME_LOG", &path.to_string_lossy());
            }
            None => eprintln!("jasktv-diag: debug.jasktv.framelog ignored (no app cache/files dir yet)"),
        }
    }
    if diag_enabled() {
        eprintln!(
            "jasktv-diag: pid={} version={} stage={} sdk={:?} model={:?} manufacturer={:?} device={:?} abi={:?} display_id={:?}",
            std::process::id(),
            env!("CARGO_PKG_VERSION"),
            crate::stage(),
            system_property("ro.build.version.sdk"),
            system_property("ro.product.model"),
            system_property("ro.product.manufacturer"),
            system_property("ro.product.device"),
            system_property("ro.product.cpu.abi"),
            system_property("ro.build.display.id"),
        );
    }
}

type AndroidLogWrite = unsafe extern "C" fn(c_int, *const c_char, *const c_char) -> c_int;
static ANDROID_LOG_WRITE: OnceLock<Option<AndroidLogWrite>> = OnceLock::new();

unsafe extern "C" {
    fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

/// One logcat line (Android LOG_INFO = 4) under `tag`; liblog is loaded with dlopen so no
/// new link dependency is introduced, and stderr (prefixed with the tag) is the fallback.
fn android_log(tag: &str, line: &str) {
    let f = ANDROID_LOG_WRITE.get_or_init(|| unsafe {
        let h = dlopen(c"liblog.so".as_ptr(), 2 /* RTLD_NOW */);
        if h.is_null() { return None; }
        let p = dlsym(h, c"__android_log_write".as_ptr());
        (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, AndroidLogWrite>(p))
    });
    match f {
        Some(f) => {
            if let (Ok(text), Ok(tag)) = (CString::new(line), CString::new(tag)) {
                unsafe { f(4, tag.as_ptr(), text.as_ptr()) };
            }
        }
        None => eprintln!("{tag}: {line}"),
    }
}

/// One `jasktv-trace` logcat line (Astra P0 sequence trace), or nothing when the trace is off.
pub(crate) fn trace_log(line: &str) {
    if !trace_enabled() { return; }
    android_log("jasktv-trace", line);
}

/// Called by Android when it loads libjasktv_rune.so (RuneView's System.loadLibrary): keeps the JavaVM, takes the
/// multicast lock, then starts the app the way `rune::android_main!` would.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn JNI_OnLoad(vm: *mut c_void, _reserved: *mut c_void) -> i32 {
    JAVA_VM.store(vm, Ordering::Release);
    // SAFETY: Android calls JNI_OnLoad on a thread attached to `vm`.
    // Loaded only to read the schedules again (Notices.kt's job): it has nobody to hear, and the lock costs battery for as long
    // as Android keeps the process. `hear_others` takes it if the app is opened after all.
    if std::env::var_os("JASKTV_JOB").is_none() { hear_others(); }
    unsafe { rune::__android::jni_on_load(vm, crate::start) }
}

/// Takes the multicast lock, once.
pub(crate) fn hear_others() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: the thread is attached by then, and `java_vm` is the one JNI_OnLoad was given.
        if let Err(e) = thread_env().and_then(|_| unsafe { multicast_lock(java_vm()) }) { eprintln!("jasktv: no multicast lock ({e}); other devices may not be found"); }
    });
}

// ---- What a phone tells its owner (notices.rs, Notices.kt) --------------------------------------------------------

/// Whether this is a TV, which tells nobody anything.
pub(crate) fn television() -> bool {
    static TV: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TV.get_or_init(characteristics_tv)
}

/// Java takes a character outside the basic plane (an emoji in a title) only in pairs, which this isn't.
fn java_text(s: &str) -> CString { CString::new(s.chars().filter(|c| *c != '\0' && (*c as u32) < 0x10000).collect::<String>()).unwrap_or_default() }

/// Hands Notices.kt something to do. It returns at once: the work is on Android's main thread.
pub(crate) fn notice(what: &str, text: String) {
    let r = with_activity_env(|j, m| unsafe {
        let class = m.class as Obj;
        let id = j.static_method(class, c"notice", c"(Ljava/lang/String;Ljava/lang/String;)V")?;
        let (what, text) = (j.string(&java_text(what)), j.string(&java_text(&text)));
        let r = j.call_static_void_id(class, id, c"notice", &[JValue { l: what }, JValue { l: text }]);
        for o in [what, text] { j.drop_local(o); }
        r
    });
    if let Err(e) = r { eprintln!("jasktv: a notification wasn't handed on ({e})"); }
}

/// Whether Android lets this app show notifications. Asked again after a few seconds: it's a question to another process, and
/// pages ask it as they're drawn.
pub(crate) fn may_notify() -> bool {
    static KNOWN: Mutex<Option<(std::time::Instant, bool)>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, yes)) = *known { if at.elapsed() < std::time::Duration::from_secs(3) { return yes; } }
    let yes = with_activity_env(|j, m| unsafe {
        let class = m.class as Obj;
        let id = j.static_method(class, c"mayNotify", c"()Z")?;
        j.call_static_bool_id(class, id, c"mayNotify", &[])
    }).unwrap_or(false);
    *known = Some((std::time::Instant::now(), yes));
    yes
}

/// Whether the app is what the person is looking at (JaskActivity `inFront`).
pub(crate) fn in_front() -> bool {
    with_activity_env(|j, m| unsafe {
        let class = m.class as Obj;
        let id = j.static_method(class, c"inFront", c"()Z")?;
        j.call_static_bool_id(class, id, c"inFront", &[])
    }).unwrap_or(false)
}

/// What was typed in a notification for a TV (Notices.kt `TypingReceiver`), on a thread of its own: it waits for the send.
/// 0: sent. 1: the box isn't open any more. 2: the TV can't be reached. `text` is UTF-8: Java's own way with strings loses emoji.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_app_jasktv_rune_NoticesKt_typingReply(env: *mut c_void, _class: *mut c_void, device: *mut c_void, field: *mut c_void, text: *mut c_void) -> i32 {
    // SAFETY: Android calls this with its thread's own environment, two strings and a byte array.
    let (device, field, text) = unsafe {
        let j = Jni(env as Env);
        let (Ok(device), Ok(field)) = (j.string_value(device as Obj), j.string_value(field as Obj)) else { return 2 };
        (device, field, j.bytes_value(text as Obj))
    };
    let Ok(text) = String::from_utf8(text) else { return 2 };
    std::panic::catch_unwind(|| match jasktv_core::typing::reply(&device, &field, &text) { Some(true) => 0, None => 1, Some(false) => 2 }).unwrap_or(2)
}

/// What the installer said of an update (Updates.kt).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_app_jasktv_rune_UpdatesKt_updateSaid(env: *mut c_void, _class: *mut c_void, why: *mut c_void) {
    // SAFETY: Android calls this with its thread's own environment and a string.
    if let Ok(why) = unsafe { Jni(env as Env).string_value(why as Obj) } { *crate::updates::SAID.lock().unwrap_or_else(|e| e.into_inner()) = Some(why); }
}

/// Reads the sports schedules again for what is to be told, with the app closed (Notices.kt's job). `dir` is core's folder.
/// Core isn't started, and nothing but the sports sources is asked.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_app_jasktv_rune_NoticesKt_noticesRefresh(env: *mut c_void, _class: *mut c_void, dir: *mut c_void) -> u8 {
    // SAFETY: Android calls this with its thread's own environment and a string.
    let Ok(dir) = (unsafe { Jni(env as Env).string_value(dir as Obj) }) else { return 0 };
    std::panic::catch_unwind(|| jasktv_core::notices::refresh(std::path::Path::new(&dir))).is_ok_and(|changed| changed) as u8
}

// JNI by function-table slot (jni.h, JNI 1.6): JNIEnv is a pointer to the table of function pointers.
const FIND_CLASS: usize = 6;
const EXCEPTION_CLEAR: usize = 17;
const NEW_GLOBAL_REF: usize = 21;
const DELETE_GLOBAL_REF: usize = 22;
const DELETE_LOCAL_REF: usize = 23;
const GET_OBJECT_CLASS: usize = 31;
const GET_METHOD_ID: usize = 33;
const CALL_OBJECT_METHOD_A: usize = 36;
const CALL_VOID_METHOD_A: usize = 63;
const GET_STATIC_METHOD_ID: usize = 113;
const CALL_STATIC_OBJECT_METHOD_A: usize = 116;
const CALL_STATIC_BOOLEAN_METHOD_A: usize = 119;
const CALL_STATIC_VOID_METHOD_A: usize = 143;
const NEW_STRING_UTF: usize = 167;
const GET_STRING_UTF_CHARS: usize = 169;
const RELEASE_STRING_UTF_CHARS: usize = 170;
const GET_ARRAY_LENGTH: usize = 171;
const NEW_BYTE_ARRAY: usize = 176;
const GET_BYTE_ARRAY_REGION: usize = 200;
const SET_BYTE_ARRAY_REGION: usize = 208;
const EXCEPTION_CHECK: usize = 228;
const GET_DIRECT_BUFFER_ADDRESS: usize = 230;
const GET_DIRECT_BUFFER_CAPACITY: usize = 231;
const VM_ATTACH: usize = 4;
const VM_DETACH: usize = 5;
const VM_GET_ENV: usize = 6;
const JNI_VERSION_1_6: c_int = 0x0001_0006;

type Env = *mut *const *const c_void;
type Obj = *mut c_void;
type Vm = *mut *const *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
// `j` keeps jvalue at its JNI size of 8 bytes on 32-bit ABIs too (where `l` alone would be 4),
// even though nothing here passes a jlong/jdouble argument.
union JValue { l: Obj, z: u8, i: c_int, f: f32, #[allow(dead_code)] j: i64 }

struct Jni(Env);

impl Jni {
    unsafe fn slot<T>(&self, i: usize) -> T {
        // SAFETY: `self.0` is an attached JNIEnv; slot `i` holds the function whose signature `T` is (jni.h).
        unsafe { std::mem::transmute_copy::<*const c_void, T>(&*(*self.0).add(i)) }
    }
    /// Fails, clearing it, if the last call threw.
    unsafe fn check(&self, what: &str) -> Result<(), String> {
        unsafe {
            let threw: unsafe extern "C" fn(Env) -> u8 = self.slot(EXCEPTION_CHECK);
            if threw(self.0) == 0 { return Ok(()); }
            let clear: unsafe extern "C" fn(Env) = self.slot(EXCEPTION_CLEAR);
            clear(self.0);
        }
        Err(format!("{what} threw"))
    }
    unsafe fn string(&self, s: &CStr) -> Obj {
        unsafe { let f: unsafe extern "C" fn(Env, *const c_char) -> Obj = self.slot(NEW_STRING_UTF); f(self.0, s.as_ptr()) }
    }
    unsafe fn method(&self, obj: Obj, name: &CStr, sig: &CStr) -> Result<*mut c_void, String> {
        unsafe {
            let class_of: unsafe extern "C" fn(Env, Obj) -> Obj = self.slot(GET_OBJECT_CLASS);
            let get: unsafe extern "C" fn(Env, Obj, *const c_char, *const c_char) -> *mut c_void = self.slot(GET_METHOD_ID);
            let class = class_of(self.0, obj);
            let id = get(self.0, class, name.as_ptr(), sig.as_ptr());
            self.drop_local(class);
            self.check(&name.to_string_lossy())?;
            Ok(id)
        }
    }
    unsafe fn call_object(&self, obj: Obj, name: &CStr, sig: &CStr, args: &[JValue]) -> Result<Obj, String> {
        unsafe {
            let id = self.method(obj, name, sig)?;
            let call: unsafe extern "C" fn(Env, Obj, *mut c_void, *const JValue) -> Obj = self.slot(CALL_OBJECT_METHOD_A);
            let out = call(self.0, obj, id, args.as_ptr());
            self.check(&name.to_string_lossy())?;
            if out.is_null() { return Err(format!("{} gave nothing", name.to_string_lossy())); }
            Ok(out)
        }
    }
    unsafe fn call_void(&self, obj: Obj, name: &CStr, sig: &CStr, args: &[JValue]) -> Result<(), String> {
        unsafe {
            let id = self.method(obj, name, sig)?;
            let call: unsafe extern "C" fn(Env, Obj, *mut c_void, *const JValue) = self.slot(CALL_VOID_METHOD_A);
            call(self.0, obj, id, args.as_ptr());
            self.check(&name.to_string_lossy())
        }
    }
    unsafe fn static_method(&self, class: Obj, name: &CStr, sig: &CStr) -> Result<*mut c_void, String> {
        unsafe {
            let get: unsafe extern "C" fn(Env, Obj, *const c_char, *const c_char) -> *mut c_void = self.slot(GET_STATIC_METHOD_ID);
            let id = get(self.0, class, name.as_ptr(), sig.as_ptr());
            self.check(&name.to_string_lossy())?;
            Ok(id)
        }
    }
    unsafe fn call_static_void_id(&self, class: Obj, id: *mut c_void, name: &CStr, args: &[JValue]) -> Result<(), String> {
        unsafe {
            let call: unsafe extern "C" fn(Env, Obj, *mut c_void, *const JValue) = self.slot(CALL_STATIC_VOID_METHOD_A);
            call(self.0, class, id, args.as_ptr());
            self.check(&name.to_string_lossy())
        }
    }
    unsafe fn call_static_bool_id(&self, class: Obj, id: *mut c_void, name: &CStr, args: &[JValue]) -> Result<bool, String> {
        unsafe {
            let call: unsafe extern "C" fn(Env, Obj, *mut c_void, *const JValue) -> u8 = self.slot(CALL_STATIC_BOOLEAN_METHOD_A);
            let out = call(self.0, class, id, args.as_ptr());
            self.check(&name.to_string_lossy())?;
            Ok(out != 0)
        }
    }
    unsafe fn call_static_object_id(&self, class: Obj, id: *mut c_void, name: &CStr, args: &[JValue]) -> Result<Obj, String> {
        unsafe {
            let call: unsafe extern "C" fn(Env, Obj, *mut c_void, *const JValue) -> Obj = self.slot(CALL_STATIC_OBJECT_METHOD_A);
            let out = call(self.0, class, id, args.as_ptr());
            self.check(&name.to_string_lossy())?;
            if out.is_null() { return Err(format!("{} gave nothing", name.to_string_lossy())); }
            Ok(out)
        }
    }
    /// The Rust String in a returned Java String (modified UTF-8, as `GetStringUTFChars` gives).
    /// The local ref is dropped here; an empty string is a valid result (callers read "" as none).
    unsafe fn string_value(&self, obj: Obj) -> Result<String, String> {
        unsafe {
            if obj.is_null() { return Ok(String::new()); }
            let get: unsafe extern "C" fn(Env, Obj, *mut u8) -> *const c_char = self.slot(GET_STRING_UTF_CHARS);
            let release: unsafe extern "C" fn(Env, Obj, *const c_char) = self.slot(RELEASE_STRING_UTF_CHARS);
            let p = get(self.0, obj, std::ptr::null_mut());
            let checked = self.check("GetStringUTFChars");
            if p.is_null() {
                self.drop_local(obj);
                return checked.map(|_| String::new());
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            release(self.0, obj, p);
            self.drop_local(obj);
            checked?;
            Ok(s)
        }
    }
    /// A Java byte array's bytes; none for null.
    unsafe fn bytes_value(&self, obj: Obj) -> Vec<u8> {
        unsafe {
            if obj.is_null() { return Vec::new(); }
            let length: unsafe extern "C" fn(Env, Obj) -> c_int = self.slot(GET_ARRAY_LENGTH);
            let get: unsafe extern "C" fn(Env, Obj, c_int, c_int, *mut i8) = self.slot(GET_BYTE_ARRAY_REGION);
            let mut out = vec![0u8; length(self.0, obj).max(0) as usize];
            get(self.0, obj, 0, out.len() as c_int, out.as_mut_ptr().cast());
            if self.check("GetByteArrayRegion").is_err() { out.clear(); }
            out
        }
    }
    unsafe fn drop_global(&self, obj: Obj) {
        if obj.is_null() { return; }
        unsafe { let f: unsafe extern "C" fn(Env, Obj) = self.slot(DELETE_GLOBAL_REF); f(self.0, obj) }
    }
    unsafe fn drop_local(&self, obj: Obj) {
        if obj.is_null() { return; }
        unsafe { let f: unsafe extern "C" fn(Env, Obj) = self.slot(DELETE_LOCAL_REF); f(self.0, obj) }
    }
}

/// `WifiManager.createMulticastLock("jasktv").acquire()`, held for the life of the process.
unsafe fn multicast_lock(vm: *mut c_void) -> Result<(), String> {
    unsafe {
        let vm = vm as *mut *const *const c_void;
        if vm.is_null() { return Err("no JavaVM".into()); }
        let get_env: unsafe extern "C" fn(*mut *const *const c_void, *mut Env, c_int) -> c_int =
            std::mem::transmute_copy::<*const c_void, _>(&*(*vm).add(VM_GET_ENV));
        let mut env: Env = std::ptr::null_mut();
        if get_env(vm, &mut env, JNI_VERSION_1_6) != 0 || env.is_null() { return Err("this thread has no JNIEnv".into()); }
        let j = Jni(env);
        let find: unsafe extern "C" fn(Env, *const c_char) -> Obj = j.slot(FIND_CLASS);
        let thread = find(env, c"android/app/ActivityThread".as_ptr());
        j.check("ActivityThread")?;
        let get_static: unsafe extern "C" fn(Env, Obj, *const c_char, *const c_char) -> *mut c_void = j.slot(GET_STATIC_METHOD_ID);
        let current = get_static(env, thread, c"currentApplication".as_ptr(), c"()Landroid/app/Application;".as_ptr());
        j.check("currentApplication")?;
        let call_static: unsafe extern "C" fn(Env, Obj, *mut c_void, *const JValue) -> Obj = j.slot(CALL_STATIC_OBJECT_METHOD_A);
        let app = call_static(env, thread, current, std::ptr::null());
        j.check("currentApplication()")?;
        j.drop_local(thread);
        if app.is_null() { return Err("no Application yet".into()); }
        let name = j.string(c"wifi");
        let wifi = j.call_object(app, c"getSystemService", c"(Ljava/lang/String;)Ljava/lang/Object;", &[JValue { l: name }])?;
        j.drop_local(name);
        let tag = j.string(c"jasktv");
        let lock = j.call_object(wifi, c"createMulticastLock", c"(Ljava/lang/String;)Landroid/net/wifi/WifiManager$MulticastLock;", &[JValue { l: tag }])?;
        j.drop_local(tag);
        j.call_void(lock, c"setReferenceCounted", c"(Z)V", &[JValue { z: 0 }])?;
        j.call_void(lock, c"acquire", c"()V", &[])?;
        // A global reference keeps the lock (and so the multicast) for the life of the app.
        let global: unsafe extern "C" fn(Env, Obj) -> Obj = j.slot(NEW_GLOBAL_REF);
        global(env, lock);
        for o in [lock, wifi, app] { j.drop_local(o); }
        Ok(())
    }
}

/// Tells JaskActivity whether the player is up, so a phone turns on its side to play and back upright after (and may
/// go to picture in picture). Only calls Java when it changes, from a short-lived thread of its own.
pub(crate) fn set_playing(on: bool) {
    use std::sync::atomic::AtomicU8;
    static LAST: AtomicU8 = AtomicU8::new(2);
    if LAST.swap(on as u8, Ordering::AcqRel) == on as u8 { return; }
    std::thread::spawn(move || {
        let r = with_activity_env(|j, m| unsafe {
            j.call_static_void_id(m.class as Obj, m.set_playing as *mut c_void, c"setPlaying", &[JValue { z: on as u8 }])
        });
        if let Err(e) = r { eprintln!("jasktv: rotation not changed ({e})"); }
    });
}

/// Keeps the screen on, or lets it go dark in its own time.
pub(crate) fn keep_awake(on: bool) {
    static ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static ONE: Mutex<()> = Mutex::new(());
    ON.store(on, Ordering::Release);
    std::thread::spawn(move || {
        // Whichever thread is last says what is so by then.
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let on = ON.load(Ordering::Acquire);
        let r = with_activity_env(|j, m| unsafe {
            let class = m.class as Obj;
            let id = j.static_method(class, c"keepAwake", c"(Z)V")?;
            j.call_static_void_id(class, id, c"keepAwake", &[JValue { z: on as u8 }])
        });
        if let Err(e) = r { eprintln!("jasktv: the screen may go dark ({e})"); }
    });
}

/// Tells the app (CastService.kt) that a film is on its way from here to a TV, so that it goes on with the screen off or
/// another app in front; None when that is over.
pub(crate) fn feeding(film: Option<jasktv_core::Feeding<'_>>) {
    let r = with_activity_env(|j, m| unsafe {
        let class = m.class as Obj;
        let Some(f) = film else {
            let id = j.static_method(class, c"castEnded", c"()V")?;
            return j.call_static_void_id(class, id, c"castEnded", &[]);
        };
        let id = j.static_method(class, c"casting", c"(Ljava/lang/String;Ljava/lang/String;Z)V")?;
        // Java takes a character outside the basic plane (an emoji in a TV's name) only in pairs, which this isn't.
        let plain = |s: &str| CString::new(s.chars().filter(|c| *c != '\0' && (*c as u32) < 0x10000).collect::<String>()).unwrap_or_default();
        let (title, tv) = (j.string(&plain(f.title)), j.string(&plain(f.tv)));
        let r = j.call_static_void_id(class, id, c"casting", &[JValue { l: title }, JValue { l: tv }, JValue { z: f.playing as u8 }]);
        for o in [title, tv] { j.drop_local(o); }
        r
    });
    if let Err(e) = r { eprintln!("jasktv: casting only goes on while the app is open ({e})"); }
}

/// Tells the phone's media controls (PlayerService.kt) what plays, as `outside::sync` puts it; empty when nothing does.
pub(crate) fn now_playing(text: &str) {
    let r = with_activity_env(|j, m| unsafe {
        let class = m.class as Obj;
        let id = j.static_method(class, c"nowPlaying", c"(Ljava/lang/String;)V")?;
        let text = CString::new(text.chars().filter(|c| *c != '\0' && (*c as u32) < 0x10000).collect::<String>()).unwrap_or_default();
        let text = j.string(&text);
        let r = j.call_static_void_id(class, id, c"nowPlaying", &[JValue { l: text }]);
        j.drop_local(text);
        r
    });
    if let Err(e) = r { eprintln!("jasktv: no media controls ({e})"); }
}

/// Its picture, as it came; empty for none.
pub(crate) fn now_picture(bytes: &[u8]) {
    let r = with_activity_env(|j, m| unsafe {
        let class = m.class as Obj;
        let id = j.static_method(class, c"nowPicture", c"([B)V")?;
        let new: unsafe extern "C" fn(Env, c_int) -> Obj = j.slot(NEW_BYTE_ARRAY);
        let fill: unsafe extern "C" fn(Env, Obj, c_int, c_int, *const i8) = j.slot(SET_BYTE_ARRAY_REGION);
        let array = new(j.0, bytes.len() as c_int);
        j.check("NewByteArray")?;
        fill(j.0, array, 0, bytes.len() as c_int, bytes.as_ptr().cast());
        let r = j.check("SetByteArrayRegion").and_then(|_| j.call_static_void_id(class, id, c"nowPicture", &[JValue { l: array }]));
        j.drop_local(array);
        r
    });
    if let Err(e) = r { eprintln!("jasktv: no picture in the media controls ({e})"); }
}

/// PlayerService.kt: a button of the media controls or of the little window (`at` in ms, for the seek bar).
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_jasktv_rune_PlayerServiceKt_playerButton(_env: *mut c_void, _class: *mut c_void, button: i32, at: i64) { crate::outside::press(button, at); }
/// The app is out of sight; whether what plays goes on. `closed`: the little window was closed.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_jasktv_rune_PlayerServiceKt_playerGone(_env: *mut c_void, _class: *mut c_void, closed: u8) -> u8 { crate::outside::gone(closed != 0) as u8 }
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_jasktv_rune_PlayerServiceKt_playerBack(_env: *mut c_void, _class: *mut c_void, picture: u8) { crate::outside::back(picture != 0); }
/// Every second while it is out of sight.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_jasktv_rune_PlayerServiceKt_playerTick(_env: *mut c_void, _class: *mut c_void) { crate::outside::tick(); }

/// The buttons of the notification that is there meanwhile.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_jasktv_rune_CastServiceKt_castToggle(_env: *mut c_void, _class: *mut c_void) { jasktv_core::toggle_feeding(); }
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_jasktv_rune_CastServiceKt_castStop(_env: *mut c_void, _class: *mut c_void) { jasktv_core::stop_feeding(); }

/// Asks a TV for a refresh rate that is a whole multiple of `fps` (0 gives the choice back). True when the display
/// is switching, so the caller can hold the picture while the TV re-syncs. Blocks briefly; call off the UI thread.
pub(crate) fn match_frame_rate(fps: f32) -> bool {
    with_activity_env(|j, m| unsafe {
        j.call_static_bool_id(m.class as Obj, m.match_frame_rate as *mut c_void, c"matchFrameRate", &[JValue { f: fps }])
    })
    .unwrap_or_else(|e| { eprintln!("jasktv: frame rate not matched ({e})"); false })
}

/// Explicitly enters picture in picture through JaskActivity. Asynchronous: JaskActivity posts
/// the request to Android's main thread with no wait or result. Callable from any thread.
/// Does nothing on a TV, while not playing, when the activity is gone or already in PiP, or if
/// the Kotlin entry point is missing from the app build.
#[allow(dead_code)] // wired into the player action by ui.rs/lib.rs
pub(crate) fn enter_pip() {
    let r = with_activity_env(|j, m| unsafe {
        if m.enter_pip == 0 { return Err("enterPip missing".to_string()); }
        j.call_static_void_id(m.class as Obj, m.enter_pip as *mut c_void, c"enterPip", &[])
    });
    if let Err(e) = r { eprintln!("jasktv: picture in picture not requested ({e})"); }
}

/// Whether the CAMERA permission is granted, through JaskActivity (the check itself is thread-safe;
/// it asks the activity rather than RuneView's context so the answer and the request share one owner).
#[allow(dead_code)] // wired into the scanner page by lib.rs (start_qr_scan/poll)
pub(crate) fn has_camera_permission() -> bool {
    with_activity_env(|j, m| unsafe {
        j.call_static_bool_id(m.class as Obj, m.has_camera_permission as *mut c_void, c"hasCameraPermission", &[])
    })
    .unwrap_or_else(|e| { eprintln!("jasktv: camera permission not checked ({e})"); false })
}

/// Asks for the CAMERA permission through JaskActivity, which posts the system dialog request to the
/// Android main thread (Activity.requestPermissions is a main-thread API; RuneView's own
/// requestCameraPermission calls it on the caller's thread). Safe from any thread.
#[allow(dead_code)] // wired into the scanner page by lib.rs (start_qr_scan/poll)
pub(crate) fn request_camera_permission() {
    let r = with_activity_env(|j, m| unsafe {
        j.call_static_void_id(m.class as Obj, m.request_camera_permission as *mut c_void, c"requestCameraPermission", &[])
    });
    if let Err(e) = r { eprintln!("jasktv: camera permission not requested ({e})"); }
}

/// Plays a TV navigation sound through JaskActivity's SoundPool (res/raw jask_nav / jask_select). The Java
/// side posts it to the main thread, so this only hands the kind over; SoundPool itself is never touched here.
pub(crate) fn nav_sound(kind: u8) {
    let _ = with_activity_env(|j, m| unsafe {
        j.call_static_void_id(m.class as Obj, m.play_nav_sound as *mut c_void, c"playNavSound", &[JValue { i: kind as c_int }])
    });
}

/// What a finger feels (haptics.rs), through JaskActivity, which plays it before this returns.
pub(crate) fn haptic(word: i32, light: bool) {
    static ID: OnceLock<usize> = OnceLock::new();
    let r = with_activity_env(|j, m| unsafe {
        let class = m.class as Obj;
        let id = match ID.get() { Some(id) => *id, None => { let id = j.static_method(class, c"haptic", c"(IZ)V")? as usize; *ID.get_or_init(|| id) } };
        j.call_static_void_id(class, id as *mut c_void, c"haptic", &[JValue { i: word }, JValue { z: light as u8 }])
    });
    if let Err(e) = r { eprintln!("jasktv: nothing felt ({e})"); }
}

/// The lines of the screen's current mode; 0 until JaskActivity says.
static DISPLAY_LINES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// How many lines the screen really has, for "Match display": a 4K TV draws the app at 1080p, so the window's size
/// won't do, and Rune lists no displays on Android.
pub(crate) fn display_lines() -> Option<u32> {
    Some(DISPLAY_LINES.load(std::sync::atomic::Ordering::Relaxed)).filter(|n| *n > 0)
}

/// Called by JaskActivity as it starts, with the shorter side of the display mode in use.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_jasktv_rune_JaskActivityKt_nativeDisplayLines(_env: *mut c_void, _class: *mut c_void, lines: i32) {
    DISPLAY_LINES.store(lines.max(0) as u32, std::sync::atomic::Ordering::Relaxed);
}

/// Called by DeviceState (JaskActivity.kt) as the app starts and whenever it changes: what this device is, and whether
/// it may do background work for the others (jasktv-core's home.rs).
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_jasktv_rune_JaskActivityKt_nativeDeviceState(_env: *mut c_void, _class: *mut c_void, tv: u8, power: u8, metered: u8) {
    jasktv_core::set_device_state(tv != 0, Some(power != 0), Some(metered != 0));
}

/// Called by JaskActivity as it starts, with where downloads can be kept: a line each, "<name>\t<folder>". The device's own
/// storage has no folder, which is core's.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_app_jasktv_rune_JaskActivityKt_nativeStorages(env: *mut c_void, _class: *mut c_void, all: *mut c_void) {
    // SAFETY: Android calls this with its thread's own environment and a string.
    let Ok(all) = (unsafe { Jni(env as Env).string_value(all as Obj) }) else { return };
    jasktv_core::set_storages(all.lines().filter_map(|l| l.split_once('\t')).map(|(name, path)| (name.to_string(), path.to_string())).collect());
}

// The film in memory (film.rs) for ExoPlayer: Provider.kt reads it through these.

/// The films being played, by the number Provider.kt knows them by: one per film pane.
struct Played { id: i64, url: String, film: std::sync::Weak<crate::film::Film>, memory: (u32, u32), mobile: bool }

static FILMS: Mutex<Vec<Played>> = Mutex::new(Vec::new());

/// Has ExoPlayer read `url` through `film`, with `memory` MB of it on Wi-Fi and on mobile data.
pub(crate) fn play_film(url: &str, film: &std::sync::Arc<crate::film::Film>, memory: (u32, u32)) {
    static NEXT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut films = FILMS.lock().unwrap_or_else(|e| e.into_inner());
    films.push(Played { id, url: url.to_string(), film: std::sync::Arc::downgrade(film), memory, mobile: false });
}

/// Changes the memory a playing film may hold (MB on Wi-Fi and mobile data), applying its current network's share.
pub(crate) fn set_film_memory(film: &std::sync::Arc<crate::film::Film>, memory: (u32, u32)) {
    let weak = std::sync::Arc::downgrade(film);
    let mut films = FILMS.lock().unwrap_or_else(|e| e.into_inner());
    for played in films.iter_mut().filter(|p| p.film.ptr_eq(&weak)) {
        played.memory = memory;
        let mb = if played.mobile { memory.1 } else { memory.0 };
        film.set_limit(crate::backend::film_share(mb));
    }
}

/// A live stream being played, as ExoPlayer reads it: a list and its pieces, at addresses of our own. Keyed by
/// its own number so several live panes can be kept at once.
struct Living { store: std::sync::Weak<crate::live_store::LiveStore>, memory: (u32, u32), mobile: bool }
static LIVE: LazyLock<Mutex<HashMap<u64, Living>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
const LIVE_HOST: &str = "http://live.jasktv.invalid/";

/// What ExoPlayer has open of one, by number: a list as it was then, or a piece.
enum Part { List(Vec<u8>), Piece(std::sync::Weak<crate::live_store::LiveStore>, u64) }
static PARTS: Mutex<std::collections::VecDeque<(i64, std::sync::Arc<Part>)>> = Mutex::new(std::collections::VecDeque::new());
/// Films count from 1.
const FIRST_PART: i64 = 1 << 40;

/// Has ExoPlayer read a live stream through `store`: the address to open.
pub(crate) fn play_live(store: &std::sync::Arc<crate::live_store::LiveStore>, memory: (u32, u32)) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let _ = LIVE.lock().unwrap_or_else(|e| e.into_inner()).insert(id, Living { store: std::sync::Arc::downgrade(store), memory, mobile: false });
    format!("{LIVE_HOST}{id}/live.m3u8")
}

/// Changes the memory a playing live stream may hold (MB on Wi-Fi and mobile data), applying its current network's share.
pub(crate) fn set_live_memory(store: &std::sync::Arc<crate::live_store::LiveStore>, memory: (u32, u32)) {
    let weak = std::sync::Arc::downgrade(store);
    let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    for l in live.values_mut().filter(|l| l.store.ptr_eq(&weak)) {
        l.memory = memory;
        let mb = if l.mobile { memory.1 } else { memory.0 };
        store.set_limit(crate::backend::film_share(mb));
    }
}

fn open_part(rest: &str) -> i64 {
    static NEXT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(FIRST_PART);
    let Some((id, name)) = rest.split_once('/') else { return 0 };
    let Ok(id) = id.parse::<u64>() else { return 0 };
    let store = {
        let live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(store) = live.get(&id).and_then(|l| l.store.upgrade()) else { return 0 };
        store
    };
    let part = match name.strip_suffix(".ts").and_then(|n| n.parse().ok()) {
        Some(n) => Part::Piece(std::sync::Arc::downgrade(&store), n),
        None => Part::List(store.list().into_bytes()),
    };
    let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut parts = PARTS.lock().unwrap_or_else(|e| e.into_inner());
    // Each live pane has a list and a piece or two open at once; nothing says when it's done with one.
    if parts.len() >= 16 * usize::from(crate::backend::LANES) { parts.pop_front(); }
    parts.push_back((number, std::sync::Arc::new(part)));
    number
}

fn part(id: i64) -> Option<std::sync::Arc<Part>> { PARTS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|p| p.0 == id).map(|p| p.1.clone()) }

/// Forgets those no longer played; once no live store is left, the parts ExoPlayer may still name go too.
pub(crate) fn drop_films() {
    let no_live = {
        let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        live.retain(|_, l| l.store.strong_count() > 0);
        live.is_empty()
    };
    if no_live { PARTS.lock().unwrap_or_else(|e| e.into_inner()).clear(); }
    FILMS.lock().unwrap_or_else(|e| e.into_inner()).retain(|f| f.film.strong_count() > 0);
}

fn film(id: i64) -> Option<std::sync::Arc<crate::film::Film>> {
    FILMS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|f| f.id == id).and_then(|f| f.film.upgrade())
}

/// What `Provider.kt` gets below 0: the end, an address that must be played some other way, a lost connection, and
/// from -100 down the server's status.
fn failure(why: crate::remote::Fail) -> i64 {
    match why {
        crate::remote::Fail::Unsupported => -2,
        crate::remote::Fail::Network => -3,
        crate::remote::Fail::Status(code) => -i64::from(code),
    }
}

/// The number of the film at an address, or 0 when it is to be read some other way.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_jasktv_rune_ProviderKt_providerOpen(env: Env, _class: *mut c_void, url: Obj) -> i64 {
    // SAFETY: Java calls this with its own environment and a live string.
    let url = unsafe {
        let j = Jni(env);
        let chars: unsafe extern "C" fn(Env, Obj, *mut u8) -> *const c_char = j.slot(GET_STRING_UTF_CHARS);
        let release: unsafe extern "C" fn(Env, Obj, *const c_char) = j.slot(RELEASE_STRING_UTF_CHARS);
        let p = chars(env, url, std::ptr::null_mut());
        if p.is_null() { return 0; }
        let s = CStr::from_ptr(p).to_str().ok().map(str::to_owned);
        release(env, url, p);
        s
    };
    if let Some(rest) = url.as_deref().and_then(|u| u.strip_prefix(LIVE_HOST)) { return open_part(rest); }
    let films = FILMS.lock().unwrap_or_else(|e| e.into_inner());
    url.and_then(|url| films.iter().rev().find(|f| f.url == url)).map_or(0, |f| f.id)
}

/// The film's size; 0 while it isn't known, below 0 a `failure`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_jasktv_rune_ProviderKt_providerHead(_env: Env, _class: *mut c_void, id: i64) -> i64 {
    if id >= FIRST_PART {
        return match part(id).as_deref() {
            Some(Part::List(text)) => text.len() as i64,
            Some(Part::Piece(store, n)) => match store.upgrade().ok_or(crate::remote::Fail::Network).and_then(|s| s.size(*n)) { Ok(size) => size.unwrap_or(0) as i64, Err(why) => failure(why) },
            None => -3,
        };
    }
    let Some(film) = film(id) else { return -3 };
    match film.head() {
        Ok(_) => film.size().map_or(0, |size| size as i64),
        Err(why) => failure(why),
    }
}

/// Bytes read into the direct buffer; 0 for none yet, -1 at the end, below that a `failure`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_jasktv_rune_ProviderKt_providerRead(env: Env, _class: *mut c_void, id: i64, at: i64, buffer: Obj, len: i32) -> i32 {
    let (film, part) = (film(id), part(id));
    if film.is_none() && part.is_none() { return -3; }
    // SAFETY: Java holds the buffer for the call, and the slice stays within its capacity.
    let into = unsafe {
        let j = Jni(env);
        let address: unsafe extern "C" fn(Env, Obj) -> *mut u8 = j.slot(GET_DIRECT_BUFFER_ADDRESS);
        let capacity: unsafe extern "C" fn(Env, Obj) -> i64 = j.slot(GET_DIRECT_BUFFER_CAPACITY);
        let (p, room) = (address(env, buffer), capacity(env, buffer));
        if p.is_null() || room <= 0 { return -3; }
        std::slice::from_raw_parts_mut(p, (len.max(0) as usize).min(room as usize))
    };
    if let Some(part) = part {
        let at = at.max(0) as usize;
        return match &*part {
            Part::List(text) => {
                let n = text.len().saturating_sub(at).min(into.len());
                into[..n].copy_from_slice(&text[at.min(text.len())..][..n]);
                if n == 0 { -1 } else { n as i32 }
            }
            Part::Piece(store, n) => match store.upgrade().ok_or(crate::remote::Fail::Network).and_then(|s| s.read(*n, at, into)) {
                Ok(crate::remote::Got::Bytes(n)) => n as i32,
                Ok(crate::remote::Got::Waiting) => 0,
                Ok(crate::remote::Got::End) => -1,
                Err(why) => failure(why) as i32,
            },
        };
    }
    let Some(film) = film else { return -3 };
    static SAID: Mutex<(u32, u32, bool)> = Mutex::new((0, 0, false));
    let got = match film.read(at.max(0) as u64, into) {
        Ok(crate::remote::Got::Bytes(n)) => n as i32,
        Ok(crate::remote::Got::Waiting) => 0,
        Ok(crate::remote::Got::End) => -1,
        Err(why) => failure(why) as i32,
    };
    let now = film.history();
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if *said != now || got < -1 {
        eprintln!("jasktv: provider connections={} jumps kept={} from disk={} at={at} got={got}", now.0, now.1, now.2);
        *said = now;
    }
    got
}

/// Where playback is, up to where ExoPlayer has read, and how long the film is (ms), and whether this is mobile data.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_jasktv_rune_ProviderKt_providerMark(_env: Env, _class: *mut c_void, position: i64, read_to: i64, duration: i64, mobile: u8) {
    {
        let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        for l in live.values_mut() {
            if (mobile != 0) == l.mobile { continue; }
            let Some(store) = l.store.upgrade() else { continue; };
            l.mobile = mobile != 0;
            let mb = if l.mobile { l.memory.1 } else { l.memory.0 };
            store.set_limit(crate::backend::film_share(mb));
        }
    }
    let mut films = FILMS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(played) = films.last_mut() else { return };
    let Some(film) = played.film.upgrade() else { return };
    let seconds = |ms: i64| ms.max(0) as f64 / 1000.0;
    if duration > 0 { film.mark(seconds(position), seconds(read_to), seconds(duration)); }
    if (mobile != 0) != played.mobile {
        played.mobile = mobile != 0;
        let mb = if played.mobile { played.memory.1 } else { played.memory.0 };
        film.set_limit(crate::backend::film_share(mb));
        eprintln!("jasktv: film memory {mb} MB, mobile data {}", played.mobile);
    }
}

/// Android is short of memory.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_jasktv_rune_ProviderKt_providerTrim(_env: Env, _class: *mut c_void) {
    crate::film::stop_growing();
    let live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    for s in live.values().filter_map(|l| l.store.upgrade()) { s.stop_growing(); }
}

unsafe fn vm_slot<T>(vm: Vm, slot: usize) -> T {
    // SAFETY: `vm` is a JavaVM* and `slot` is the index of the function whose signature `T` is (jni.h).
    unsafe { std::mem::transmute_copy::<*const c_void, T>(&*(*vm).add(slot)) }
}

/// This thread's JNIEnv, kept for the thread's life so a focus tick does not attach/detach again. When
/// `thread_env` did the attaching, Drop detaches it at thread exit; a thread Java already attached
/// (the main thread) is left attached, as it was found.
struct ThreadEnv { env: Env, vm: Vm, attached_here: bool }

impl Drop for ThreadEnv {
    fn drop(&mut self) {
        if !self.attached_here { return; }
        // SAFETY: `self.vm` is the JavaVM this thread attached to; DetachCurrentThread undoes that attach.
        unsafe {
            let detach: unsafe extern "C" fn(Vm) -> c_int = vm_slot(self.vm, VM_DETACH);
            detach(self.vm);
        }
    }
}

thread_local! {
    static THREAD_ENV: RefCell<Option<ThreadEnv>> = const { RefCell::new(None) };
}

/// This thread's JNIEnv, attaching it on first use.
fn thread_env() -> Result<Env, String> {
    let out = THREAD_ENV.try_with(|cell| {
        let mut slot = cell.borrow_mut();
        if let Some(t) = slot.as_ref() { return Ok(t.env); }
        let vm = java_vm() as Vm;
        if vm.is_null() { return Err("no JavaVM".into()); }
        // SAFETY: `vm` is the process JavaVM; on success either call writes this thread's valid `Env`.
        unsafe {
            let get_env: unsafe extern "C" fn(Vm, *mut Env, c_int) -> c_int = vm_slot(vm, VM_GET_ENV);
            let mut env: Env = std::ptr::null_mut();
            let attached_here = if get_env(vm, &mut env, JNI_VERSION_1_6) == 0 && !env.is_null() {
                false
            } else {
                let attach: unsafe extern "C" fn(Vm, *mut Env, *mut c_void) -> c_int = vm_slot(vm, VM_ATTACH);
                if attach(vm, &mut env, std::ptr::null_mut()) != 0 || env.is_null() { return Err("could not attach".into()); }
                true
            };
            *slot = Some(ThreadEnv { env, vm, attached_here });
            Ok(env)
        }
    });
    match out {
        Ok(r) => r,
        Err(_) => Err("JNIEnv cache unavailable".into()),
    }
}

// JaskActivity's class (held as a global ref) and its static method IDs, resolved once per process:
// global refs and jmethodIDs stay valid for the ART process lifetime and are usable from any attached
// thread, so a focus tick is one static call instead of a FindClass/class-loader/method-ID lookup chain.
#[derive(Clone, Copy)]
struct ActivityMethods { class: usize, play_nav_sound: usize, set_playing: usize, enter_pip: usize,
    match_frame_rate: usize, has_camera_permission: usize, request_camera_permission: usize }

static ACTIVITY_METHODS: Mutex<Option<ActivityMethods>> = Mutex::new(None);

fn cached_activity() -> Option<ActivityMethods> {
    let guard = ACTIVITY_METHODS.lock().unwrap_or_else(|e| e.into_inner());
    *guard
}

/// The cached `ActivityMethods`, resolving them through the app class loader on first use; a failed
/// resolution is not cached, so the next call retries.
unsafe fn activity_methods(j: &Jni) -> Result<ActivityMethods, String> {
    if let Some(m) = cached_activity() { return Ok(m); }
    // SAFETY: callers pass a `Jni` wrapping this thread's attached `Env` (from `thread_env`).
    unsafe {
        let class = load_activity_class(j)?;
        let ids: Result<[usize; 5], String> = (|| {
            Ok([
                j.static_method(class, c"playNavSound", c"(I)V")? as usize,
                j.static_method(class, c"setPlaying", c"(Z)V")? as usize,
                j.static_method(class, c"matchFrameRate", c"(F)Z")? as usize,
                j.static_method(class, c"hasCameraPermission", c"()Z")? as usize,
                j.static_method(class, c"requestCameraPermission", c"()V")? as usize,
            ])
        })();
        // Optional on its own: a missing enterPip (old Kotlin side) must not stop the methods above
        // from resolving. 0 means absent; static_method clears any pending JNI exception on failure.
        let enter_pip = j.static_method(class, c"enterPip", c"()V").map(|p| p as usize).unwrap_or(0);
        let ids = match ids {
            Ok(v) => v,
            Err(e) => { j.drop_local(class); return Err(e); }
        };
        let new_global: unsafe extern "C" fn(Env, Obj) -> Obj = j.slot(NEW_GLOBAL_REF);
        let global = new_global(j.0, class);
        let checked = j.check("NewGlobalRef");
        j.drop_local(class);
        checked?;
        if global.is_null() { return Err("NewGlobalRef gave nothing".into()); }
        let m = ActivityMethods { class: global as usize, play_nav_sound: ids[0], set_playing: ids[1], enter_pip,
            match_frame_rate: ids[2], has_camera_permission: ids[3], request_camera_permission: ids[4] };
        let mut guard = ACTIVITY_METHODS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = *guard {
            // Another thread resolved first; this thread's extra global ref goes away again.
            drop(guard);
            j.drop_global(global);
            return Ok(existing);
        }
        *guard = Some(m);
        Ok(m)
    }
}

/// Loads `app.jasktv.rune.JaskActivity` as a local ref through the application's class loader (an attached
/// native thread sees only the system classes, so its own class comes from that loader).
unsafe fn load_activity_class(j: &Jni) -> Result<Obj, String> {
    // SAFETY: `j` wraps an attached `Env`; every local ref made here is dropped before returning.
    unsafe {
        let app = current_application(j)?;
        let loader = match j.call_object(app, c"getClassLoader", c"()Ljava/lang/ClassLoader;", &[]) {
            Ok(v) => v,
            Err(e) => { j.drop_local(app); return Err(e); }
        };
        let name = j.string(c"app.jasktv.rune.JaskActivity");
        if name.is_null() {
            let e = j.check("JaskActivity name").err().unwrap_or_else(|| "JaskActivity name gave nothing".into());
            j.drop_local(loader);
            j.drop_local(app);
            return Err(e);
        }
        let class = j.call_object(loader, c"loadClass", c"(Ljava/lang/String;)Ljava/lang/Class;", &[JValue { l: name }]);
        j.drop_local(name);
        j.drop_local(loader);
        j.drop_local(app);
        class
    }
}

/// Read once before starting the embedded core, including on an already signed-in install.
pub(crate) fn identify_client() {
    let identity = with_activity_env(|j, m| unsafe {
        let class = m.class as Obj;
        let method = j.static_method(class, c"deviceIdentity", c"()Ljava/lang/String;")?;
        let value = j.call_static_object_id(class, method, c"deviceIdentity", &[])?;
        j.string_value(value)
    });
    if let Some((kind, name)) = identity.as_deref().ok().and_then(|s| s.split_once('\n')) {
        let (name, install) = name.split_once('\n').unwrap_or((name, ""));
        jasktv_core::set_android_client(kind, name, install);
    } else {
        let kind = if characteristics_tv() { "tv" } else { "phone" };
        jasktv_core::set_android_client(kind, &system_property("ro.product.model").unwrap_or_default(), "");
    }
}

/// Runs `f` with this thread's `JNIEnv` and JaskActivity's cached class/method IDs.
fn with_activity_env<R>(f: impl FnOnce(&Jni, ActivityMethods) -> Result<R, String>) -> Result<R, String> {
    let env = thread_env()?;
    let j = Jni(env);
    // SAFETY: `env` is this thread's attached JNIEnv, kept alive by `THREAD_ENV` for the thread's life.
    let m = unsafe { activity_methods(&j) }?;
    f(&j, m)
}

// ---------------------------------------------------------------------------------------------------------------
// ExoPlayer (src/exo.rs + android/src/ExoHost.kt): JaskActivity's companion statics, resolved
// lazily into their own cache (separate from ActivityMethods above so a host problem can never
// break setPlaying/matchFrameRate; resolution failure is not cached and surfaces as an Exo open
// error, never a fallback engine). Control calls are fire-and-forget posts to the Android main
// thread inside Kotlin (ExoPlayer is main-thread only); snapshot/tracks reads return @Volatile
// cached strings the host republishes, so they are safe and cheap from the UI thread. Every
// mutating call carries its pane slot and the opener's generation: close with a stale generation
// is ignored in Kotlin, which makes `p.video = Some(backend::open(..))` (new open evaluated
// before the old backend drops) safe, and one slot's close never touches another slot.

#[derive(Clone, Copy)]
struct ExoMethods { class: usize, exo_open: usize, exo_close: usize, exo_close_all: usize, exo_set_playing: usize,
    exo_seek: usize, exo_set_speed: usize, exo_set_volume: usize, exo_set_fill: usize,
    exo_select_track: usize, exo_snapshot: usize, exo_tracks: usize, exo_set_subtitles: usize,
    exo_set_audible: usize, exo_set_bounds: usize, exo_reset_bounds: usize, exo_set_memory: usize }

static EXO_METHODS: Mutex<Option<ExoMethods>> = Mutex::new(None);

/// Whether the Kotlin host has this slot (its `EXO_SLOTS`, matching `backend::LANES`).
fn known_slot(slot: u8) -> bool { usize::from(slot) < usize::from(crate::backend::LANES) }

#[cfg(test)]
static EXO_CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The cached `ExoMethods`, resolving them through the app class loader on first use; a failed
/// resolution is not cached, so a missing host is reported as an open failure.
unsafe fn exo_methods(j: &Jni) -> Result<ExoMethods, String> {
    if let Some(m) = *EXO_METHODS.lock().unwrap_or_else(|e| e.into_inner()) { return Ok(m); }
    // SAFETY: callers pass a `Jni` wrapping this thread's attached `Env` (from `thread_env`).
    unsafe {
        let class = load_activity_class(j)?;
        let ids: Result<[usize; 16], String> = (|| {
            Ok([
                j.static_method(class, c"exoOpen", c"(IILjava/lang/String;Ljava/lang/String;JZLjava/lang/String;ILjava/lang/String;ZZF)V")? as usize,
                j.static_method(class, c"exoClose", c"(II)V")? as usize,
                j.static_method(class, c"exoCloseAll", c"()V")? as usize,
                j.static_method(class, c"exoSetPlaying", c"(IIZ)V")? as usize,
                j.static_method(class, c"exoSeek", c"(IIJ)V")? as usize,
                j.static_method(class, c"exoSetSpeed", c"(IIF)V")? as usize,
                j.static_method(class, c"exoSetVolume", c"(IIF)V")? as usize,
                j.static_method(class, c"exoSetFill", c"(IIZ)V")? as usize,
                j.static_method(class, c"exoSelectTrack", c"(IIIII)V")? as usize,
                j.static_method(class, c"exoSnapshot", c"(I)Ljava/lang/String;")? as usize,
                j.static_method(class, c"exoTracks", c"(I)Ljava/lang/String;")? as usize,
                j.static_method(class, c"exoSetSubtitles", c"(IIIFFF)V")? as usize,
                j.static_method(class, c"exoSetAudible", c"(IIZF)V")? as usize,
                j.static_method(class, c"exoSetBounds", c"(IFFFF)V")? as usize,
                j.static_method(class, c"exoResetBounds", c"(I)V")? as usize,
                j.static_method(class, c"exoSetMemory", c"(IJJJJJJ)V")? as usize,
            ])
        })();
        let ids = match ids {
            Ok(v) => v,
            Err(e) => { j.drop_local(class); return Err(e); }
        };
        let new_global: unsafe extern "C" fn(Env, Obj) -> Obj = j.slot(NEW_GLOBAL_REF);
        let global = new_global(j.0, class);
        let checked = j.check("NewGlobalRef");
        j.drop_local(class);
        checked?;
        if global.is_null() { return Err("NewGlobalRef gave nothing".into()); }
        let m = ExoMethods { class: global as usize, exo_open: ids[0], exo_close: ids[1], exo_close_all: ids[2], exo_set_playing: ids[3],
            exo_seek: ids[4], exo_set_speed: ids[5], exo_set_volume: ids[6], exo_set_fill: ids[7],
            exo_select_track: ids[8], exo_snapshot: ids[9], exo_tracks: ids[10], exo_set_subtitles: ids[11],
            exo_set_audible: ids[12], exo_set_bounds: ids[13], exo_reset_bounds: ids[14], exo_set_memory: ids[15] };
        let mut guard = EXO_METHODS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = *guard {
            drop(guard);
            j.drop_global(global);
            return Ok(existing);
        }
        *guard = Some(m);
        Ok(m)
    }
}

/// Runs `f` with this thread's `JNIEnv` and the cached Exo method IDs (see `with_activity_env`).
fn with_exo_env<R>(f: impl FnOnce(&Jni, ExoMethods) -> Result<R, String>) -> Result<R, String> {
    #[cfg(test)]
    EXO_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let env = thread_env()?;
    let j = Jni(env);
    // SAFETY: `env` is this thread's attached JNIEnv, kept alive by `THREAD_ENV` for the thread's life.
    let m = unsafe { exo_methods(&j) }?;
    f(&j, m)
}

/// Opens `url` in the Exo host for pane slot `slot` under generation `generation` (see the section note). `audio_lang`
/// is a BCP-47-ish language ("en") or "" for the file default; `subs_mode` is the Settings subtitles choice (0 off,
/// 1 English, 2 English when the audio is not English); `headers` is `k=v` lines ("" for none); `fill` is the Settings
/// fill preference (true = crop-to-fill ZOOM, false = FIT letterbox); `audible`/`volume` are the pane's sound state.
pub(crate) fn exo_open_slot(slot: u8, generation: i32, url: &str, user_agent: &str, start_ms: i64, is_live: bool,
    audio_lang: &str, subs_mode: i32, headers: &str, fill: bool, audible: bool, volume: f32) -> Result<(), String> {
    if !known_slot(slot) { return Err(crate::t!("bad slot").to_string()); }
    with_exo_env(|j, m| unsafe {
        let (u, ua, al, hd) = (CString::new(url).map_err(|_| crate::t!("bad url"))?, CString::new(user_agent).map_err(|_| crate::t!("bad ua"))?,
            CString::new(audio_lang).map_err(|_| crate::t!("bad lang"))?, CString::new(headers).map_err(|_| crate::t!("bad headers"))?);
        let (su, sua, sal, shd) = (j.string(&u), j.string(&ua), j.string(&al), j.string(&hd));
        let r = j.call_static_void_id(m.class as Obj, m.exo_open as *mut c_void, c"exoOpen", &[
            JValue { i: i32::from(slot) }, JValue { i: generation }, JValue { l: su }, JValue { l: sua }, JValue { j: start_ms },
            JValue { z: is_live as u8 }, JValue { l: sal }, JValue { i: subs_mode }, JValue { l: shd },
            JValue { z: fill as u8 }, JValue { z: audible as u8 }, JValue { f: volume }]);
        for o in [su, sua, sal, shd] { j.drop_local(o); }
        r
    })
}

/// Closes slot `slot`'s current item, but only when `generation` is still its current generation
/// (a newer open has already replaced it otherwise, and this close is stale).
pub(crate) fn exo_close_slot(slot: u8, generation: i32) {
    let r = with_exo_env(|j, m| unsafe {
        j.call_static_void_id(m.class as Obj, m.exo_close as *mut c_void, c"exoClose",
            &[JValue { i: i32::from(slot) }, JValue { i: generation }])
    });
    if let Err(e) = r { eprintln!("jasktv: exo close not delivered ({e})"); }
}

/// Closes every slot's current item, keeping the hosts attached and their players warm, and forgets every slot's bounds.
pub(crate) fn exo_close_all() {
    let r = with_exo_env(|j, m| unsafe {
        j.call_static_void_id(m.class as Obj, m.exo_close_all as *mut c_void, c"exoCloseAll", &[])
    });
    if let Err(e) = r { eprintln!("jasktv: exo close all not delivered ({e})"); }
}

/// All mutating commands carry the pane slot and the caller's generation first: the Kotlin host ignores any whose
/// generation is not that slot's currently open one, so a stale opener (recovery/reopen overlap) can never
/// play/seek/reconfigure the item a newer opener replaced.
pub(crate) fn exo_set_playing_slot(slot: u8, generation: i32, on: bool) {
    let r = with_exo_env(|j, m| unsafe {
        j.call_static_void_id(m.class as Obj, m.exo_set_playing as *mut c_void, c"exoSetPlaying",
            &[JValue { i: i32::from(slot) }, JValue { i: generation }, JValue { z: on as u8 }])
    });
    if let Err(e) = r { eprintln!("jasktv: exo play/pause not delivered ({e})"); }
}

pub(crate) fn exo_seek_ms_slot(slot: u8, generation: i32, ms: i64) {
    let r = with_exo_env(|j, m| unsafe {
        j.call_static_void_id(m.class as Obj, m.exo_seek as *mut c_void, c"exoSeek",
            &[JValue { i: i32::from(slot) }, JValue { i: generation }, JValue { j: ms }])
    });
    if let Err(e) = r { eprintln!("jasktv: exo seek not delivered ({e})"); }
}

pub(crate) fn exo_set_speed_slot(slot: u8, generation: i32, speed: f32) {
    let r = with_exo_env(|j, m| unsafe {
        j.call_static_void_id(m.class as Obj, m.exo_set_speed as *mut c_void, c"exoSetSpeed",
            &[JValue { i: i32::from(slot) }, JValue { i: generation }, JValue { f: speed }])
    });
    if let Err(e) = r { eprintln!("jasktv: exo speed not delivered ({e})"); }
}

pub(crate) fn exo_set_volume_slot(slot: u8, generation: i32, volume: f32) {
    let r = with_exo_env(|j, m| unsafe {
        j.call_static_void_id(m.class as Obj, m.exo_set_volume as *mut c_void, c"exoSetVolume",
            &[JValue { i: i32::from(slot) }, JValue { i: generation }, JValue { f: volume }])
    });
    if let Err(e) = r { eprintln!("jasktv: exo volume not delivered ({e})"); }
}

/// Only the chosen pane is audible: it takes audio focus and its volume; others mute and let focus go.
pub(crate) fn exo_set_audible(slot: u8, generation: i32, on: bool, volume: f32) {
    if !known_slot(slot) { return; }
    let r = with_exo_env(|j, m| unsafe {
        j.call_static_void_id(m.class as Obj, m.exo_set_audible as *mut c_void, c"exoSetAudible",
            &[JValue { i: i32::from(slot) }, JValue { i: generation }, JValue { z: on as u8 }, JValue { f: volume }])
    });
    if let Err(e) = r { eprintln!("jasktv: exo sound not delivered ({e})"); }
}

/// Sets one pane host's fractional frame rectangle `[x, y, w, h]` for Multiview; JaskActivity turns it into pixels
/// under RuneView. An unknown slot is ignored.
#[allow(dead_code)] // called by the Multiview UI when its panes are laid out
pub(crate) fn exo_set_bounds(slot: u8, x: f32, y: f32, w: f32, h: f32) {
    if !known_slot(slot) { return; }
    let r = with_exo_env(|j, m| unsafe {
        j.call_static_void_id(m.class as Obj, m.exo_set_bounds as *mut c_void, c"exoSetBounds",
            &[JValue { i: i32::from(slot) }, JValue { f: x }, JValue { f: y }, JValue { f: w }, JValue { f: h }])
    });
    if let Err(e) = r { eprintln!("jasktv: exo bounds not delivered ({e})"); }
}

/// Forgets one slot's bounds so its host fills the frame again (a fresh open, not a retry); an unknown slot is ignored.
pub(crate) fn exo_reset_bounds(slot: u8) {
    if !known_slot(slot) { return; }
    let r = with_exo_env(|j, m| unsafe {
        j.call_static_void_id(m.class as Obj, m.exo_reset_bounds as *mut c_void, c"exoResetBounds", &[JValue { i: i32::from(slot) }])
    });
    if let Err(e) = r { eprintln!("jasktv: exo bounds reset not delivered ({e})"); }
}

/// Sets one slot ExoHost's PlayerMemory caps to its share of `memory` MB (non-mobile, mobile data), in bytes:
/// alone, beside a Rust-held stream, and total (see `backend::exo_memory`). An unknown slot is ignored.
pub(crate) fn exo_set_memory_slot(slot: u8, memory: (u32, u32)) {
    if !known_slot(slot) { return; }
    let (wa, wb) = crate::backend::exo_memory(memory.0);
    let (ma, mb) = crate::backend::exo_memory(memory.1);
    let (wt, mt) = (u64::from(memory.0) << 20, u64::from(memory.1) << 20);
    #[cfg(test)]
    EXO_MEMORY_CALLS.lock().unwrap_or_else(|e| e.into_inner()).push((slot, wa as i64, wb as i64, wt as i64, ma as i64, mb as i64, mt as i64));
    let r = with_exo_env(|j, m| unsafe {
        j.call_static_void_id(m.class as Obj, m.exo_set_memory as *mut c_void, c"exoSetMemory", &[
            JValue { i: i32::from(slot) }, JValue { j: wa as i64 }, JValue { j: wb as i64 }, JValue { j: wt as i64 },
            JValue { j: ma as i64 }, JValue { j: mb as i64 }, JValue { j: mt as i64 }])
    });
    if let Err(e) = r { eprintln!("jasktv: exo memory not delivered ({e})"); }
}

#[cfg(test)]
static EXO_MEMORY_CALLS: Mutex<Vec<(u8, i64, i64, i64, i64, i64, i64)>> = Mutex::new(Vec::new());

#[cfg(test)]
pub(crate) fn test_exo_memory_calls() -> Vec<(u8, i64, i64, i64, i64, i64, i64)> {
    EXO_MEMORY_CALLS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The Settings fill preference: true crops to fill (ZOOM), false letterboxes (FIT).
pub(crate) fn exo_set_fill_slot(slot: u8, generation: i32, fill: bool) {
    let r = with_exo_env(|j, m| unsafe {
        j.call_static_void_id(m.class as Obj, m.exo_set_fill as *mut c_void, c"exoSetFill",
            &[JValue { i: i32::from(slot) }, JValue { i: generation }, JValue { z: fill as u8 }])
    });
    if let Err(e) = r { eprintln!("jasktv: exo fill not delivered ({e})"); }
}

/// Selects a track: `kind` 1 audio / 2 text (the Rust track rows' kinds), `group`/`index` the
/// Media3 group and in-group indices; `group < 0` disables that kind (subtitles off).
pub(crate) fn exo_select_track_slot(slot: u8, generation: i32, kind: i32, group: i32, index: i32) {
    let r = with_exo_env(|j, m| unsafe {
        j.call_static_void_id(m.class as Obj, m.exo_select_track as *mut c_void, c"exoSelectTrack",
            &[JValue { i: i32::from(slot) }, JValue { i: generation }, JValue { i: kind }, JValue { i: group }, JValue { i: index }])
    });
    if let Err(e) = r { eprintln!("jasktv: exo track select not delivered ({e})"); }
}

/// The six arguments of `ExoHost.exoSetSubtitles`: slot, generation, how much later in ms, and a picture's scale, lift and clear.
fn exo_subtitle_args(slot: u8, generation: i32, how: crate::subs::How) -> [JValue; 6] {
    [JValue { i: i32::from(slot) }, JValue { i: generation }, JValue { i: how.later_ms }, JValue { f: how.scale }, JValue { f: how.lift }, JValue { f: how.clear }]
}

/// How much later subtitles are, and what becomes of pictures (`subs::How`; `SubtitleSettings` in Subtitles.kt).
pub(crate) fn exo_set_subtitles_slot(slot: u8, generation: i32, how: crate::subs::How) {
    let r = with_exo_env(|j, m| unsafe {
        j.call_static_void_id(m.class as Obj, m.exo_set_subtitles as *mut c_void, c"exoSetSubtitles", &exo_subtitle_args(slot, generation, how))
    });
    if let Err(e) = r { eprintln!("jasktv: exo subtitles not delivered ({e})"); }
}

/// A string Java passed in, copied.
fn passed(env: Env, text: Obj) -> String {
    if text.is_null() { return String::new(); }
    // SAFETY: Java calls the exports below with its own environment and live strings.
    unsafe {
        let j = Jni(env);
        let chars: unsafe extern "C" fn(Env, Obj, *mut u8) -> *const c_char = j.slot(GET_STRING_UTF_CHARS);
        let release: unsafe extern "C" fn(Env, Obj, *const c_char) = j.slot(RELEASE_STRING_UTF_CHARS);
        let p = chars(env, text, std::ptr::null_mut());
        if p.is_null() { return String::new(); }
        let s = crate::subs::from_java(CStr::from_ptr(p).to_bytes());
        release(env, text, p);
        s
    }
}

/// The styles of an ASS track, by the number its lines come with.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_jasktv_rune_SubtitlesKt_subtitleScript(env: Env, _class: *mut c_void, id: c_int, head: Obj) {
    crate::exo::subtitle_script(id, &passed(env, head));
}

/// The text subtitles that are up now: "script<tab>event" a line, the script 0 for text that has none; empty for none.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_jasktv_rune_SubtitlesKt_subtitlesShown(env: Env, _class: *mut c_void, generation: c_int, at_ms: c_int, lines: Obj) {
    crate::exo::subtitles_shown(generation, f64::from(at_ms) / 1000.0, &passed(env, lines));
}

/// Slot `slot`'s cached snapshot line ("" when unavailable or the slot is unknown). Format (pipe-separated, see
/// src/exo.rs `Snapshot::parse`): generation|posMs|durMs|bufMs|state|isPlaying|playWhenReady|firstFrame|
/// videoW|videoH|hdr|rendered|dropped|fpsMilli|declaredFpsMilli|speedMilli|bytesLoaded|vBitrate|aBitrate|
/// errorCode|errorText|videoCodec|audioCodec
pub(crate) fn exo_snapshot_slot(slot: u8) -> String {
    if !known_slot(slot) { return String::new(); }
    with_exo_env(|j, m| unsafe {
        let o = j.call_static_object_id(m.class as Obj, m.exo_snapshot as *mut c_void, c"exoSnapshot", &[JValue { i: i32::from(slot) }])?;
        j.string_value(o)
    }).unwrap_or_default()
}

/// Slot `slot`'s cached track list ("" for none, or an unknown slot): one line per track,
/// `kind|group|index|selected|supported|lang|label|selectionFlags|picture` (label has `|`/`\n`
/// sanitised by Kotlin, and is the file's own title of a subtitle track; selectionFlags is Media3
/// `Format.selectionFlags`, field 8; picture is 1 for subtitles that are pictures).
pub(crate) fn exo_tracks_slot(slot: u8) -> String {
    if !known_slot(slot) { return String::new(); }
    with_exo_env(|j, m| unsafe {
        let o = j.call_static_object_id(m.class as Obj, m.exo_tracks as *mut c_void, c"exoTracks", &[JValue { i: i32::from(slot) }])?;
        j.string_value(o)
    }).unwrap_or_default()
}

/// `ActivityThread.currentApplication()`.
unsafe fn current_application(j: &Jni) -> Result<Obj, String> {
    unsafe {
        let find: unsafe extern "C" fn(Env, *const c_char) -> Obj = j.slot(FIND_CLASS);
        let thread = find(j.0, c"android/app/ActivityThread".as_ptr());
        j.check("ActivityThread")?;
        let get_static: unsafe extern "C" fn(Env, Obj, *const c_char, *const c_char) -> *mut c_void = j.slot(GET_STATIC_METHOD_ID);
        let current = get_static(j.0, thread, c"currentApplication".as_ptr(), c"()Landroid/app/Application;".as_ptr());
        j.check("currentApplication")?;
        let call_static: unsafe extern "C" fn(Env, Obj, *mut c_void, *const JValue) -> Obj = j.slot(CALL_STATIC_OBJECT_METHOD_A);
        let app = call_static(j.0, thread, current, std::ptr::null());
        j.check("currentApplication()")?;
        j.drop_local(thread);
        if app.is_null() { return Err("no Application yet".into()); }
        Ok(app)
    }
}

#[repr(C)]
struct Tm { sec: c_int, min: c_int, hour: c_int, mday: c_int, mon: c_int, year: c_int, wday: c_int, yday: c_int, isdst: c_int, gmtoff: c_long, zone: *const c_char }

unsafe extern "C" {
    fn localtime_r(t: *const c_long, out: *mut Tm) -> *mut Tm;
}

/// Minutes since local midnight, `offset` seconds from now (bionic reads the device's time zone).
pub fn local_minutes(offset: i64) -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let t = (now + offset) as c_long;
    let mut tm: Tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call.
    if unsafe { localtime_r(&t, &mut tm) }.is_null() { return (now + offset).div_euclid(60).rem_euclid(1440); }
    (tm.hour * 60 + tm.min) as i64
}

/// The local time `seconds` from now ("9:41 PM"), as the Windows build shows it.
pub fn wall_time(seconds: f64) -> String {
    let minutes = local_minutes(seconds.max(0.0) as i64);
    let hour = minutes / 60;
    format!("{}:{:02} {}", (hour + 11) % 12 + 1, minutes % 60, if hour < 12 { "AM" } else { "PM" })
}

#[cfg(test)]
mod tests {
    use super::{allow01, allow_count, FIRST_PART, LIVE, LIVE_HOST, Part, drop_films, open_part, part, play_live};
    use std::sync::Arc;

    #[test]
    fn two_live_stores_keep_their_own_lists_and_pieces() {
        let s1 = Arc::new(crate::live_store::LiveStore::open("http://127.0.0.1:9/a.m3u8", "t", 64 << 20));
        let s2 = Arc::new(crate::live_store::LiveStore::open("http://127.0.0.1:9/b.m3u8", "t", 64 << 20));
        let id_of = |u: &str| u.strip_prefix(LIVE_HOST).and_then(|r| r.split_once('/')).and_then(|(id, _)| id.parse::<u64>().ok()).unwrap();
        let id1 = id_of(&play_live(&s1, (1, 1)));
        let id2 = id_of(&play_live(&s2, (1, 1)));
        assert_ne!(id1, id2);
        let l1 = open_part(&format!("{id1}/live.m3u8"));
        let p1 = open_part(&format!("{id1}/3.ts"));
        let l2 = open_part(&format!("{id2}/live.m3u8"));
        let p2 = open_part(&format!("{id2}/4.ts"));
        assert!(l1 >= FIRST_PART && l2 >= FIRST_PART && l1 != l2);
        assert!(matches!(part(l1).as_deref(), Some(Part::List(text)) if text.starts_with(b"#EXTM3U")));
        assert!(matches!(part(l2).as_deref(), Some(Part::List(text)) if text.starts_with(b"#EXTM3U")));
        match part(p1).as_deref() {
            Some(Part::Piece(weak, n)) => { assert_eq!(*n, 3); assert!(weak.upgrade().is_some_and(|s| Arc::ptr_eq(&s, &s1))); }
            _ => panic!("no piece for the first live store"),
        }
        match part(p2).as_deref() {
            Some(Part::Piece(weak, n)) => { assert_eq!(*n, 4); assert!(weak.upgrade().is_some_and(|s| Arc::ptr_eq(&s, &s2))); }
            _ => panic!("no piece for the second live store"),
        }
        assert_eq!(open_part("999999999/live.m3u8"), 0);
        assert_eq!(open_part("not-a-number/live.m3u8"), 0);
        // Dropping one pane's store and tidying keeps the other pane's live store open.
        drop(s1);
        drop_films();
        assert_eq!(open_part(&format!("{id1}/live.m3u8")), 0);
        assert!(open_part(&format!("{id2}/live.m3u8")) >= FIRST_PART);
        {
            let live = LIVE.lock().unwrap();
            assert!(!live.contains_key(&id1) && live.contains_key(&id2));
        }
        drop(s2);
        drop_films();
        assert!(LIVE.lock().unwrap().is_empty());
    }

    #[test]
    fn the_exo_subtitle_payload_carries_the_lookup_timing_at_zero_and_minus_500() {
        let at = 12.345;
        assert_eq!(crate::subs::asked(at, 0), at, "zero timing leaves the cue unchanged at the boundary");
        assert_eq!(crate::subs::asked(at, -500), at + 0.5, "500 ms earlier moves the lookup half a second later");
        let how = crate::subs::How { later_ms: -500, scale: 1.55, lift: 0.1, clear: 0.2, ..Default::default() };
        let args = super::exo_subtitle_args(1, 7, how);
        // SAFETY: each field is the one exoSetSubtitles takes in that slot; the union bits are read as written.
        unsafe {
            assert_eq!((args[0].i, args[1].i, args[2].i), (1, 7, -500), "slot, generation and later_ms");
            assert_eq!((args[3].f, args[4].f, args[5].f), (1.55, 0.1, 0.2), "picture scale, lift and clear");
        }
        let zero = super::exo_subtitle_args(0, 2, crate::subs::How::default());
        // SAFETY: the fields are the integers and floats written by exo_subtitle_args above.
        unsafe { assert_eq!((zero[0].i, zero[1].i, zero[2].i), (0, 2, 0), "a fresh How is zero timing"); }
    }

    #[test]
    fn an_unknown_slot_never_reaches_the_host() {
        use std::sync::atomic::Ordering::Relaxed;
        let before = super::EXO_CALLS.load(Relaxed);
        assert_eq!(super::exo_tracks_slot(4), "");
        assert_eq!(super::exo_snapshot_slot(255), "");
        assert!(super::exo_open_slot(4, 1, "", "", 0, false, "", 0, "", false, false, 0.0).is_err());
        super::exo_set_audible(4, 1, true, 0.5);
        super::exo_set_bounds(9, 0.0, 0.0, 1.0, 1.0);
        super::exo_reset_bounds(4);
        super::exo_set_memory_slot(4, (32, 24));
        assert_eq!(super::EXO_CALLS.load(Relaxed), before, "an unknown slot asked the host");
        // A known slot does go to the host, even with no JavaVM in a host test (the answer is then empty).
        assert_eq!(super::exo_tracks_slot(0), "");
        assert!(super::EXO_CALLS.load(Relaxed) > before);
    }

    #[test]
    fn allow01_accepts_only_explicit_0_or_1() {
        assert_eq!(allow01("0"), Some("0"));
        assert_eq!(allow01("1"), Some("1"));
        assert_eq!(allow01(" 1 "), Some("1"));
        assert_eq!(allow01("true"), None);
        assert_eq!(allow01("2"), None);
        assert_eq!(allow01(""), None);
        assert_eq!(allow01("1;evil"), None);
    }

    #[test]
    fn allow_count_range_checks_and_canonicalizes() {
        assert_eq!(allow_count("0", 1024).as_deref(), Some("0"));
        assert_eq!(allow_count(" 12 ", 1024).as_deref(), Some("12"));
        assert_eq!(allow_count("1024", 1024).as_deref(), Some("1024"));
        assert_eq!(allow_count("1025", 1024), None);
        assert_eq!(allow_count("-1", 1024), None);
        assert_eq!(allow_count("1.5", 1024), None);
        assert_eq!(allow_count("99999999999999999999", 1024), None); // overflow: ignored
    }
}
