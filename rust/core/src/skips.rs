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

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// Bumped when detection improves, so every file is looked at again.
pub const VERSION: u32 = 4;
/// Bumped only when the fingerprints themselves change (cached ones are thrown away: hours of decoding).
const PRINTS_VERSION: u32 = 1;

const RATE: usize = 8000;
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
    TOOLS.get_or_init(|| {
        let works = |p: &str| { let mut c = Command::new(p); c.arg("-version").stdout(Stdio::null()).stderr(Stdio::null()); hide_window(&mut c); c.status().is_ok_and(|s| s.success()) };
        let dirs = ["", "C:\\ProgramData\\chocolatey\\bin\\", "/usr/bin/", "/usr/local/bin/"];
        dirs.iter().map(|d| (format!("{d}ffmpeg"), format!("{d}ffprobe"))).find(|(f, p)| works(f) && works(p))
    }).as_ref()
}

/// A file's length and chapters (start, end, title).
pub struct Probe { pub duration: f64, pub chapters: Vec<(f64, f64, String)> }

pub fn probe(path: &Path) -> Option<Probe> {
    let (_, ffprobe) = tools()?;
    let mut c = Command::new(ffprobe);
    c.args(["-v", "error", "-show_entries", "format=duration", "-show_chapters", "-of", "json"]).arg(path);
    hide_window(&mut c);
    let out = c.output().ok()?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let duration = v["format"]["duration"].as_str()?.parse::<f64>().ok().filter(|d| *d > 0.0)?;
    let num = |x: &serde_json::Value| x.as_str().and_then(|s| s.parse::<f64>().ok());
    let chapters = v["chapters"].as_array().map(|a| a.iter().filter_map(|c| Some((num(&c["start_time"])?, num(&c["end_time"])?,
        c["tags"]["title"].as_str().unwrap_or("").trim().to_string()))).collect()).unwrap_or_default();
    Some(Probe { duration, chapters })
}

/// The intro and credits that chapters name, if any.
pub fn from_chapters(p: &Probe) -> (Option<[f64; 2]>, Option<[f64; 2]>) {
    let norm = |t: &str| t.to_lowercase().replace(['_', '-'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
    // "Intro" last: some releases use it for the cold open before the opening song.
    let is_opening = |t: &str| { let t = norm(t); matches!(t.as_str(), "op" | "opening" | "opening credits" | "opening titles"
        | "opening theme" | "opening song" | "title sequence" | "main titles" | "main title" | "theme song")
        || (t.starts_with("op") && t[2..].trim().parse::<u32>().is_ok()) || t.starts_with("opening ") };
    let is_intro = |t: &str| norm(t) == "intro";
    let is_credits = |t: &str| { let t = norm(t); matches!(t.as_str(), "ed" | "ending" | "credits" | "end credits" | "ending credits"
        | "closing credits" | "ending theme" | "ending song" | "end titles" | "outro")
        || (t.starts_with("ed") && t[2..].trim().parse::<u32>().is_ok()) || t.starts_with("ending ") };
    let sane = |(s, e): (f64, f64), max: f64| (e - s >= 5.0 && e - s <= max).then_some([s, e]);
    let early = |c: &&(f64, f64, String)| c.0 < p.duration * 0.5;
    let intro = p.chapters.iter().filter(early).find(|c| is_opening(&c.2)).or_else(|| p.chapters.iter().filter(early).find(|c| is_intro(&c.2)))
        .and_then(|c| sane((c.0, c.1), 300.0));
    let credits = p.chapters.iter().rev().find(|c| is_credits(&c.2) && c.0 > p.duration * 0.5).and_then(|c| sane((c.0, c.1), 900.0));
    (intro, credits)
}

/// Fingerprints of `len` seconds from `from`; 0 marks a silent frame (it never agrees with anything).
pub fn fingerprint(path: &Path, from: f64, len: f64) -> Option<Vec<u32>> {
    fingerprint_ua(path, from, len, "")
}

/// As `fingerprint`, with a User-Agent for provider URLs that require one.
pub fn fingerprint_ua(path: &Path, from: f64, len: f64, ua: &str) -> Option<Vec<u32>> {
    let (ffmpeg, _) = tools()?;
    let mut c = Command::new(ffmpeg);
    c.args(["-v", "error", "-nostdin", "-ss", &format!("{from:.3}"), "-t", &format!("{len:.3}")]);
    if !ua.is_empty() { c.args(["-user_agent", ua]); }
    c.arg("-i").arg(path)
        .args(["-map", "0:a:0", "-vn", "-sn", "-dn", "-ac", "1", "-ar", &RATE.to_string(), "-f", "s16le", "-"])
        .stdout(Stdio::piped()).stderr(Stdio::null()).stdin(Stdio::null());
    hide_window(&mut c);
    let mut child = c.spawn().ok()?;
    let mut bytes = Vec::with_capacity((len as usize + 1) * RATE * 2);
    child.stdout.take()?.read_to_end(&mut bytes).ok()?;
    let _ = child.wait();
    let pcm: Vec<f32> = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32).collect();
    if pcm.len() < FRAME * 4 { return None; }
    Some(prints(&pcm))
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
pub fn prints_of(pcm: &[f32]) -> Vec<u32> { prints(pcm) }

/// Log-mel features per second of mono 8 kHz audio: 32 triangular bands (100–4000 Hz), power averaged
/// over six Hann subframes per second. The classifier's input; `mel_quantize` is its wire form.
pub fn mel_features(pcm: &[f32]) -> Vec<[f32; 32]> {
    static FILTERS: OnceLock<Vec<[f32; 1025]>> = OnceLock::new();
    let filters = FILTERS.get_or_init(mel_filters);
    let hann: Vec<f32> = (0..2048).map(|n| (0.5 - 0.5 * (2.0 * std::f32::consts::PI * n as f32 / 2047.0).cos())).collect();
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 8000 <= pcm.len() {
        let mut power = [0f32; 1025];
        for off in (0..=5120).step_by(1024) {
            let mut re: Vec<f32> = (0..2048).map(|n| pcm[at + off + n] * hann[n]).collect();
            let mut im = vec![0f32; 2048];
            fft(&mut re, &mut im);
            for k in 0..1025 { power[k] += re[k] * re[k] + im[k] * im[k]; }
        }
        let mut feat = [0f32; 32];
        for b in 0..32 {
            let e: f32 = filters[b].iter().zip(&power).map(|(w, p)| w * p / 6.0).sum();
            feat[b] = (e + 1e-6).log10();
        }
        out.push(feat);
        at += 8000;
    }
    out
}

fn mel_filters() -> Vec<[f32; 1025]> {
    let hz2mel = |f: f32| 2595.0 * (1.0 + f / 700.0).log10();
    let mel2hz = |m: f32| 700.0 * (10f32.powf(m / 2595.0) - 1.0);
    let (lo, hi) = (hz2mel(100.0), hz2mel(4000.0));
    let edges: Vec<f32> = (0..34).map(|i| mel2hz(lo + (hi - lo) * i as f32 / 33.0)).collect();
    (0..32).map(|b| {
        let (l, c, r) = (edges[b], edges[b + 1], edges[b + 2]);
        let mut row = [0f32; 1025];
        for (k, w) in row.iter_mut().enumerate() {
            let f = k as f32 * 8000.0 / 2048.0;
            *w = if (l..=c).contains(&f) { (f - l) / (c - l) } else if (c..r).contains(&f) { (r - f) / (r - c) } else { 0.0 };
        }
        row
    }).collect()
}

/// Quantisation range for log-mel values on the wire (u8 per band per second).
pub const MEL_LOG_MIN: f32 = -6.0;
pub const MEL_LOG_MAX: f32 = 6.0;

pub fn mel_quantize(features: &[[f32; 32]]) -> Vec<Vec<u8>> {
    features.iter().map(|f| f.iter().map(|&v| {
        (((v - MEL_LOG_MIN) / (MEL_LOG_MAX - MEL_LOG_MIN)) * 255.0).round().clamp(0.0, 255.0) as u8
    }).collect()).collect()
}

/// The music-not-speech window classifier: logistic regression over standardised log-mel features,
/// trained offline on labelled intro/credits windows harvested from the library's own files
/// (415 known intros / 376 credits; held-out shows: window AUC 0.87, detection 4/7 within tolerance).
const MODEL_MEAN: [f32; 32] = [0.920575, 0.968019, 0.976174, 0.980867, 0.869383, 0.813231, 0.773320, 0.703178, 0.680951, 0.541795, 0.454107, 0.436861, 0.384151, 0.288891, 0.281366, 0.263256, 0.141715, 0.119675, 0.080337, 0.079060, 0.060147, -0.111538, -0.108882, -0.131360, -0.134371, -0.216241, -0.241544, -0.319254, -0.362911, -0.366633, -0.393758, -0.691148];
const MODEL_STD: [f32; 32] = [1.358677, 1.299136, 1.263494, 1.232406, 1.210961, 1.231152, 1.236745, 1.233238, 1.235729, 1.261815, 1.289403, 1.277712, 1.278775, 1.331533, 1.339051, 1.347002, 1.346377, 1.344812, 1.359930, 1.387519, 1.368257, 1.390219, 1.390064, 1.399617, 1.396146, 1.417033, 1.427792, 1.445432, 1.451691, 1.471438, 1.468858, 1.477270];
const MODEL_W: [f32; 32] = [1.342577, 0.351357, -0.341853, 0.483313, 0.008419, -0.577087, -0.614251, -0.596157, 0.069681, 0.205116, -0.109127, 0.506344, 0.381060, -0.155843, -0.347982, 0.019585, -0.241878, -0.251883, -0.461042, -0.258599, 0.370581, -0.188982, 0.902873, 0.715278, 0.734769, -0.157872, -0.008595, 0.068712, -0.105163, -0.242311, -0.011867, -0.710691];
const MODEL_BIAS: f32 = -0.377820;

/// P(window is sustained music without speech) for one second of log-mel features.
pub fn classify_window(feat: &[f32; 32]) -> f32 {
    let mut z = MODEL_BIAS;
    for i in 0..32 { z += MODEL_W[i] * (feat[i] - MODEL_MEAN[i]) / MODEL_STD[i]; }
    1.0 / (1.0 + (-z).exp())
}

pub fn mel_dequantize(q: &[u8]) -> [f32; 32] {
    let mut out = [0f32; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = MEL_LOG_MIN + (q.get(i).copied().unwrap_or(0) as f32 / 255.0) * (MEL_LOG_MAX - MEL_LOG_MIN);
    }
    out
}

fn prints(pcm: &[f32]) -> Vec<u32> {
    let window: Vec<f32> = (0..FRAME).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / FRAME as f32).cos()).collect();
    let edges = bands();
    let mut out = Vec::new();
    let mut prev: Option<[f32; 33]> = None;
    let (mut re, mut im) = (vec![0f32; FRAME], vec![0f32; FRAME]);
    let mut at = 0;
    while at + FRAME <= pcm.len() {
        let frame = &pcm[at..at + FRAME];
        let rms = (frame.iter().map(|x| x * x).sum::<f32>() / FRAME as f32).sqrt();
        for i in 0..FRAME { re[i] = frame[i] * window[i]; im[i] = 0.0; }
        fft(&mut re, &mut im);
        let mut e = [0f32; 33];
        for b in 0..33 {
            e[b] = (edges[b]..edges[b + 1].max(edges[b] + 1)).map(|k| re[k] * re[k] + im[k] * im[k]).sum::<f32>();
        }
        let fp = match prev {
            // Quieter than about -46 dBFS: silence, which every episode shares, so it can't count as agreement.
            Some(p) if rms > 160.0 => {
                let mut bits = 0u32;
                for b in 0..32 { if (e[b] - e[b + 1]) - (p[b] - p[b + 1]) > 0.0 { bits |= 1 << b; } }
                if bits == 0 { 1 } else { bits }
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
        while j & bit != 0 { j ^= bit; bit >>= 1; }
        j |= bit;
        if i < j { re.swap(i, j); im.swap(i, j); }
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
                re[b] = re[a] - tr; im[b] = im[a] - ti;
                re[a] += tr; im[a] += ti;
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
        let (i0, j0) = if shift >= 0 { (shift as usize, 0) } else { (0, (-shift) as usize) };
        let len = (a.len() - i0).min(b.len() - j0);
        if len < min || len < best.map_or(0, |x| x.2) { continue; }
        v.clear();
        v.extend((0..len).map(|k| { let (x, y) = (a[i0 + k], b[j0 + k]);
            if x == 0 || y == 0 { 0 } else if (x ^ y).count_ones() <= CLOSE { 1 } else { -1 } }));
        // Cheap check first: a shared stretch of `min` frames has a good share of them agreeing.
        if v.iter().filter(|&&x| x == 1).count() < min / 3 { continue; }
        agrees.clear(); sounds.clear(); agrees.push(0u32); sounds.push(0u32);
        for &x in &v { agrees.push(agrees.last().unwrap() + (x == 1) as u32); sounds.push(sounds.last().unwrap() + (x != 0) as u32); }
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
                if start.is_none() { start = Some(k); }
                last = k;
            } else if let Some(s) = start {
                if k == len || k - last > BRIDGE {
                    let n = last + 1 - s;
                    if n >= min && n > best.map_or(0, |x| x.2) { best = Some((i0 + s, j0 + s, n)); }
                    start = None;
                }
            }
        }
    }
    best.filter(|x| x.2 <= max)
}

/// One file's fingerprints near its start and end, cached on disk (keyed by id and size) so a new episode only
/// costs its own decoding.
pub struct Prints { pub duration: f64, pub head: Vec<u32>, pub tail_from: f64, pub tail: Vec<u32> }

pub fn prints_for(cache: &Path, id: &str, size: u64, path: &Path, duration: f64) -> Option<Prints> {
    let file = cache.join(format!("{id}-{size}-v{PRINTS_VERSION}.fp"));
    if let Ok(b) = std::fs::read(&file) { if let Some(p) = decode(&b) { return Some(p); } }
    let head_len = (duration * 0.4).min(START_MAX);
    let tail_len = (duration * 0.3).min(END_MAX);
    let tail_from = (duration - tail_len).max(0.0);
    let head = fingerprint(path, 0.0, head_len)?;
    let tail = fingerprint(path, tail_from, tail_len)?;
    let p = Prints { duration, head, tail_from, tail };
    let _ = std::fs::create_dir_all(cache);
    let _ = std::fs::write(&file, encode(&p));
    Some(p)
}

/// Stores prints a client fingerprinted during playback (keyed by the caller's id, no size: the
/// provider's size isn't always known, and the id already names the file).
pub fn save_prints(cache: &Path, id: &str, p: &Prints) -> bool {
    if std::fs::create_dir_all(cache).is_err() { return false; }
    std::fs::write(cache.join(format!("{id}-v{PRINTS_VERSION}.fp")), encode(p)).is_ok()
}

/// Prints stored by `save_prints` (or by `prints_for`'s cache, for its ids).
pub fn read_prints(cache: &Path, id: &str) -> Option<Prints> {
    decode(&std::fs::read(cache.join(format!("{id}-v{PRINTS_VERSION}.fp"))).ok()?)
}

fn encode(p: &Prints) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(p.duration.to_le_bytes()); b.extend(p.tail_from.to_le_bytes());
    b.extend((p.head.len() as u32).to_le_bytes()); b.extend((p.tail.len() as u32).to_le_bytes());
    for x in p.head.iter().chain(&p.tail) { b.extend(x.to_le_bytes()); }
    b
}

fn decode(b: &[u8]) -> Option<Prints> {
    let f = |o: usize| -> Option<f64> { Some(f64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?)) };
    let u = |o: usize| -> Option<u32> { Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?)) };
    let (duration, tail_from) = (f(0)?, f(8)?);
    let (h, t) = (u(16)? as usize, u(20)? as usize);
    if b.len() != 24 + 4 * (h + t) { return None; }
    let all: Vec<u32> = (0..h + t).map(|i| u(24 + 4 * i)).collect::<Option<_>>()?;
    Some(Prints { duration, tail_from, head: all[..h].to_vec(), tail: all[h..].to_vec() })
}

/// What two neighbouring episodes share: (a's intro, b's intro, a's credits, b's credits), in seconds.
pub type Pair = (Option<[f64; 2]>, Option<[f64; 2]>, Option<[f64; 2]>, Option<[f64; 2]>);

pub fn compare(a: &Prints, b: &Prints) -> Pair {
    let frames = |s: f64| (s / STEP).round() as usize;
    let at = |from: f64, i: usize, n: usize, dur: f64| {
        let (mut s, mut e) = (from + i as f64 * STEP, from + (i + n) as f64 * STEP);
        // Within 3 s of either end of the file: from or to that end.
        if s < 3.0 { s = 0.0; }
        if dur - e < 15.0 { e = dur; }
        [round(s), round(e)]
    };
    let (mut ia, mut ib, mut ca, mut cb) = (None, None, None, None);
    if let Some((i, j, n)) = shared(&a.head, &b.head, frames(MIN_LEN), frames(INTRO_MAX)) {
        ia = Some(at(0.0, i, n, a.duration)); ib = Some(at(0.0, j, n, b.duration));
    }
    if let Some((i, j, n)) = shared(&a.tail, &b.tail, frames(MIN_LEN), frames(CREDITS_MAX)) {
        ca = Some(at(a.tail_from, i, n, a.duration)); cb = Some(at(b.tail_from, j, n, b.duration));
    }
    (ia, ib, ca, cb)
}

fn round(x: f64) -> f64 { (x * 10.0).round() / 10.0 }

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
        let like: Vec<&[f64; 2]> = found.iter().filter(|b| (b[0] - a[0]).abs() <= 4.0).collect();
        let longest = **like.iter().max_by(|x, y| len(x).total_cmp(&len(y))).unwrap();
        // How many of them agree on the length too.
        let whole = like.iter().map(|m| like.iter().filter(|o| (len(o) - len(m)).abs() <= 3.0).count()).max().unwrap_or(0);
        if best.map_or(true, |(n, r)| whole > n || (whole == n && len(&longest) > len(&r))) { best = Some((whole, longest)); }
    }
    let (n, r) = best?;
    (len(&r) >= 75.0 || n >= 2 || compared <= 1).then_some(r)
}

/// `jasktv-core skips <file>…`: detection on these files in order (as neighbouring episodes), printed.
pub fn cli(files: &[String]) {
    if tools().is_none() { eprintln!("no ffmpeg/ffprobe found"); return; }
    let cache = std::env::temp_dir().join("jasktv-skips-cli");
    let mut prints = Vec::new();
    for f in files {
        let p = PathBuf::from(f);
        let t = std::time::Instant::now();
        let Some(pr) = probe(&p) else { eprintln!("can't read {f}"); return; };
        let (ci, cc) = from_chapters(&pr);
        let fp = prints_for(&cache, &format!("{:x}", f.len() * 31 + f.bytes().map(|b| b as usize).sum::<usize>()), std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0), &p, pr.duration);
        eprintln!("{:.1}s  {}  dur {:.0}s  chapters intro {:?} credits {:?}", t.elapsed().as_secs_f64(), p.file_name().unwrap().to_string_lossy(), pr.duration, ci, cc);
        prints.push(fp);
    }
    let mut best: Vec<(Option<[f64; 2]>, Option<[f64; 2]>)> = vec![(None, None); prints.len()];
    for i in 0..prints.len() {
        let Some(a) = &prints[i] else { continue };
        let (mut intros, mut credits, mut compared) = (Vec::new(), Vec::new(), 0);
        for j in i.saturating_sub(2)..(i + 3).min(prints.len()) {
            let Some(b) = prints[j].as_ref().filter(|_| j != i) else { continue };
            let (ia, _, ca, _) = compare(a, b);
            compared += 1;
            intros.extend(ia); credits.extend(ca);
        }
        best[i] = (pick(&intros, compared), pick(&credits, compared));
    }
    for (i, (intro, credits)) in best.iter().enumerate() {
        let name = PathBuf::from(&files[i]).file_name().unwrap().to_string_lossy().to_string();
        println!("{i:>2}  intro {:<20} credits {:<20} {}", fmt(*intro), fmt(*credits), name);
    }
}

fn fmt(r: Option<[f64; 2]>) -> String {
    let t = |x: f64| format!("{}:{:04.1}", (x / 60.0) as u32, x % 60.0);
    r.map(|[a, b]| format!("{}–{}", t(a), t(b))).unwrap_or("—".into())
}
