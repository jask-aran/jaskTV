//! How long the app took to open, as one log line per launch: `jasktv: opened …`, each step in milliseconds from when
//! the process started. Rune marks its own steps (window, text, first frame, GPU) in `rune::marks`; this adds the
//! app's: settings read, core up, saved Home read and shown, pictures in. `JASKTV_STARTUP=1` (Android:
//! `setprop debug.jasktv.startup 1`) prints every step Rune knows as well.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

static BEGAN: OnceLock<Instant> = OnceLock::new();
static DONE: AtomicBool = AtomicBool::new(false);
/// Set when the first artwork has arrived; `DONE` also ends the wait when the launch times out.
static PICTURED: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
thread_local! { static TEST_READY: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) }; }

/// The app's steps, in the order they are printed.
const STEPS: [(&str, &str); 13] = [
    ("app.main", "main"), ("app.prefs", "settings"), ("app.setup", "setup"), ("app.core", "core up"), ("app.setup.done", "set up"),
    ("app.home.read", "Home read"), ("window.shown", "window"), ("frame.first.presented", "first frame"), ("app.home.built", "Home built"),
    ("app.core.ready", "core answering"), ("app.art.first", "first picture"), ("gpu.window.handed", "GPU drawing"),
    ("app.home.whole", "Home whole"),
];

/// First thing in `start`: the clock starts at the process's own start, not here.
pub fn begin() {
    BEGAN.get_or_init(|| Instant::now().checked_sub(process_age()).unwrap_or_else(Instant::now));
    if verbose() { rune::marks::record_spans(); }
    rune::marks::mark("app.main");
    // Pictures that never come (no network) still leave a line.
    let _ = std::thread::Builder::new().name("jasktv-opened".into()).stack_size(128 << 10).spawn(|| {
        std::thread::sleep(Duration::from_secs(20));
        report("not whole after 20 s; ");
    });
}

pub fn mark(step: &'static str) {
    if !DONE.load(Ordering::Relaxed) {
        if step == "app.art.first" { PICTURED.store(true, Ordering::Relaxed); }
        rune::marks::mark(step);
    }
}

/// Whether the first picture has arrived, or the launch is no longer being timed: work that can wait for it starts after.
#[cfg_attr(any(target_arch = "wasm32", target_os = "android"), allow(dead_code))]
pub fn ready() -> bool {
    #[cfg(test)]
    {
        if let Some(on) = TEST_READY.with(|c| c.get()) { return on; }
    }
    PICTURED.load(Ordering::Relaxed) || DONE.load(Ordering::Relaxed)
}

#[cfg(test)]
pub(crate) fn set_ready_for_test(on: Option<bool>) { TEST_READY.with(|c| c.set(on)); }

/// Whether a desktop glance may ask core now: a window waits for its first picture, a tray with no window has none to wait for.
#[cfg_attr(any(target_arch = "wasm32", target_os = "android"), allow(dead_code))]
pub fn glance_ready(windowless: bool) -> bool { windowless || ready() }

/// Whether the launch is still being timed: what poll and the view ask before looking at pictures.
pub fn open() -> bool { !DONE.load(Ordering::Relaxed) }

/// The first moments, until Home is whole (two seconds at most: by then somebody may be scrolling).
pub fn opening(clock: f64) -> bool { clock < 2.0 && open() }

/// Home stands with every picture on screen: the launch is over.
pub fn whole() {
    if !open() { return; }
    rune::marks::mark("app.home.whole");
    report("");
}

fn report(note: &str) {
    if DONE.swap(true, Ordering::SeqCst) { return; }
    let Some(began) = BEGAN.get() else { return };
    let marks = rune::marks::marks();
    let ms = |at: &Instant| at.saturating_duration_since(*began).as_millis();
    let mut steps: Vec<_> = STEPS.iter().filter_map(|(k, label)| Some((*label, ms(&marks.iter().find(|m| m.0 == *k)?.1)))).collect();
    steps.sort_by_key(|s| s.1);
    let line: Vec<_> = steps.iter().map(|(l, t)| format!("{l} {t}")).collect();
    eprintln!("jasktv: opened ({note}ms from process start) {}", line.join(", "));
    if verbose() {
        let mut all: Vec<_> = marks.iter().map(|(n, at)| (ms(at), *n)).collect();
        all.sort();
        for (t, n) in all { eprintln!("jasktv-startup {t:>6} {n}"); }
        for (n, v) in rune::marks::metrics() { eprintln!("jasktv-startup metric {n} {v}"); }
        for (n, v) in rune::marks::notes() { eprintln!("jasktv-startup note {n} {v}"); }
    }
}

fn verbose() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        #[cfg(target_os = "android")]
        if crate::android::system_property("debug.jasktv.startup").is_some_and(|v| v == "1") { return true; }
        std::env::var("JASKTV_STARTUP").is_ok_and(|v| v == "1")
    })
}

/// How long this process has existed.
#[cfg(windows)]
fn process_age() -> Duration {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::{SystemInformation::GetSystemTimePreciseAsFileTime, Threading::{GetCurrentProcess, GetProcessTimes}};
    let n = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
    let (mut made, mut a, mut b, mut c) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: plain queries on this process, into the values above.
    unsafe {
        if GetProcessTimes(GetCurrentProcess(), &mut made, &mut a, &mut b, &mut c).is_err() { return Duration::ZERO; }
        Duration::from_nanos(n(GetSystemTimePreciseAsFileTime()).saturating_sub(n(made)) * 100)
    }
}

/// macOS has no /proc: the first marks read from zero.
#[cfg(not(any(windows, target_os = "linux", target_os = "android")))]
fn process_age() -> Duration { Duration::ZERO }

#[cfg(any(target_os = "linux", target_os = "android"))]
fn process_age() -> Duration {
    // Field 22 of /proc/self/stat (after the name, which can hold spaces): when it started, in 1/100 s since boot.
    let age = || {
        let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
        let started: f64 = stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()?;
        // Not /proc/uptime: Android doesn't let an app read it.
        let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: fills the value above.
        if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut now) } != 0 { return None; }
        let up = now.tv_sec as f64 + now.tv_nsec as f64 / 1e9;
        Some(Duration::from_secs_f64((up - started / 100.0).clamp(0.0, 60.0)))
    };
    age().unwrap_or(Duration::ZERO)
}
