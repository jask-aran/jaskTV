//! Skip intro and skip credits: where each episode's opening titles and end credits are, in seconds, found once
//! per file on this server and served with the library so players can offer "Skip intro" / "Skip credits".
//!
//! Two ways, best first:
//!  - Chapters named for them ("Opening", "OP", "Intro"; "Ending", "ED", "Credits"), as many anime releases have.
//!  - Audio shared by neighbouring episodes of a show: the same opening song near the start of both, the same
//!    ending song near the end. ffmpeg decodes the audio (no chromaprint needed: the essentials build lacks it);
//!    each 128 ms gets a 32-bit fingerprint of how its spectrum's shape changes, and two episodes are slid past
//!    each other to find the longest stretch where they agree.
//!
//! Films only get chapters: there's no second film to compare with.

use crate::api::gate::Stop;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// When playback was last requested through core (`/api/direct`, `/api/stream`), epoch ms. Idle
/// fingerprint fetches from a provider check this between chunks and abort at once when playback
/// starts: a playlist allows one stream, and a 600 s segment fetch otherwise holds it for minutes
/// (the demuxer downloads the whole range's packets, video included), so the player's own open
/// gets a 5xx and reports the provider busy with a full timeline buffered.
static LAST_PLAY_MS: AtomicU64 = AtomicU64::new(0);

pub fn note_playback() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    LAST_PLAY_MS.store(now, Ordering::SeqCst);
    crate::api::gate::GATE.played();
}

/// When something was last played (0: not since the start).
pub fn last_play_ms() -> u64 {
    LAST_PLAY_MS.load(Ordering::SeqCst)
}

/// Whether another program fills the screen on this PC, a game most likely: it gets the machine to itself.
pub fn gaming() -> bool {
    #[cfg(windows)]
    {
        #[link(name = "shell32")]
        extern "system" { fn SHQueryUserNotificationState(state: *mut i32) -> i32; }
        #[link(name = "user32")]
        extern "system" {
            fn GetForegroundWindow() -> *mut std::ffi::c_void;
            fn GetWindowThreadProcessId(window: *mut std::ffi::c_void, process: *mut u32) -> u32;
        }
        static SEEN: std::sync::Mutex<Option<(std::time::Instant, bool)>> = std::sync::Mutex::new(None);
        let mut seen = SEEN.lock().unwrap();
        if let Some((at, is)) = *seen { if at.elapsed().as_secs() < 5 { return is; } }
        let (mut state, mut process) = (0, 0);
        // SAFETY: each writes one number where it's told to.
        let is = unsafe {
            let window = GetForegroundWindow();
            // 2: something fills the screen; 3: with the screen to itself.
            SHQueryUserNotificationState(&mut state) == 0 && matches!(state, 2 | 3) && !window.is_null()
                && GetWindowThreadProcessId(window, &mut process) != 0 && process != std::process::id()
        };
        *seen = Some((std::time::Instant::now(), is));
        is
    }
    #[cfg(not(windows))]
    false
}

/// Whether what can wait should: something plays, or a game has the screen.
pub fn playback_wanted() -> bool {
    if gaming() { return true; }
    let last = last_play_ms();
    if last == 0 {
        return false;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    now.saturating_sub(last) < 120_000
}

/// How long every device of the account, this one too, has been idle before anything is read in the background: the
/// provider goes on counting such a read for about five minutes after, and may refuse whoever comes back meanwhile.
const QUIET: std::time::Duration = std::time::Duration::from_secs(20 * 60);
static DEVICE_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// Another device of the account has its app in front, or plays (its presence, lanpeer.rs): the playlist's one stream
/// is kept free for it. Said again every few seconds while that lasts.
pub fn note_device() {
    *DEVICE_AT.lock().unwrap() = Some(std::time::Instant::now());
    crate::api::gate::GATE.played();
}

/// How long after one was in use away from home. The provider refuses another network what it may let this one have while
/// it still counts a closed read, and whoever is out with the app opens it again.
const QUIET_AWAY: std::time::Duration = std::time::Duration::from_secs(3 * 3600);
static AWAY_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// [`note_device`] for one on another network, over the account server.
pub fn note_away() {
    *AWAY_AT.lock().unwrap() = Some(std::time::Instant::now());
    note_device();
}

/// This device's own app came to the front, or left it.
static IN_FRONT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn note_front(front: bool) {
    let was = IN_FRONT.swap(front, std::sync::atomic::Ordering::SeqCst);
    if front || was { note_device(); }
}

/// How long nobody has touched this computer: its app can stay in front on one that everyone has left. A phone or TV
/// goes to sleep by itself.
fn untouched() -> std::time::Duration {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct LastInput { size: u32, time: u32 }
        #[link(name = "user32")]
        extern "system" { fn GetLastInputInfo(info: *mut LastInput) -> i32; }
        #[link(name = "kernel32")]
        extern "system" { fn GetTickCount() -> u32; }
        let mut last = LastInput { size: 8, time: 0 };
        // SAFETY: it fills in the one number, of a struct that says its size.
        if unsafe { GetLastInputInfo(&mut last) } != 0 {
            return std::time::Duration::from_millis(u64::from(unsafe { GetTickCount() }.wrapping_sub(last.time)));
        }
    }
    std::time::Duration::ZERO
}

/// Whether reading in the background waits: something plays here, or a device is in use or was a while ago.
pub fn idle_rests() -> bool {
    if IN_FRONT.load(std::sync::atomic::Ordering::SeqCst) && untouched() < QUIET { return true; }
    playback_wanted() || DEVICE_AT.lock().unwrap().is_some_and(|at| at.elapsed() < QUIET)
        || AWAY_AT.lock().unwrap().is_some_and(|at| at.elapsed() < QUIET_AWAY)
}

/// The minute of the day where this device is.
pub(crate) fn local_minute() -> u32 {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct SystemTime { year: u16, month: u16, weekday: u16, day: u16, hour: u16, minute: u16, second: u16, ms: u16 }
        #[link(name = "kernel32")]
        extern "system" { fn GetLocalTime(t: *mut SystemTime); }
        let mut t = SystemTime::default();
        // SAFETY: it fills in the struct it is given.
        unsafe { GetLocalTime(&mut t) };
        return u32::from(t.hour) * 60 + u32::from(t.minute);
    }
    #[cfg(unix)]
    {
        use std::ffi::{c_char, c_int, c_long};
        #[repr(C)]
        struct Tm { sec: c_int, min: c_int, hour: c_int, mday: c_int, mon: c_int, year: c_int, wday: c_int, yday: c_int, isdst: c_int, gmtoff: c_long, zone: *const c_char }
        extern "C" { fn localtime_r(t: *const c_long, out: *mut Tm) -> *mut Tm; }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as c_long;
        // SAFETY: all of it may be zero, and both pointers are valid for the call.
        let mut tm: Tm = unsafe { std::mem::zeroed() };
        if unsafe { localtime_r(&now, &mut tm) }.is_null() { return (now.rem_euclid(86_400) / 60) as u32; }
        return (tm.hour * 60 + tm.min) as u32;
    }
    #[allow(unreachable_code)]
    0
}

/// Bumped when detection improves, so every file is looked at again.
pub const VERSION: u32 = 4;
/// Bumped only when the fingerprints themselves change (cached ones are thrown away: hours of decoding).
const PRINTS_VERSION: u32 = 1;

const RATE: u32 = 8000;
const FRAME: usize = 2048;
const HOP: usize = 1024;
/// Seconds per fingerprint.
pub const STEP: f64 = HOP as f64 / RATE as f64;
/// Where to look: the first 40% (at most 10 minutes) for the intro, the last 30% (at most 6) for the credits.
const START_MAX: f64 = 600.0;
const END_MAX: f64 = 360.0;
/// An intro or credits lasts at least 15 s; an intro at most 3 minutes (longer shared audio is a duplicate file).
const MIN_LEN: f64 = 15.0;
const INTRO_MAX: f64 = 180.0;
const CREDITS_MAX: f64 = 330.0;
/// Two frames agree when their fingerprints differ in at most this many of 32 bits; judged over [WINDOW] frames
/// (3 s), carried across up to [BRIDGE] (5 s) of silence or slips.
const CLOSE: u32 = 10;
const WINDOW: usize = 24;
const BRIDGE: usize = 40;

fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000 | 0x0000_4000); // CREATE_NO_WINDOW, BELOW_NORMAL_PRIORITY_CLASS: playback first
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// ffmpeg and ffprobe: on the PATH, else where Chocolatey puts them. None: neither found, detection waits.
pub fn tools() -> Option<&'static (String, String)> {
    static TOOLS: OnceLock<Option<(String, String)>> = OnceLock::new();
    TOOLS
        .get_or_init(|| {
            let works = |p: &str| {
                let mut c = Command::new(p);
                c.arg("-version")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                hide_window(&mut c);
                c.status().is_ok_and(|s| s.success())
            };
            let dirs = [
                "",
                "C:\\ProgramData\\chocolatey\\bin\\",
                "/usr/bin/",
                "/usr/local/bin/",
            ];
            dirs.iter()
                .map(|d| (format!("{d}ffmpeg"), format!("{d}ffprobe")))
                .find(|(f, p)| works(f) && works(p))
        })
        .as_ref()
}

/// A file's length and chapters (start, end, title).
pub struct Probe {
    pub duration: f64,
    pub chapters: Vec<(f64, f64, String)>,
}

pub fn probe(path: &Path) -> Option<Probe> {
    let (_, ffprobe) = tools()?;
    let mut c = Command::new(ffprobe);
    c.args([
        "-v",
        "error",
        "-show_entries",
        "format=duration",
        "-show_chapters",
        "-of",
        "json",
    ])
    .arg(path);
    hide_window(&mut c);
    let out = c.output().ok()?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let duration = v["format"]["duration"]
        .as_str()?
        .parse::<f64>()
        .ok()
        .filter(|d| *d > 0.0)?;
    let num = |x: &serde_json::Value| x.as_str().and_then(|s| s.parse::<f64>().ok());
    let chapters = v["chapters"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|c| {
                    Some((
                        num(&c["start_time"])?,
                        num(&c["end_time"])?,
                        c["tags"]["title"].as_str().unwrap_or("").trim().to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Probe { duration, chapters })
}

/// The intro and credits that chapters name, if any.
pub fn from_chapters(p: &Probe) -> (Option<[f64; 2]>, Option<[f64; 2]>) {
    let norm = |t: &str| {
        t.to_lowercase()
            .replace(['_', '-'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    // "Intro" last: some releases use it for the cold open before the opening song.
    let is_opening = |t: &str| {
        let t = norm(t);
        matches!(
            t.as_str(),
            "op" | "opening"
                | "opening credits"
                | "opening titles"
                | "opening theme"
                | "opening song"
                | "title sequence"
                | "main titles"
                | "main title"
                | "theme song"
        ) || (t.starts_with("op") && t[2..].trim().parse::<u32>().is_ok())
            || t.starts_with("opening ")
    };
    let is_intro = |t: &str| norm(t) == "intro";
    let is_credits = |t: &str| {
        let t = norm(t);
        matches!(
            t.as_str(),
            "ed" | "ending"
                | "credits"
                | "end credits"
                | "ending credits"
                | "closing credits"
                | "ending theme"
                | "ending song"
                | "end titles"
                | "outro"
        ) || (t.starts_with("ed") && t[2..].trim().parse::<u32>().is_ok())
            || t.starts_with("ending ")
    };
    let sane = |(s, e): (f64, f64), max: f64| (e - s >= 5.0 && e - s <= max).then_some([s, e]);
    let early = |c: &&(f64, f64, String)| c.0 < p.duration * 0.5;
    let intro = p
        .chapters
        .iter()
        .filter(early)
        .find(|c| is_opening(&c.2))
        .or_else(|| p.chapters.iter().filter(early).find(|c| is_intro(&c.2)))
        .and_then(|c| sane((c.0, c.1), 300.0));
    let credits = p
        .chapters
        .iter()
        .rev()
        .find(|c| is_credits(&c.2) && c.0 > p.duration * 0.5)
        .and_then(|c| sane((c.0, c.1), 900.0));
    (intro, credits)
}

/// Fingerprints of `len` seconds from `from`; 0 marks a silent frame (it never agrees with anything).
pub fn fingerprint(path: &Path, from: f64, len: f64) -> Option<Vec<u32>> {
    decode_pcm(path, from, len, RATE).map(|pcm| prints(&pcm))
}

/// How long one background read may hold a playlist's connection. ffmpeg fetches the whole film for its sound, so ten
/// minutes of it can take many minutes; the rest is read another time, from where this one ended.
const HOLD: std::time::Duration = std::time::Duration::from_secs(90);

/// Sound of one part of a provider's file, read in turns and kept on disk between them: at 8 kHz for fingerprints and
/// 32 kHz for the classifier, from one ffmpeg, so what is fetched is fetched once. (Neither is made from the other:
/// taking every fourth sample would alias into the fingerprint bands.)
pub struct Part {
    from: f64,
    len: f64,
    p8: PathBuf,
    p32: PathBuf,
}

/// How a turn of reading ended.
#[derive(Debug, PartialEq)]
pub enum Turn {
    Whole,
    /// Some of it: the rest another time.
    More,
    Nothing,
}

impl Part {
    /// Bytes of a second at 8 and at 32 kHz, 16 bits each.
    const SECOND: [u64; 2] = [16_000, 64_000];

    pub fn new(dir: &Path, id: &str, from: f64, len: f64) -> Part {
        let _ = std::fs::create_dir_all(dir);
        // Parts of what nobody watches any more.
        for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let old = f.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() > 3 * 86_400));
            if old {
                let _ = std::fs::remove_file(f.path());
            }
        }
        let name = |rate: &str| dir.join(format!("{id}-{}-{}.{rate}", from.round(), len.round()));
        Part { from, len, p8: name("8k"), p32: name("32k") }
    }

    /// Seconds read so far. Both files are cut to the same length first: a program that is ended leaves them uneven.
    pub fn done(&self) -> f64 {
        let size = |p: &Path| std::fs::metadata(p).map_or(0, |m| m.len());
        // Whole samples of the slower rate.
        let samples = (size(&self.p8) / 2).min(size(&self.p32) / 8);
        for (p, bytes) in [(&self.p8, samples * 2), (&self.p32, samples * 8)] {
            if let Ok(f) = std::fs::OpenOptions::new().write(true).open(p) {
                let _ = f.set_len(bytes);
            }
        }
        samples as f64 * 2.0 / Self::SECOND[0] as f64
    }

    pub fn whole(&self) -> bool {
        self.done() >= self.len - 1.0
    }

    /// Reads on for as long as one turn may take.
    pub fn read(&self, path: &Path, ua: &str, stop: &Stop) -> Turn {
        self.read_for(path, ua, stop, HOLD)
    }

    fn read_for(&self, path: &Path, ua: &str, stop: &Stop, hold: std::time::Duration) -> Turn {
        let done = self.done();
        if done >= self.len - 1.0 {
            return Turn::Whole;
        }
        let Some((ffmpeg, _)) = tools() else { return Turn::Nothing };
        let more = [self.p8.with_extension("8k.more"), self.p32.with_extension("32k.more")];
        let mut c = Command::new(ffmpeg);
        c.args(["-v", "error", "-nostdin", "-y", "-ss", &format!("{:.4}", self.from + done), "-t", &format!("{:.4}", self.len - done)]);
        if !ua.is_empty() {
            c.args(["-user_agent", ua]);
        }
        c.arg("-i")
            .arg(path)
            .args(["-filter_complex", "[0:a:0]asplit=2[eb8][eb32]", "-map", "[eb8]", "-ac", "1", "-ar", "8000"])
            // Written as it comes: what waits in a program that is ended is lost.
            .args(["-flush_packets", "1", "-f", "s16le"])
            .arg(&more[0])
            .args(["-map", "[eb32]", "-ac", "1", "-ar", "32000", "-flush_packets", "1", "-f", "s16le"])
            .arg(&more[1])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .stdin(Stdio::null());
        hide_window(&mut c);
        let ended = stop.spawn(&mut c).is_some() && stop.wait(hold);
        stop.end_program();
        for (more, kept) in more.iter().zip([&self.p8, &self.p32]) {
            let out = std::fs::OpenOptions::new().create(true).append(true).open(kept);
            if let (Ok(mut from), Ok(mut to)) = (std::fs::File::open(more), out) {
                let _ = std::io::copy(&mut from, &mut to);
            }
            let _ = std::fs::remove_file(more);
        }
        let now = self.done();
        // It ended by itself: that was all the file had.
        if now >= self.len - 1.0 || (ended && now > 0.0) {
            Turn::Whole
        } else if now > done {
            Turn::More
        } else {
            Turn::Nothing
        }
    }

    /// (Fingerprints, 32 kHz samples in [-1, 1]), once whole; the files go.
    pub fn take(self) -> Option<(Vec<u32>, Vec<f32>)> {
        self.done();
        let read = |p: &Path, scale: f32| -> Vec<f32> {
            let bytes = std::fs::read(p).unwrap_or_default();
            let _ = std::fs::remove_file(p);
            bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / scale).collect()
        };
        // Fingerprints' silence gate is calibrated in raw 16-bit units; the classifier wants [-1, 1].
        let (pcm8, pcm32) = (read(&self.p8, 1.0), read(&self.p32, 32768.0));
        (pcm8.len() >= FRAME * 4).then(|| (prints(&pcm8), pcm32))
    }
}

/// The longest reading one part of a file of your own may take.
const SEGMENT_LIMIT: std::time::Duration = std::time::Duration::from_secs(1800);

/// Decodes `len` seconds from `from` at `rate`.
fn decode_pcm(path: &Path, from: f64, len: f64, rate: u32) -> Option<Vec<f32>> {
    let (ffmpeg, _) = tools()?;
    let mut c = Command::new(ffmpeg);
    c.args(["-v", "error", "-nostdin", "-ss", &format!("{from:.3}"), "-t", &format!("{len:.3}"), "-i"])
        .arg(path)
        .args(["-map", "0:a:0", "-vn", "-sn", "-dn", "-ac", "1", "-ar", &rate.to_string(), "-f", "s16le", "-"]);
    hide_window(&mut c);
    let bytes = Stop::default().printed(&mut c, SEGMENT_LIMIT)?;
    let pcm: Vec<f32> = bytes
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32)
        .collect();
    if pcm.len() < FRAME * 4 {
        return None;
    }
    Some(pcm)
}

/// 34 band edges, log-spaced from 250 Hz to 3.5 kHz, as FFT bins.
fn bands() -> &'static [usize; 34] {
    static B: OnceLock<[usize; 34]> = OnceLock::new();
    B.get_or_init(|| {
        let mut b = [0usize; 34];
        let (lo, hi) = (250f64.ln(), 3500f64.ln());
        for (i, x) in b.iter_mut().enumerate() {
            let f = (lo + (hi - lo) * i as f64 / 33.0).exp();
            *x = (f / (RATE as f64 / FRAME as f64)).round() as usize;
        }
        b
    })
}

/// Fingerprints of already-decoded mono 8 kHz audio (a client tapping its own playback): the same
/// frames `fingerprint` produces from a file, without decoding anything again.
pub fn prints_of(pcm: &[f32]) -> Vec<u32> {
    prints(pcm)
}

/// EfficientAT mn04 (MobileNetV3 extractor, 384-d embeddings) — the classifier tier's ears.
/// Model: openmirlab/efficientat-onnx (MIT; EfficientAT by Schmid, Koutini & Widmer, ICASSP 2023),
/// bundled verbatim (SHA-256 9e0ae96a…8443e04); mel filterbank from the same export's frontend.json.
const EFF_MODEL: &[u8] = include_bytes!("efficientat-mn04.onnx");
const EFF_MEL: &[u8] = include_bytes!("efficientat_mel.bin"); // [128][513] f32 LE

/// The checkpoint's log-mel frontend, exactly as trained: pre-emphasis, centred reflect-padded
/// STFT (1024 FFT, 800-sample symmetric Hann windowed into the frame centre, hop 320 at 32 kHz),
/// Kaldi mel banks, natural log, (x + 4.5) / 5. One [f32; 128] per 10 ms frame.
pub fn efficientat_mel(pcm: &[f32]) -> Vec<[f32; 128]> {
    static FILTERS: OnceLock<Vec<f32>> = OnceLock::new();
    let filters = FILTERS.get_or_init(|| {
        EFF_MEL
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect()
    });
    if pcm.len() < 2048 {
        return Vec::new();
    }
    let y: Vec<f32> = pcm.windows(2).map(|w| w[1] - 0.97 * w[0]).collect();
    let mut padded: Vec<f32> = Vec::with_capacity(y.len() + 1024);
    padded.extend((1..=512).rev().map(|i| y[i]));
    let orig = y.len();
    padded.extend_from_slice(&y);
    padded.extend((0..512).map(|k| y[orig - 2 - k]));
    let mut win = [0f32; 1024];
    for n in 0..800 {
        win[112 + n] = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * n as f32 / 799.0).cos();
    }
    let mut out = Vec::with_capacity((padded.len().saturating_sub(1024)) / 320 + 1);
    let mut re = [0f32; 1024];
    let mut im = [0f32; 1024];
    let mut at = 0usize;
    while at + 1024 <= padded.len() {
        for i in 0..1024 {
            re[i] = padded[at + i] * win[i];
            im[i] = 0.0;
        }
        fft(&mut re, &mut im);
        let mut power = [0f32; 513];
        for k in 0..513 {
            power[k] = re[k] * re[k] + im[k] * im[k];
        }
        let mut feat = [0f32; 128];
        for b in 0..128 {
            let e: f32 = filters[b * 513..(b + 1) * 513]
                .iter()
                .zip(&power)
                .map(|(w, p)| w * p)
                .sum();
            feat[b] = ((e + 1e-5).ln() + 4.5) / 5.0;
        }
        out.push(feat);
        at += 320;
    }
    out
}

type EffPlan = tract_onnx::prelude::SimplePlan<
    tract_onnx::prelude::TypedFact,
    Box<dyn tract_onnx::prelude::TypedOp>,
    tract_onnx::prelude::Graph<
        tract_onnx::prelude::TypedFact,
        Box<dyn tract_onnx::prelude::TypedOp>,
    >,
>;

static EFF_PLAN: OnceLock<Option<EffPlan>> = OnceLock::new();

fn eff_plan() -> Option<&'static EffPlan> {
    use tract_onnx::prelude::{Framework as _, InferenceModelExt as _};
    EFF_PLAN
        .get_or_init(|| {
            // tract loads from a path; cache the bundled bytes in core's own cache dir atomically.
            let dir = crate::base_dir().join("cache");
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join("efficientat-mn04.onnx");
            let have = std::fs::read(&path)
                .map(|b| b.len() == EFF_MODEL.len())
                .unwrap_or(false);
            if !have {
                let tmp = dir.join(format!("efficientat-mn04.{}.tmp", std::process::id()));
                if let Err(e) = std::fs::write(&tmp, EFF_MODEL) {
                    eprintln!("skips: couldn't write {}: {e}", tmp.display());
                    return None;
                }
                if let Err(e) = std::fs::rename(&tmp, &path) {
                    let _ = std::fs::remove_file(&tmp);
                    if !path.exists() {
                        eprintln!("skips: couldn't place {}: {e}", path.display());
                        return None;
                    }
                }
            }
            let model = match tract_onnx::onnx().model_for_path(&path) {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("skips: couldn't load efficientat ONNX: {e}");
                    return None;
                }
            };
            let opt = match model.into_optimized() {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("skips: couldn't optimise efficientat ONNX: {e}");
                    return None;
                }
            };
            match opt.into_runnable() {
                Ok(p) => Some(p),
                Err(e) => {
                    eprintln!("skips: couldn't prepare efficientat ONNX: {e}");
                    None
                }
            }
        })
        .as_ref()
}

/// Embeddings of mel windows (`win_frames` long, every `hop_frames`), paced so background
/// inference never crowds out playback on the same device.
pub fn embed_windows(mel: &[[f32; 128]], win_frames: usize, hop_frames: usize) -> Vec<[f32; 384]> {
    use tract_onnx::prelude::*;
    let Some(plan) = eff_plan() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut at = 0usize;
    let mut done = 0usize;
    while at < mel.len() {
        if at > 0 && at + win_frames > mel.len() {
            break;
        }
        let take = (at + win_frames).min(mel.len());
        let mut data = vec![0f32; 128 * win_frames];
        for (b, row) in data.chunks_mut(win_frames).enumerate() {
            for (f, fr) in mel[at..take].iter().enumerate() {
                row[f] = fr[b];
            }
        }
        if let Ok(input) = Tensor::from_shape(&[1, 128, win_frames], &data) {
            if let Ok(outputs) = plan.run(tvec![input.into_tvalue()]) {
                if let Some(emb) = outputs.get(1) {
                    if let Ok(view) = emb.to_array_view::<f32>() {
                        let vals: Vec<f32> = view.iter().copied().collect();
                        if vals.len() >= 384 {
                            let mut e = [0f32; 384];
                            e.copy_from_slice(&vals[..384]);
                            out.push(e);
                        }
                    }
                }
            }
        }
        done += 1;
        if done % 16 == 0 {
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        at += hop_frames;
    }
    out
}

/// The music-not-speech head: logistic regression over standardised embeddings, trained offline on
/// labelled windows from the library (held-out shows: window AUC 0.97, detection 6/7).
const EMB_MEAN: [f32; 384] = [
    -0.099001, -0.109057, -0.109382, -0.100020, -0.003972, -0.112410, 0.025117, -0.004674,
    -0.095727, -0.089693, -0.097637, -0.100498, -0.092295, 0.090565, -0.042064, -0.142917,
    -0.035493, -0.109012, -0.066344, -0.118841, -0.048525, 0.026293, -0.080835, -0.094853,
    0.031659, -0.076647, -0.061347, 0.026867, 0.092336, -0.274572, -0.032622, 0.210583, -0.081085,
    -0.038905, -0.060171, -0.151218, 0.005674, -0.061413, -0.109347, -0.026308, -0.013431,
    0.108869, -0.104721, -0.005830, -0.194478, -0.042540, -0.022110, -0.066416, -0.121737,
    -0.028913, 0.071739, 0.056194, -0.101727, -0.152823, -0.092295, -0.105514, -0.025930,
    -0.043704, -0.146585, -0.114383, 0.013023, 0.277489, -0.069250, -0.098103, -0.110929,
    -0.067683, -0.163607, -0.121584, -0.122319, 0.105734, -0.203696, -0.096965, -0.064721,
    -0.092008, 0.018980, -0.144293, -0.110379, 0.048871, 0.069368, -0.129175, 0.097529, -0.097431,
    -0.097851, 0.096508, -0.078385, -0.097524, 0.121245, -0.081556, 0.149554, -0.053325, -0.020477,
    -0.210608, -0.135776, -0.044954, -0.090230, -0.025133, -0.013941, 0.068464, 0.003466,
    -0.016871, -0.089775, -0.076975, 0.026376, 0.016586, -0.125572, -0.134428, -0.103138,
    -0.072122, -0.139159, -0.016324, -0.169334, -0.201177, -0.127562, -0.089173, -0.105231,
    -0.056749, 0.008182, -0.147752, -0.142555, 0.014969, 0.028782, -0.131230, -0.134719, 0.083348,
    0.108252, -0.004271, -0.101379, 0.155530, -0.110631, -0.179752, 0.003622, -0.031958, -0.154296,
    -0.142251, -0.114972, -0.043760, -0.022875, -0.065868, 0.026899, -0.025610, -0.136603,
    -0.074438, -0.098015, -0.090289, -0.069108, -0.053609, -0.085893, 0.107306, 0.009934,
    -0.029931, -0.175597, -0.101154, -0.148081, -0.138876, -0.095992, 0.145469, -0.110117,
    -0.098442, -0.077425, -0.025133, 0.010321, -0.031500, -0.176316, -0.089024, -0.039574,
    -0.040386, -0.059040, -0.137261, 0.393259, 0.189132, -0.051993, -0.065745, -0.143018,
    -0.095257, -0.105441, -0.126493, -0.126946, -0.045752, -0.137162, 0.147481, -0.090179,
    -0.122231, -0.109996, 0.229179, -0.093814, -0.098236, -0.046938, -0.056876, -0.040731,
    -0.085490, -0.005507, -0.098502, -0.152006, -0.091765, -0.146131, -0.166815, -0.022791,
    -0.139010, -0.172878, -0.124435, -0.052387, 0.102214, -0.004343, -0.170248, 0.032334,
    -0.031858, -0.038837, -0.061145, -0.099977, -0.093493, -0.101876, -0.124886, -0.094110,
    -0.026193, -0.104114, -0.063462, -0.045742, -0.050062, 0.024828, 0.230478, -0.134524,
    -0.042599, -0.120560, -0.157823, -0.105437, -0.043068, 0.015232, -0.133452, 0.100303,
    -0.158853, -0.096776, -0.007736, -0.018070, 0.066119, -0.148678, -0.051558, -0.076832,
    -0.168909, 0.405720, 0.043762, -0.043340, -0.168404, -0.107785, -0.068134, -0.051394, 0.502362,
    0.146515, 0.044736, 0.004153, -0.081160, -0.006706, -0.129775, -0.029719, 0.422286, -0.045432,
    -0.124301, -0.042392, 0.005827, -0.119749, 0.086490, -0.140761, -0.033182, -0.111545,
    -0.111711, -0.100207, 0.189357, 0.014380, -0.157437, -0.114439, 0.010578, -0.112649, -0.091935,
    -0.142798, 0.030480, -0.000232, -0.068978, -0.013069, -0.121171, -0.124889, -0.175636,
    -0.030089, -0.085410, -0.095027, 0.149514, -0.103406, 0.107387, 0.077685, 0.019989, -0.019202,
    -0.113164, -0.108552, -0.009941, -0.096799, -0.072559, -0.145915, -0.127610, 0.005647,
    -0.019487, -0.100908, -0.099418, -0.051264, -0.061774, -0.150432, -0.145993, -0.149936,
    0.132852, -0.084516, -0.017615, -0.093767, -0.070053, -0.025363, 0.017088, -0.012855,
    -0.050178, -0.109436, -0.022507, -0.012785, -0.113426, -0.138396, -0.195320, -0.107560,
    -0.068521, -0.082230, -0.132139, 0.011621, -0.147438, -0.101410, -0.179711, -0.096075,
    -0.154107, -0.000077, -0.035236, -0.036539, -0.113192, -0.164706, -0.143821, -0.163054,
    0.425063, -0.146262, 0.069070, 0.138177, 0.032785, -0.074226, -0.152075, -0.125641, -0.117602,
    -0.114981, -0.175963, -0.098862, -0.062378, -0.136738, -0.063667, -0.156479, -0.117187,
    -0.114060, -0.166275, 0.040071, -0.112439, -0.164442, -0.142892, 0.016053, 0.087743, -0.099805,
    -0.065601, -0.046187, 0.255898, -0.072922, -0.042832, -0.134080, -0.051263, 0.017752,
    -0.024526, -0.249114, -0.099873, -0.082963, -0.138660, -0.175404, -0.020211, 0.103439,
    -0.010209, -0.056034, -0.135335, -0.131206, 0.459843,
];
const EMB_STD: [f32; 384] = [
    0.129219, 0.109590, 0.136682, 0.120778, 0.203998, 0.129912, 0.275465, 0.200358, 0.093290,
    0.178162, 0.164312, 0.176222, 0.177449, 0.237848, 0.162124, 0.106702, 0.161988, 0.133532,
    0.134078, 0.121208, 0.228557, 0.226567, 0.117323, 0.150786, 0.214803, 0.123123, 0.139935,
    0.170790, 0.285191, 0.038573, 0.139131, 0.208419, 0.162822, 0.145762, 0.150687, 0.111113,
    0.171855, 0.130552, 0.114501, 0.164091, 0.150236, 0.193693, 0.138719, 0.137575, 0.088724,
    0.131094, 0.218389, 0.139836, 0.121014, 0.166036, 0.237626, 0.149422, 0.118856, 0.119237,
    0.104254, 0.153537, 0.158674, 0.207322, 0.114226, 0.153624, 0.200173, 0.294558, 0.145755,
    0.167754, 0.146617, 0.129679, 0.105507, 0.143395, 0.155741, 0.217865, 0.068265, 0.134106,
    0.139162, 0.114382, 0.195709, 0.131905, 0.115397, 0.262134, 0.189216, 0.109087, 0.186313,
    0.126629, 0.107954, 0.289458, 0.144842, 0.109483, 0.324260, 0.143814, 0.205593, 0.154470,
    0.170381, 0.066412, 0.119499, 0.165468, 0.146082, 0.134200, 0.246646, 0.334107, 0.183733,
    0.133843, 0.146046, 0.125626, 0.206107, 0.219230, 0.115052, 0.112376, 0.112023, 0.129257,
    0.110630, 0.217319, 0.068987, 0.082540, 0.084511, 0.147857, 0.100789, 0.103898, 0.185558,
    0.112481, 0.084304, 0.248424, 0.265717, 0.104955, 0.116049, 0.293637, 0.276783, 0.172158,
    0.136084, 0.180340, 0.139091, 0.092094, 0.238201, 0.221713, 0.071028, 0.139178, 0.139478,
    0.203120, 0.190267, 0.135175, 0.232118, 0.159880, 0.118857, 0.168196, 0.154268, 0.114926,
    0.150946, 0.143106, 0.132565, 0.291641, 0.228478, 0.174343, 0.128458, 0.110353, 0.117466,
    0.108848, 0.181116, 0.193083, 0.128570, 0.171119, 0.117868, 0.147660, 0.167589, 0.142113,
    0.132320, 0.202973, 0.159341, 0.157490, 0.112766, 0.131458, 0.195548, 0.210325, 0.108338,
    0.188136, 0.114304, 0.129877, 0.127247, 0.086431, 0.129472, 0.147542, 0.097998, 0.193134,
    0.139219, 0.118677, 0.152955, 0.316698, 0.173190, 0.174779, 0.207586, 0.132147, 0.166783,
    0.102904, 0.184915, 0.152255, 0.100275, 0.134413, 0.092657, 0.111625, 0.194808, 0.123457,
    0.095235, 0.105606, 0.124151, 0.214565, 0.190799, 0.086442, 0.162448, 0.181592, 0.138888,
    0.200378, 0.121666, 0.088993, 0.117806, 0.113151, 0.167841, 0.154902, 0.131916, 0.182648,
    0.238364, 0.192195, 0.241111, 0.300953, 0.119309, 0.126593, 0.100429, 0.098534, 0.130660,
    0.128896, 0.236250, 0.116345, 0.258590, 0.109609, 0.107854, 0.136791, 0.220251, 0.202015,
    0.148007, 0.200831, 0.174758, 0.098764, 0.215215, 0.227191, 0.149020, 0.109772, 0.097459,
    0.143608, 0.125524, 0.247198, 0.242400, 0.206408, 0.192057, 0.096093, 0.179083, 0.125304,
    0.122682, 0.298501, 0.130298, 0.098789, 0.217269, 0.147963, 0.102479, 0.232842, 0.096661,
    0.198542, 0.163825, 0.138284, 0.140511, 0.280932, 0.222999, 0.079339, 0.113244, 0.233865,
    0.099558, 0.133353, 0.105486, 0.211214, 0.214184, 0.139676, 0.212593, 0.099696, 0.137808,
    0.111607, 0.172137, 0.131895, 0.117311, 0.306998, 0.118778, 0.173097, 0.143029, 0.214539,
    0.247422, 0.142154, 0.099481, 0.223360, 0.123570, 0.119822, 0.104726, 0.103476, 0.149939,
    0.218221, 0.125016, 0.124947, 0.127983, 0.108798, 0.102868, 0.088064, 0.084120, 0.187676,
    0.115070, 0.196363, 0.140212, 0.178321, 0.167966, 0.256427, 0.190429, 0.189213, 0.144344,
    0.259100, 0.217308, 0.122614, 0.137744, 0.098086, 0.124468, 0.159828, 0.147304, 0.185680,
    0.212225, 0.119339, 0.100619, 0.093461, 0.130910, 0.121597, 0.206567, 0.203699, 0.145669,
    0.107954, 0.113810, 0.107015, 0.075439, 0.200782, 0.141511, 0.163367, 0.233014, 0.182224,
    0.172797, 0.125773, 0.129604, 0.103658, 0.118240, 0.076307, 0.144201, 0.178227, 0.149067,
    0.168221, 0.068800, 0.126392, 0.130354, 0.067096, 0.239370, 0.080819, 0.073282, 0.162684,
    0.180091, 0.300442, 0.148511, 0.122125, 0.179888, 0.354561, 0.183988, 0.191743, 0.128904,
    0.113115, 0.206419, 0.166202, 0.045877, 0.119324, 0.134200, 0.114294, 0.103308, 0.214753,
    0.351567, 0.214872, 0.179355, 0.101711, 0.112426, 0.680181,
];
const EMB_W: [f32; 384] = [
    -0.018160, -0.022670, -0.021696, 0.009436, -0.099728, -0.077125, 0.099638, -0.021169,
    -0.068176, -0.047348, -0.050838, -0.017542, -0.075627, -0.067862, 0.182938, 0.055260, 0.156107,
    0.057227, -0.038127, 0.104009, -0.091255, 0.044053, 0.012759, 0.035121, -0.013809, 0.009547,
    -0.071328, -0.026352, 0.165804, -0.008462, -0.012374, -0.119383, 0.087694, 0.014770, -0.156994,
    0.005759, -0.000078, 0.033765, -0.053146, -0.100735, 0.150480, -0.038718, -0.027389, -0.008757,
    -0.046166, -0.078547, -0.055180, 0.048545, 0.115124, -0.121097, -0.114339, -0.042137,
    -0.028627, -0.060197, -0.009141, -0.013183, 0.041897, -0.091333, -0.041501, -0.095316,
    -0.084171, 0.031727, 0.050458, 0.050159, -0.036101, -0.047726, -0.006378, 0.069133, -0.108039,
    -0.091773, 0.017947, -0.042467, 0.061164, -0.014074, 0.149794, 0.022144, -0.096686, 0.037169,
    0.079658, -0.021593, 0.027866, 0.067375, 0.061819, 0.016543, 0.049165, -0.090096, -0.159205,
    0.019998, 0.009098, -0.104676, 0.118713, -0.038865, -0.072873, -0.055333, -0.035070, 0.034941,
    -0.009027, -0.140551, 0.015685, 0.063262, 0.121389, -0.003460, 0.179069, 0.116918, 0.020256,
    -0.072090, 0.142619, 0.054817, 0.068286, 0.019589, -0.071234, -0.003093, -0.028005, 0.004390,
    0.085240, -0.022128, -0.010129, -0.031993, -0.026721, -0.013016, 0.077208, -0.031257, 0.070760,
    0.161227, 0.059016, 0.026608, 0.083520, 0.016807, 0.070937, -0.116399, -0.042871, 0.002862,
    -0.060636, -0.058367, 0.044610, -0.095789, -0.143399, -0.036305, 0.192535, 0.100643, 0.044806,
    -0.047607, 0.000689, 0.059412, -0.029235, 0.052420, -0.076261, 0.044470, -0.040467, 0.046762,
    0.039224, 0.077994, -0.080667, 0.034342, 0.003445, 0.055637, -0.013821, -0.078941, 0.064393,
    0.012454, 0.072460, -0.093242, -0.016955, 0.131047, 0.016945, 0.007833, 0.063082, 0.029640,
    0.069219, 0.025579, 0.169779, -0.066632, -0.117304, 0.008498, 0.029281, -0.084455, -0.097984,
    -0.148923, -0.052345, 0.035934, 0.002156, -0.040733, -0.050970, -0.170140, -0.054618,
    -0.056358, -0.045772, 0.062990, 0.055858, 0.012390, -0.118466, 0.030652, -0.013010, -0.110563,
    -0.120605, 0.099462, 0.084199, 0.043479, -0.089765, 0.050563, 0.009352, 0.040053, -0.024464,
    -0.023257, 0.089218, -0.099285, -0.006861, -0.076789, -0.027381, -0.016280, -0.047463,
    -0.037636, 0.077233, 0.245472, -0.009297, -0.141821, -0.049521, -0.090195, 0.086381, -0.020646,
    -0.088512, 0.031728, 0.009425, -0.048611, -0.003897, 0.097768, 0.184213, -0.026260, -0.029052,
    -0.019682, 0.006549, -0.064909, -0.060146, 0.020876, -0.025317, -0.020759, -0.083701,
    -0.038815, -0.022027, -0.148072, -0.003119, -0.087123, -0.002807, -0.088975, 0.082208,
    0.022506, 0.031049, 0.012494, -0.036658, 0.071758, -0.105532, 0.024907, -0.046527, 0.026531,
    -0.095628, -0.021604, -0.156359, -0.052404, -0.040557, 0.168782, 0.031660, -0.023580,
    -0.035241, -0.049794, -0.055876, 0.078429, -0.032366, 0.041749, -0.106661, -0.002996, 0.077381,
    -0.030446, 0.124796, -0.110174, -0.051783, 0.089277, 0.142338, 0.012017, -0.052333, -0.013432,
    -0.009874, -0.035557, -0.087236, 0.002353, -0.064714, 0.016156, 0.051347, 0.181140, 0.016420,
    -0.016631, -0.047363, -0.103174, -0.035142, 0.050247, -0.066162, 0.003248, 0.037366, -0.031573,
    0.035698, -0.134731, 0.136186, 0.016830, 0.086276, -0.057139, 0.042822, 0.033094, 0.012847,
    0.014662, 0.261973, -0.049370, -0.180170, 0.033540, 0.004951, 0.086407, -0.007239, 0.014561,
    -0.057208, 0.033809, -0.045918, -0.096651, -0.071566, 0.022438, -0.041950, -0.035525,
    -0.031612, -0.066371, 0.008081, -0.017808, -0.012546, -0.129540, -0.002514, -0.040650,
    -0.027321, -0.008827, 0.012166, -0.020928, 0.067007, 0.135646, -0.084285, -0.056040, 0.084228,
    -0.009614, -0.085949, -0.071596, -0.049973, 0.003793, 0.008563, -0.010640, -0.021410, 0.000788,
    -0.004931, 0.014924, -0.108785, -0.008311, 0.027802, -0.033844, 0.024160, -0.031207, -0.101437,
    0.013488, 0.015567, 0.002040, -0.027737, -0.043048, 0.028153, 0.028518, -0.065773, 0.030239,
    0.130007, -0.071680, 0.014708, 0.011412, -0.071851, 0.039011, 0.090708, -0.038460, -0.029815,
    0.050106, -0.129254, 0.006089, -0.030238, 0.199959, 0.025262, -0.165564,
];
const EMB_BIAS: f32 = -0.504607;

/// P(window is sustained music without speech) for one embedding.
pub fn classify_embedding(emb: &[f32; 384]) -> f32 {
    let mut z = EMB_BIAS;
    for i in 0..384 {
        z += EMB_W[i] * (emb[i] - EMB_MEAN[i]) / EMB_STD[i];
    }
    1.0 / (1.0 + (-z).exp())
}

fn prints(pcm: &[f32]) -> Vec<u32> {
    let window: Vec<f32> = (0..FRAME)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / FRAME as f32).cos())
        .collect();
    let edges = bands();
    let mut out = Vec::new();
    let mut prev: Option<[f32; 33]> = None;
    let (mut re, mut im) = (vec![0f32; FRAME], vec![0f32; FRAME]);
    let mut at = 0;
    while at + FRAME <= pcm.len() {
        let frame = &pcm[at..at + FRAME];
        let rms = (frame.iter().map(|x| x * x).sum::<f32>() / FRAME as f32).sqrt();
        for i in 0..FRAME {
            re[i] = frame[i] * window[i];
            im[i] = 0.0;
        }
        fft(&mut re, &mut im);
        let mut e = [0f32; 33];
        for b in 0..33 {
            e[b] = (edges[b]..edges[b + 1].max(edges[b] + 1))
                .map(|k| re[k] * re[k] + im[k] * im[k])
                .sum::<f32>();
        }
        let fp = match prev {
            // Quieter than about -46 dBFS: silence, which every episode shares, so it can't count as agreement.
            Some(p) if rms > 160.0 => {
                let mut bits = 0u32;
                for b in 0..32 {
                    if (e[b] - e[b + 1]) - (p[b] - p[b + 1]) > 0.0 {
                        bits |= 1 << b;
                    }
                }
                if bits == 0 {
                    1
                } else {
                    bits
                }
            }
            _ => 0,
        };
        out.push(fp);
        prev = Some(e);
        at += HOP;
    }
    out
}

/// In-place radix-2 FFT (FRAME is a power of two).
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = -2.0 * std::f32::consts::PI / len as f32;
        let (wr, wi) = (ang.cos(), ang.sin());
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1f32, 0f32);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * cr - im[b] * ci, re[b] * ci + im[b] * cr);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                (cr, ci) = (cr * wr - ci * wi, cr * wi + ci * wr);
            }
        }
        len <<= 1;
    }
}

/// The longest stretch two fingerprint runs share: (start in a, start in b, frames), at least `min` frames and at
/// most `max` (longer: the same episode twice, not an intro).
///
/// For each way of lining the two up, each frame pair agrees (differs in at most [CLOSE] bits; unrelated audio
/// does by chance about 2.5% of the time), disagrees, or is silent in either (neither). A moment is shared when at
/// least half the sounding pairs in the [WINDOW] around it agree; a stretch carries across silence and short
/// slips for up to [BRIDGE] frames, and starts and ends on frames that agree.
pub fn shared(a: &[u32], b: &[u32], min: usize, max: usize) -> Option<(usize, usize, usize)> {
    let mut best: Option<(usize, usize, usize)> = None;
    // 1 agree, -1 disagree, 0 silent.
    let mut v: Vec<i8> = Vec::new();
    let (mut agrees, mut sounds) = (Vec::new(), Vec::new());
    for shift in -(b.len() as isize - 1)..=(a.len() as isize - 1) {
        let (i0, j0) = if shift >= 0 {
            (shift as usize, 0)
        } else {
            (0, (-shift) as usize)
        };
        let len = (a.len() - i0).min(b.len() - j0);
        if len < min || len < best.map_or(0, |x| x.2) {
            continue;
        }
        v.clear();
        v.extend((0..len).map(|k| {
            let (x, y) = (a[i0 + k], b[j0 + k]);
            if x == 0 || y == 0 {
                0
            } else if (x ^ y).count_ones() <= CLOSE {
                1
            } else {
                -1
            }
        }));
        // Cheap check first: a shared stretch of `min` frames has a good share of them agreeing.
        if v.iter().filter(|&&x| x == 1).count() < min / 3 {
            continue;
        }
        agrees.clear();
        sounds.clear();
        agrees.push(0u32);
        sounds.push(0u32);
        for &x in &v {
            agrees.push(agrees.last().unwrap() + (x == 1) as u32);
            sounds.push(sounds.last().unwrap() + (x != 0) as u32);
        }
        let half = WINDOW / 2;
        let mut start: Option<usize> = None;
        let mut last = 0usize;
        for k in 0..=len {
            let shared_here = k < len && {
                let (lo, hi) = (k.saturating_sub(half), (k + half).min(len));
                let (ag, so) = (agrees[hi] - agrees[lo], sounds[hi] - sounds[lo]);
                so >= 4 && ag * 2 >= so
            };
            if shared_here && v[k] == 1 {
                if start.is_none() {
                    start = Some(k);
                }
                last = k;
            } else if let Some(s) = start {
                if k == len || k - last > BRIDGE {
                    let n = last + 1 - s;
                    if n >= min && n > best.map_or(0, |x| x.2) {
                        best = Some((i0 + s, j0 + s, n));
                    }
                    start = None;
                }
            }
        }
    }
    best.filter(|x| x.2 <= max)
}

/// One file's fingerprints near its start and end, cached on disk (keyed by id and size) so a new episode only
/// costs its own decoding.
#[derive(Clone)]
pub struct Prints {
    pub duration: f64,
    pub head: Vec<u32>,
    pub tail_from: f64,
    pub tail: Vec<u32>,
}

pub fn prints_for(cache: &Path, id: &str, size: u64, path: &Path, duration: f64) -> Option<Prints> {
    let file = cache.join(format!("{id}-{size}-v{PRINTS_VERSION}.fp"));
    if let Ok(b) = std::fs::read(&file) {
        if let Some(p) = decode(&b) {
            return Some(p);
        }
    }
    let head_len = (duration * 0.4).min(START_MAX);
    let tail_len = (duration * 0.3).min(END_MAX);
    let tail_from = (duration - tail_len).max(0.0);
    let head = fingerprint(path, 0.0, head_len)?;
    let tail = fingerprint(path, tail_from, tail_len)?;
    let p = Prints {
        duration,
        head,
        tail_from,
        tail,
    };
    let _ = std::fs::create_dir_all(cache);
    let _ = write_prints_atomic(&file, &p);
    Some(p)
}

/// Serialises every prints read-modify-write (client taps and the idle pass both merge into the
/// same files). Writes go to a unique temp file renamed over the target, so a reader never sees a
/// torn file and a crash mid-write leaves the previous prints intact. The on-disk format is
/// unchanged, so older caches and clients are unaffected.
static PRINTS_LOCK: Mutex<()> = Mutex::new(());
static PRINTS_SEQ: AtomicU64 = AtomicU64::new(0);

fn writes_path(cache: &Path, id: &str) -> PathBuf {
    cache.join(format!("{id}-v{PRINTS_VERSION}.fp"))
}

fn write_prints_atomic(path: &Path, p: &Prints) -> bool {
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    let n = PRINTS_SEQ.fetch_add(1, Ordering::SeqCst);
    let tmp = path.with_extension(format!("tmp{}-{}", std::process::id(), n));
    if std::fs::write(&tmp, encode(p)).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
}

/// Stores prints a client fingerprinted during playback (keyed by the caller's id, no size: the
/// provider's size isn't always known, and the id already names the file). Prefer
/// `merge_and_save_prints` where the caller has coverage already stored: this blind overwrite is
/// kept for callers that own the whole segment.
#[allow(dead_code)]
pub fn save_prints(cache: &Path, id: &str, p: &Prints) -> bool {
    let _guard = PRINTS_LOCK.lock().unwrap();
    if std::fs::create_dir_all(cache).is_err() {
        return false;
    }
    write_prints_atomic(&writes_path(cache, id), p)
}

/// Prints stored by `save_prints` (or by `prints_for`'s cache, for its ids).
pub fn read_prints(cache: &Path, id: &str) -> Option<Prints> {
    let _guard = PRINTS_LOCK.lock().unwrap();
    decode(&std::fs::read(writes_path(cache, id)).ok()?)
}

/// Unions two prints of the same file, retaining the wider coverage of each segment instead of
/// letting a short tap replace a long idle fetch (or vice versa). Heads are timeline-indexed from
/// 0 (client heads are zero-padded to their `from` before they reach here); tails are aligned by
/// their `tail_from` offsets onto a common timeline. Within the union the longer segment's frames
/// win where they sound (0 = silent/unknown), the other segment fills its gaps and any extension
/// beyond it. An implausible union span (bogus offsets) falls back to the longer segment wholesale.
pub fn merge_prints(prev: &Prints, inc: &Prints) -> Prints {
    let merge_head = |a: &[u32], b: &[u32]| -> Vec<u32> {
        let (base, other) = if b.len() > a.len() { (b, a) } else { (a, b) };
        base.iter()
            .enumerate()
            .map(|(i, &x)| {
                if x != 0 {
                    x
                } else {
                    other.get(i).copied().unwrap_or(0)
                }
            })
            .collect()
    };
    let merge_tail = |from: f64, segs: [&Prints; 2]| -> (f64, Vec<u32>) {
        let (a, b) = (segs[0], segs[1]);
        if b.tail.is_empty() {
            return (a.tail_from, a.tail.clone());
        }
        if a.tail.is_empty() {
            return (b.tail_from, b.tail.clone());
        }
        let from = from.min(a.tail_from).min(b.tail_from);
        let end = (a.tail_from + a.tail.len() as f64 * STEP)
            .max(b.tail_from + b.tail.len() as f64 * STEP);
        let total = ((end - from) / STEP).round() as usize;
        if total > 4000 {
            return if b.tail.len() >= a.tail.len() {
                (b.tail_from, b.tail.clone())
            } else {
                (a.tail_from, a.tail.clone())
            };
        }
        let off = |p: &Prints| ((p.tail_from - from) / STEP).round() as usize;
        let (oa, ob) = (off(a), off(b));
        let base_is_b = b.tail.len() >= a.tail.len();
        let out: Vec<u32> = (0..total)
            .map(|i| {
                let va = if i >= oa {
                    a.tail.get(i - oa).copied()
                } else {
                    None
                };
                let vb = if i >= ob {
                    b.tail.get(i - ob).copied()
                } else {
                    None
                };
                let (base, other) = if base_is_b { (vb, va) } else { (va, vb) };
                match (base, other) {
                    (Some(x), _) if x != 0 => x,
                    (_, Some(y)) => y,
                    (Some(x), _) => x,
                    _ => 0,
                }
            })
            .collect();
        (from, out)
    };
    let duration = if inc.duration > 0.0 {
        inc.duration
    } else {
        prev.duration
    };
    let (tail_from, tail) = merge_tail(prev.tail_from, [prev, inc]);
    Prints {
        duration,
        head: merge_head(&prev.head, &inc.head),
        tail_from,
        tail,
    }
}

/// Serialised read-modify-write: merges `inc` into whatever is stored for `id` right now (under
/// `PRINTS_LOCK`, so a concurrent idle fetch or tap cannot lose the other's coverage) and stores
/// the union atomically. Returns the merged prints.
pub fn merge_and_save_prints(cache: &Path, id: &str, inc: &Prints) -> Option<Prints> {
    let _guard = PRINTS_LOCK.lock().unwrap();
    let path = writes_path(cache, id);
    let prev = std::fs::read(&path).ok().and_then(|b| decode(&b));
    let merged = prev
        .as_ref()
        .map_or_else(|| inc.clone(), |p| merge_prints(p, inc));
    if std::fs::create_dir_all(cache).is_err() || !write_prints_atomic(&path, &merged) {
        return None;
    }
    Some(merged)
}

fn encode(p: &Prints) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(p.duration.to_le_bytes());
    b.extend(p.tail_from.to_le_bytes());
    b.extend((p.head.len() as u32).to_le_bytes());
    b.extend((p.tail.len() as u32).to_le_bytes());
    for x in p.head.iter().chain(&p.tail) {
        b.extend(x.to_le_bytes());
    }
    b
}

fn decode(b: &[u8]) -> Option<Prints> {
    let f =
        |o: usize| -> Option<f64> { Some(f64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?)) };
    let u =
        |o: usize| -> Option<u32> { Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?)) };
    let (duration, tail_from) = (f(0)?, f(8)?);
    let (h, t) = (u(16)? as usize, u(20)? as usize);
    if b.len() != 24 + 4 * (h + t) {
        return None;
    }
    let all: Vec<u32> = (0..h + t).map(|i| u(24 + 4 * i)).collect::<Option<_>>()?;
    Some(Prints {
        duration,
        tail_from,
        head: all[..h].to_vec(),
        tail: all[h..].to_vec(),
    })
}

/// What two neighbouring episodes share: (a's intro, b's intro, a's credits, b's credits), in seconds.
pub type Pair = (
    Option<[f64; 2]>,
    Option<[f64; 2]>,
    Option<[f64; 2]>,
    Option<[f64; 2]>,
);

pub fn compare(a: &Prints, b: &Prints) -> Pair {
    let frames = |s: f64| (s / STEP).round() as usize;
    let at = |from: f64, i: usize, n: usize, dur: f64| {
        let (mut s, mut e) = (from + i as f64 * STEP, from + (i + n) as f64 * STEP);
        // Within 3 s of either end of the file: from or to that end.
        if s < 3.0 {
            s = 0.0;
        }
        if dur - e < 15.0 {
            e = dur;
        }
        [round(s), round(e)]
    };
    let (mut ia, mut ib, mut ca, mut cb) = (None, None, None, None);
    if let Some((i, j, n)) = shared(&a.head, &b.head, frames(MIN_LEN), frames(INTRO_MAX)) {
        ia = Some(at(0.0, i, n, a.duration));
        ib = Some(at(0.0, j, n, b.duration));
    }
    if let Some((i, j, n)) = shared(&a.tail, &b.tail, frames(MIN_LEN), frames(CREDITS_MAX)) {
        ca = Some(at(a.tail_from, i, n, a.duration));
        cb = Some(at(b.tail_from, j, n, b.duration));
    }
    (ia, ib, ca, cb)
}

fn round(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// From what each neighbour shares with an episode, its intro (or credits): the stretch most of them agree on
/// (starts within 4 s), its longest version.
///
/// A full opening or ending song (75 s or more) needs one neighbour: some episodes lack it. Anything shorter needs
/// two neighbours that share all of it (their stretches the same length, within 3 s): a real intro is the same
/// whole piece each time, while a recurring piece of score under different scenes, or a "previously on" recap,
/// matches for lengths that differ (checked against frames of A Place Further than the Universe, and against
/// Rick and Morty, whose 30 s intro only some neighbours share in full).
pub fn pick(found: &[[f64; 2]], compared: usize) -> Option<[f64; 2]> {
    let len = |r: &[f64; 2]| r[1] - r[0];
    let mut best: Option<(usize, [f64; 2])> = None;
    for a in found {
        let like: Vec<&[f64; 2]> = found
            .iter()
            .filter(|b| (b[0] - a[0]).abs() <= 4.0)
            .collect();
        let longest = **like
            .iter()
            .max_by(|x, y| len(x).total_cmp(&len(y)))
            .unwrap();
        // How many of them agree on the length too.
        let whole = like
            .iter()
            .map(|m| {
                like.iter()
                    .filter(|o| (len(o) - len(m)).abs() <= 3.0)
                    .count()
            })
            .max()
            .unwrap_or(0);
        if best.map_or(true, |(n, r)| {
            whole > n || (whole == n && len(&longest) > len(&r))
        }) {
            best = Some((whole, longest));
        }
    }
    let (n, r) = best?;
    (len(&r) >= 75.0 || n >= 2 || compared <= 1).then_some(r)
}

/// `jasktv-core skips <file>…`: detection on these files in order (as neighbouring episodes), printed.
pub fn cli(files: &[String]) {
    if tools().is_none() {
        eprintln!("no ffmpeg/ffprobe found");
        return;
    }
    let cache = std::env::temp_dir().join("jasktv-skips-cli");
    let mut prints = Vec::new();
    for f in files {
        let p = PathBuf::from(f);
        let t = std::time::Instant::now();
        let Some(pr) = probe(&p) else {
            eprintln!("can't read {f}");
            return;
        };
        let (ci, cc) = from_chapters(&pr);
        let fp = prints_for(
            &cache,
            &format!(
                "{:x}",
                f.len() * 31 + f.bytes().map(|b| b as usize).sum::<usize>()
            ),
            std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0),
            &p,
            pr.duration,
        );
        eprintln!(
            "{:.1}s  {}  dur {:.0}s  chapters intro {:?} credits {:?}",
            t.elapsed().as_secs_f64(),
            p.file_name().unwrap().to_string_lossy(),
            pr.duration,
            ci,
            cc
        );
        prints.push(fp);
    }
    let mut best: Vec<(Option<[f64; 2]>, Option<[f64; 2]>)> = vec![(None, None); prints.len()];
    for i in 0..prints.len() {
        let Some(a) = &prints[i] else { continue };
        let (mut intros, mut credits, mut compared) = (Vec::new(), Vec::new(), 0);
        for j in i.saturating_sub(2)..(i + 3).min(prints.len()) {
            let Some(b) = prints[j].as_ref().filter(|_| j != i) else {
                continue;
            };
            let (ia, _, ca, _) = compare(a, b);
            compared += 1;
            intros.extend(ia);
            credits.extend(ca);
        }
        best[i] = (pick(&intros, compared), pick(&credits, compared));
    }
    for (i, (intro, credits)) in best.iter().enumerate() {
        let name = PathBuf::from(&files[i])
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        println!(
            "{i:>2}  intro {:<20} credits {:<20} {}",
            fmt(*intro),
            fmt(*credits),
            name
        );
    }
}

fn fmt(r: Option<[f64; 2]>) -> String {
    let t = |x: f64| format!("{}:{:04.1}", (x / 60.0) as u32, x % 60.0);
    r.map(|[a, b]| format!("{}–{}", t(a), t(b)))
        .unwrap_or("—".into())
}

#[cfg(test)]
mod part_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::time::Duration;

    /// 60 s of a rising tone, 8 kHz mono.
    fn tone() -> Vec<u8> {
        let n = 60 * 8000u32;
        let mut w = Vec::new();
        w.extend(b"RIFF");
        w.extend((36 + n * 2).to_le_bytes());
        w.extend(b"WAVEfmt ");
        w.extend(16u32.to_le_bytes());
        w.extend([1u8, 0, 1, 0]);
        w.extend(8000u32.to_le_bytes());
        w.extend(16000u32.to_le_bytes());
        w.extend([2u8, 0, 16, 0]);
        w.extend(b"data");
        w.extend((n * 2).to_le_bytes());
        for i in 0..n {
            let t = i as f64 / 8000.0;
            let v = (t * (300.0 + 15.0 * t) * std::f64::consts::TAU).sin() + 0.5 * (t * 1100.0 * std::f64::consts::TAU).sin() * (t * 0.7).sin();
            w.extend(((v * 9000.0) as i16).to_le_bytes());
        }
        w
    }

    /// A provider that sends about 20 s of the tone each second.
    fn slow(file: Vec<u8>) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}/a.wav", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let file = file.clone();
                std::thread::spawn(move || {
                    let mut c = c;
                    let mut head = Vec::new();
                    let mut b = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n") && c.read(&mut b).unwrap_or(0) == 1 {
                        head.push(b[0]);
                    }
                    let head = String::from_utf8_lossy(&head).to_lowercase();
                    let from: usize = head.split("range: bytes=").nth(1).and_then(|r| r.split('-').next()?.parse().ok()).unwrap_or(0);
                    let n = file.len();
                    let _ = write!(c, "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nContent-Range: bytes {from}-{}/{n}\r\nConnection: close\r\n\r\n", n - from, n - 1);
                    for part in file[from..].chunks(16_000) {
                        if c.write_all(part).is_err() {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                });
            }
        });
        at
    }

    #[test]
    fn a_long_read_is_made_in_turns_that_join_up() {
        if tools().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("jasktv-part-{}", std::process::id()));
        let at = slow(tone());
        let url = Path::new(&at);
        let one = Part::new(&dir, "one", 0.0, 60.0);
        assert_eq!(one.read_for(url, "", &Stop::default(), Duration::from_secs(60)), Turn::Whole);
        let (whole, sound) = one.take().unwrap();
        assert!((sound.len() as i64 - 60 * 32000).abs() < 3200, "{}", sound.len());

        let (mut turns, mut last) = (0, 0.0);
        loop {
            turns += 1;
            // A busy computer gets less out of each: a turn that gains nothing at all is what would go on for ever.
            assert!(turns < 80, "it gets on");
            // As a new core would find it.
            let part = Part::new(&dir, "many", 0.0, 60.0);
            let started = std::time::Instant::now();
            let turn = part.read_for(url, "", &Stop::default(), Duration::from_millis(1500));
            assert!(started.elapsed() < Duration::from_secs(4), "a turn ends in time");
            assert!(part.done() >= last);
            last = part.done();
            if turn == Turn::Whole {
                let (prints, joined) = part.take().unwrap();
                assert!((joined.len() as i64 - sound.len() as i64).abs() < 3200, "{} {}", joined.len(), sound.len());
                let same = prints.iter().zip(&whole).filter(|(a, b)| (**a ^ **b).count_ones() < 6).count();
                assert!(same * 10 >= whole.len() * 9, "{same} of {}", whole.len());
                break;
            }
        }
        assert!(turns > 1, "it took several");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "nothing left behind");
        let missing = Part::new(&dir, "missing", 0.0, 60.0);
        assert_eq!(missing.read_for(Path::new("http://127.0.0.1:9/a.wav"), "", &Stop::default(), Duration::from_secs(20)), Turn::Nothing);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
