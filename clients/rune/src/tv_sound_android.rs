//! Sound for a film on a TV receiver, on Android: core asks for it part by part, and the device's own decoders and AAC
//! encoder make it (NdkMediaCodec.h, in every Android since 5). What tv_sound.rs does with FFmpeg on Windows. Which sounds a
//! device can read differs: Dolby needs a licence that most phones and TVs have, DTS hardly any.
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_long, c_void, CStr};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

type Raw = *mut c_void;

#[repr(C)]
#[derive(Default)]
struct Info { offset: i32, size: i32, us: i64, flags: u32 }

#[link(name = "mediandk")]
unsafe extern "C" {
    fn AMediaCodec_createDecoderByType(mime: *const c_char) -> Raw;
    fn AMediaCodec_createEncoderByType(mime: *const c_char) -> Raw;
    fn AMediaCodec_configure(codec: Raw, format: Raw, surface: Raw, crypto: Raw, flags: u32) -> c_int;
    fn AMediaCodec_start(codec: Raw) -> c_int;
    fn AMediaCodec_stop(codec: Raw) -> c_int;
    fn AMediaCodec_delete(codec: Raw) -> c_int;
    fn AMediaCodec_dequeueInputBuffer(codec: Raw, wait_us: i64) -> isize;
    fn AMediaCodec_getInputBuffer(codec: Raw, i: usize, room: *mut usize) -> *mut u8;
    // The offset is an off_t of the size of a long, on 32 bits too.
    fn AMediaCodec_queueInputBuffer(codec: Raw, i: usize, offset: c_long, size: usize, us: u64, flags: u32) -> c_int;
    fn AMediaCodec_dequeueOutputBuffer(codec: Raw, info: *mut Info, wait_us: i64) -> isize;
    fn AMediaCodec_getOutputBuffer(codec: Raw, i: usize, room: *mut usize) -> *mut u8;
    fn AMediaCodec_releaseOutputBuffer(codec: Raw, i: usize, render: bool) -> c_int;
    fn AMediaCodec_getOutputFormat(codec: Raw) -> Raw;
    fn AMediaFormat_new() -> Raw;
    fn AMediaFormat_delete(format: Raw) -> c_int;
    fn AMediaFormat_getInt32(format: Raw, name: *const c_char, out: *mut i32) -> bool;
    fn AMediaFormat_setInt32(format: Raw, name: *const c_char, value: i32);
    fn AMediaFormat_setString(format: Raw, name: *const c_char, value: *const c_char);
    fn AMediaFormat_setBuffer(format: Raw, name: *const c_char, data: *const c_void, size: usize);
}

const ENCODE: u32 = 1;
const CONFIG: u32 = 2;
const END: u32 = 4;
const FORMAT_CHANGED: isize = -2;
const AAC: &CStr = c"audio/mp4a-latm";
const RATE: u32 = 48_000;
/// The samples of a frame of AAC.
const FRAME: usize = 1024;
/// Plain AAC, 48 kHz, stereo: what the encoder here makes, and what core tells the TV.
const SETUP: [u8; 2] = [0x11, 0x90];

/// Android's name for what Matroska calls `codec`.
fn mime(codec: &str) -> Option<&'static CStr> {
    Some(match codec {
        c if c.starts_with("A_AAC") => AAC,
        "A_AC3" => c"audio/ac3",
        "A_EAC3" => c"audio/eac3",
        c if c.starts_with("A_DTS") => c"audio/vnd.dts",
        "A_TRUEHD" => c"audio/true-hd",
        "A_MPEG/L3" => c"audio/mpeg",
        "A_FLAC" => c"audio/flac",
        "A_OPUS" => c"audio/opus",
        _ => return None,
    })
}

/// How long a packet is in seconds, where all are the same, to notice when a decoder swallows the first.
fn packet_long(codec: &str, rate: u32) -> Option<f64> {
    let samples = match codec {
        "A_AC3" | "A_EAC3" => 1536.0,
        c if c.starts_with("A_AAC") => 1024.0,
        "A_MPEG/L3" if rate >= 32_000 => 1152.0,
        _ => return None,
    };
    (rate > 0).then(|| samples / rate as f64)
}

struct Format(Raw);

impl Format {
    fn new(mime: &CStr, rate: u32, channels: u32, most: usize) -> Format {
        // SAFETY: a new format takes any name and value; the strings end in a zero and are copied.
        unsafe {
            let f = AMediaFormat_new();
            AMediaFormat_setString(f, c"mime".as_ptr(), mime.as_ptr());
            AMediaFormat_setInt32(f, c"sample-rate".as_ptr(), rate as i32);
            AMediaFormat_setInt32(f, c"channel-count".as_ptr(), channels as i32);
            AMediaFormat_setInt32(f, c"max-input-size".as_ptr(), most as i32);
            Format(f)
        }
    }
    fn number(&self, name: &CStr, value: i32) {
        // SAFETY: as above.
        unsafe { AMediaFormat_setInt32(self.0, name.as_ptr(), value) }
    }
    fn bytes(&self, name: &CStr, value: &[u8]) {
        // SAFETY: as above; the bytes are copied.
        unsafe { AMediaFormat_setBuffer(self.0, name.as_ptr(), value.as_ptr().cast(), value.len()) }
    }
    fn get(&self, name: &CStr) -> Option<i32> {
        let mut out = 0;
        // SAFETY: `out` outlives the call.
        unsafe { AMediaFormat_getInt32(self.0, name.as_ptr(), &mut out) }.then_some(out)
    }
}

impl Drop for Format {
    // SAFETY: it is this one's alone.
    fn drop(&mut self) { unsafe { AMediaFormat_delete(self.0); } }
}

/// How the samples that come out of a decoder are laid out.
#[derive(Clone, Copy)]
struct Shape { rate: u32, channels: usize, mask: u32, encoding: i32 }

struct Codec(Raw);

impl Codec {
    fn open(raw: Raw, format: &Format, flags: u32) -> Option<Codec> {
        if raw.is_null() { return None; }
        let codec = Codec(raw);
        // SAFETY: both are live; there is no surface and nothing is encrypted.
        let ready = unsafe { AMediaCodec_configure(raw, format.0, std::ptr::null_mut(), std::ptr::null_mut(), flags) == 0 && AMediaCodec_start(raw) == 0 };
        ready.then_some(codec)
    }

    fn shape(&self) -> Option<Shape> {
        // SAFETY: the format handed over is ours to delete, which `Format` does.
        let f = Format(unsafe { AMediaCodec_getOutputFormat(self.0) });
        if f.0.is_null() { std::mem::forget(f); return None; }
        let (rate, channels) = (f.get(c"sample-rate")?, f.get(c"channel-count")?);
        (rate > 0 && channels > 0).then(|| Shape { rate: rate as u32, channels: channels as usize, mask: f.get(c"channel-mask").unwrap_or(0) as u32, encoding: f.get(c"pcm-encoding").unwrap_or(2) })
    }

    /// Puts all of `feed` through, each with its time in µs, and hands on what comes out. False: it broke off on the way.
    fn run(&self, feed: &[(&[u8], u64)], mut out: impl FnMut(&[u8], &Info, Option<Shape>)) -> bool {
        const PATIENCE: Duration = Duration::from_secs(4);
        let (mut next, mut shape, mut moved) = (0, None, Instant::now());
        loop {
            if next <= feed.len() {
                // SAFETY: a buffer it hands out is this thread's until it is queued, and `room` long.
                unsafe {
                    let i = AMediaCodec_dequeueInputBuffer(self.0, 2000);
                    if i >= 0 {
                        let mut room = 0;
                        let to = AMediaCodec_getInputBuffer(self.0, i as usize, &mut room);
                        if to.is_null() { return false; }
                        let (data, us, flags) = match feed.get(next) {
                            Some((data, us)) => (*data, *us, 0),
                            None => (&[][..], feed.last().map_or(0, |f| f.1), END),
                        };
                        // One that is too long can only be damaged: it is passed over.
                        let size = if data.len() <= room { data.len() } else { 0 };
                        std::ptr::copy_nonoverlapping(data.as_ptr(), to, size);
                        if AMediaCodec_queueInputBuffer(self.0, i as usize, 0, size, us, flags) != 0 { return false; }
                        next += 1;
                        moved = Instant::now();
                    }
                }
            }
            loop {
                let mut info = Info::default();
                // SAFETY: as above, for what comes out, which is given back at once.
                unsafe {
                    let i = AMediaCodec_dequeueOutputBuffer(self.0, &mut info, if next > feed.len() { 10_000 } else { 0 });
                    if i >= 0 {
                        let mut room = 0;
                        let from = AMediaCodec_getOutputBuffer(self.0, i as usize, &mut room);
                        let (at, size) = (info.offset.max(0) as usize, info.size.max(0) as usize);
                        if !from.is_null() && size > 0 && at + size <= room {
                            if shape.is_none() { shape = self.shape(); }
                            out(std::slice::from_raw_parts(from.add(at), size), &info, shape);
                        }
                        AMediaCodec_releaseOutputBuffer(self.0, i as usize, false);
                        moved = Instant::now();
                        if info.flags & END != 0 { return true; }
                    } else if i == FORMAT_CHANGED {
                        shape = self.shape();
                    } else if i < -3 {
                        return false;
                    } else {
                        break;
                    }
                }
            }
            if moved.elapsed() > PATIENCE { return false; }
        }
    }
}

impl Drop for Codec {
    // SAFETY: it is this one's alone.
    fn drop(&mut self) { unsafe { AMediaCodec_stop(self.0); AMediaCodec_delete(self.0); } }
}

/// How much of each channel goes to the left and to the right, in the order Android lays them out: that of the bits in
/// `mask`. As FFmpeg mixes them on Windows: nothing of the bass channel, and all of it lowered so that it can't be too loud.
fn mixing(channels: usize, mask: u32) -> Vec<(f32, f32)> {
    let half = std::f32::consts::FRAC_1_SQRT_2;
    // Android counts from 4, as its bits do. None given: what so many channels usually are.
    let mask = if mask.count_ones() as usize == channels { mask } else {
        match channels { 1 => 0x4, 2 => 0xC, 3 => 0x1C, 4 => 0xCC, 5 => 0xDC, 6 => 0xFC, 7 => 0x4FC, 8 => 0x18FC, _ => 0 }
    };
    if channels == 1 { return vec![(1.0, 1.0)]; }
    let mut each: Vec<(f32, f32)> = (0..32).filter(|b| mask & 1 << b != 0).map(|b| match 1u32 << b {
        0x4 => (1.0, 0.0),
        0x8 => (0.0, 1.0),
        // The centre.
        0x10 => (half, half),
        // The bass.
        0x20 => (0.0, 0.0),
        // Behind, and at the sides.
        0x40 | 0x800 => (half, 0.0),
        0x80 | 0x1000 => (0.0, half),
        // Between the front and the centre.
        0x100 => (0.92, 0.38),
        0x200 => (0.38, 0.92),
        // Straight behind.
        0x400 => (0.5, 0.5),
        _ => (0.0, 0.0),
    }).collect();
    each.resize(channels, (0.0, 0.0));
    let most = each.iter().fold((0.0f32, 0.0f32), |a, c| (a.0 + c.0, a.1 + c.1));
    let by = most.0.max(most.1).max(1.0);
    each.iter_mut().for_each(|c| { c.0 /= by; c.1 /= by; });
    each
}

/// Puts what a decoder gave behind `out`, mixed to left and right.
fn mix(data: &[u8], shape: Shape, out: &mut Vec<[f32; 2]>) {
    let wide = match shape.encoding { 4 | 22 => 4, 21 => 3, _ => 2 };
    let sample = |b: &[u8]| match shape.encoding {
        4 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        22 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
        21 => i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2_147_483_648.0,
        _ => i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0,
    };
    let each = mixing(shape.channels, shape.mask);
    out.extend(data.chunks_exact(wide * shape.channels).map(|frame| {
        frame.chunks_exact(wide).zip(&each).fold([0.0, 0.0], |a, (b, (l, r))| { let v = sample(b); [a[0] + v * l, a[1] + v * r] })
    }));
}

/// `from` at 48 kHz: each new sample out of the 32 around it, weighed by a sinc in a Hann window.
fn at_48k(from: Vec<[f32; 2]>, rate: u32) -> Vec<[f32; 2]> {
    if rate == RATE || from.is_empty() { return from; }
    const REACH: i64 = 16;
    let (mut a, mut b) = (RATE, rate);
    while b > 0 { (a, b) = (b, a % b); }
    // Where a new sample lies between two old ones repeats after so many.
    let (up, down) = ((RATE / a) as i64, (rate / a) as i64);
    let cut = (RATE as f64 / rate as f64).min(1.0);
    let weights: Vec<[f32; 2 * REACH as usize]> = (0..up).map(|p| {
        let mut w = [0.0f64; 2 * REACH as usize];
        for (k, w) in w.iter_mut().enumerate() {
            let x = (k as i64 - REACH + 1) as f64 - p as f64 / up as f64;
            let turn = std::f64::consts::PI * x * cut;
            let sinc = if turn.abs() < 1e-9 { 1.0 } else { turn.sin() / turn };
            *w = sinc * (0.5 + 0.5 * (std::f64::consts::PI * x / REACH as f64).cos());
        }
        let sum: f64 = w.iter().sum();
        w.map(|w| (w / sum) as f32)
    }).collect();
    let long = from.len() as i64 * up / down;
    (0..long).map(|n| {
        let at = n * down;
        let first = at / up - REACH + 1;
        weights[(at % up) as usize].iter().enumerate().fold([0.0, 0.0], |a, (k, w)| {
            match usize::try_from(first + k as i64).ok().and_then(|i| from.get(i)) { Some(s) => [a[0] + s[0] * w, a[1] + s[1] * w], None => a }
        })
    }).collect()
}

fn decode(codec: &str, setup: &[u8], rate: u32, channels: u32, packets: &[&[u8]]) -> Option<Vec<i16>> {
    let mime = mime(codec)?;
    let most = packets.iter().map(|p| p.len()).max()?.max(8192);
    let format = Format::new(mime, rate, channels, most);
    if !setup.is_empty() { format.bytes(c"csd-0", setup); }
    if codec == "A_OPUS" {
        // Nothing is to be left out at the beginning, which here is hardly ever that of the film.
        for name in [c"csd-1", c"csd-2"] { format.bytes(name, &0i64.to_ne_bytes()); }
    }
    // SAFETY: the name ends in a zero.
    let with = Codec::open(unsafe { AMediaCodec_createDecoderByType(mime.as_ptr()) }, &format, 0)?;
    let long = packet_long(codec, rate);
    let feed: Vec<(&[u8], u64)> = packets.iter().enumerate().map(|(i, p)| (*p, long.map_or(i as f64, |l| i as f64 * l * 1e6) as u64)).collect();
    let (mut out, mut at): (Vec<[f32; 2]>, u32) = (vec![], 0);
    let whole = with.run(&feed, |data, info, shape| {
        let Some(shape) = shape else { return };
        if at == 0 {
            at = shape.rate;
            // The first packets gave nothing: silence in their place, so that the rest is heard when it should be.
            if let Some(long) = long.filter(|l| info.us as f64 / 1e6 > l / 2.0) {
                out.resize(((info.us as f64 / 1e6).min(long * packets.len() as f64) * at as f64) as usize, [0.0; 2]);
            }
        }
        if shape.rate == at { mix(data, shape, &mut out); }
    });
    if !whole { eprintln!("tv: the decoder for {codec} broke off after {} samples", out.len()); }
    if out.is_empty() { return None; }
    Some(at_48k(out, at).into_iter().flatten().map(|v| (v * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16).collect())
}

/// AAC of `samples` just as the encoder makes it.
fn frames_of(samples: &[i16]) -> Option<Vec<Vec<u8>>> {
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let format = Format::new(AAC, RATE, 2, FRAME * 4);
    format.number(c"bitrate", 256_000);
    format.number(c"aac-profile", 2);
    // SAFETY: the name ends in a zero.
    let with = Codec::open(unsafe { AMediaCodec_createEncoderByType(AAC.as_ptr()) }, &format, ENCODE)?;
    let feed: Vec<(&[u8], u64)> = bytes.chunks(FRAME * 4).enumerate().map(|(i, b)| (b, (i * FRAME) as u64 * 1_000_000 / RATE as u64)).collect();
    let mut out = vec![];
    with.run(&feed, |data, info, _| if info.flags & CONFIG == 0 { out.push(data.to_vec()) }).then_some(out)
}

/// How many samples later than they went in they come out of the AAC of this device's encoder. That differs from one to
/// another and none says it, so it is measured once: noise goes in, and is looked for in what comes back.
fn late() -> Option<usize> {
    static LATE: OnceLock<Option<usize>> = OnceLock::new();
    *LATE.get_or_init(|| {
        const AT: usize = 8 * FRAME;
        const LONG: usize = FRAME;
        const MOST: usize = 6 * FRAME;
        let mut seed = 1u32;
        let noise: Vec<i16> = (0..LONG).map(|_| { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); ((seed >> 18) as i16) - 8192 }).collect();
        let mut line = vec![0i16; (AT + LONG + MOST) * 2];
        for (i, v) in noise.iter().enumerate() { line[(AT + i) * 2..][..2].fill(*v); }
        let frames = frames_of(&line)?;
        let packets: Vec<&[u8]> = frames.iter().map(Vec::as_slice).collect();
        let back = decode("A_AAC", &SETUP, RATE, 2, &packets)?;
        let alike = |by: usize| noise.iter().enumerate().map(|(i, v)| *v as i64 * back.get((AT + by + i) * 2).copied().unwrap_or(0) as i64).sum::<i64>();
        let all: i64 = noise.iter().map(|v| (*v as i64).pow(2)).sum();
        let (best, by) = (0..MOST).map(|by| (alike(by), by)).max()?;
        eprintln!("tv: this device's AAC is {by} samples late ({}% alike)", best * 100 / all);
        // Not found for certain: sound that is off would be worse than being told that it can't be done.
        (best > all / 3).then_some(by)
    })
}

/// How many samples of silence go first, and how many frames are then left out, so that the first frame that stays is the
/// one before the first sample.
fn lead(late: usize) -> (usize, usize) {
    let whole = late.div_ceil(FRAME).max(1);
    (whole * FRAME - late, whole - 1)
}

pub(crate) struct Codecs;

impl jasktv_core::SoundMaker for Codecs {
    fn reads(&self, codec: &str) -> bool {
        static KNOWN: Mutex<Option<HashMap<&'static CStr, bool>>> = Mutex::new(None);
        let Some(mime) = mime(codec) else { return false };
        *KNOWN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().entry(mime).or_insert_with(|| {
            // SAFETY: the name ends in a zero, and one that was never started may be deleted.
            unsafe {
                let raw = AMediaCodec_createDecoderByType(mime.as_ptr());
                if !raw.is_null() { AMediaCodec_delete(raw); }
                !raw.is_null()
            }
        })
    }

    fn decode(&self, codec: &str, setup: &[u8], rate: u32, channels: u32, packets: &[&[u8]]) -> Option<Vec<i16>> {
        decode(codec, setup, rate, channels, packets)
    }

    fn encode(&self, samples: &[i16]) -> Option<Vec<Vec<u8>>> {
        let (silence, skip) = lead(late()?);
        let count = (samples.len() / 2).div_ceil(FRAME) + 1;
        // Enough behind it that the encoder lets go of the last frame as well.
        let mut line = vec![0i16; silence * 2];
        line.extend_from_slice(samples);
        line.resize((count + skip + 3) * FRAME * 2, 0);
        let frames: Vec<Vec<u8>> = frames_of(&line)?.into_iter().skip(skip).take(count).collect();
        (frames.len() == count).then_some(frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_frame_is_the_one_before_the_first_sample() {
        assert_eq!(lead(1024), (0, 0));
        assert_eq!(lead(2048), (0, 1));
        assert_eq!(lead(1600), (448, 1));
        assert_eq!(lead(0), (1024, 0));
    }

    #[test]
    fn surround_is_mixed_to_two() {
        let six = mixing(6, 0);
        assert_eq!(six.len(), 6);
        assert_eq!(six[3], (0.0, 0.0), "the bass");
        assert!((six.iter().map(|c| c.0).sum::<f32>() - 1.0).abs() < 1e-5);
        assert_eq!(mixing(2, 0xC), vec![(1.0, 0.0), (0.0, 1.0)]);
    }

    #[test]
    fn another_rate_keeps_its_length_and_its_tone() {
        let tone: Vec<[f32; 2]> = (0..44_100).map(|i| [(i as f32 * 440.0 * std::f32::consts::TAU / 44_100.0).sin() * 0.5; 2]).collect();
        let out = at_48k(tone, 44_100);
        assert_eq!(out.len(), 48_000);
        let off = (100..47_900).map(|i| (out[i][0] - (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5).abs()).fold(0.0, f32::max);
        assert!(off < 0.01, "{off}");
    }
}
