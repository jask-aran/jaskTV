//! The sound of a part: the film's own frames of AAC, or the sound made into stereo AAC so that one part goes on where the
//! one before it ended.
use super::film::{Codec, Frame, Track};
use super::Trouble;
use std::io::{Read, Write};
use std::process::{Command, Stdio};

/// What a decoder has to know of the AAC made here: the plain kind, 48 kHz, stereo.
pub(crate) const SETUP: [u8; 2] = [0x11, 0x90];
const FRAME: i64 = 1024;
const RATE: i64 = 48_000;

/// Turns sound into other sound: samples are 48 kHz stereo, left and right in turn.
pub trait Maker: Send + Sync {
    /// Whether it can read a sound at all. A phone or TV may have no decoder for some.
    fn reads(&self, _codec: &str) -> bool { true }
    /// The samples of `packets`, one after another. `codec` is Matroska's name for it.
    fn decode(&self, codec: &str, setup: &[u8], rate: u32, channels: u32, packets: &[&[u8]]) -> Option<Vec<i16>>;
    /// AAC of `samples`. The first frame is the one before the first sample, as every encoder makes one.
    fn encode(&self, samples: &[i16]) -> Option<Vec<Vec<u8>>>;
}

/// Matroska's name for a sound, which a maker knows it by.
fn name(codec: &Codec) -> Option<&str> {
    Some(match codec {
        Codec::Aac => "A_AAC",
        Codec::Ac3 => "A_AC3",
        Codec::Eac3 => "A_EAC3",
        Codec::Other(c) => c,
        _ => return None,
    })
}

/// The sound to take when `wanted` is asked for: that one, or where this device can't read it, one in the same language
/// that it can. Never one in another language, which would seem a mistake.
pub(crate) fn readable<'a>(wanted: &'a Track, sounds: &[&'a Track], maker: &dyn Maker) -> &'a Track {
    let can = |t: &Track| t.goes_as_it_is() || name(&t.codec).is_some_and(|n| maker.reads(n));
    if can(wanted) {
        return wanted;
    }
    // The one with the most channels: a commentary has few. Of equals, the first.
    sounds.iter().rev().copied().filter(|t| can(t) && super::same_language(&t.language, &wanted.language)).max_by_key(|t| t.channels).unwrap_or(wanted)
}

/// When the sound of the part from `span.0` to `span.1` begins, in its own ticks, and its frames.
pub(crate) fn part(t: &Track, packets: &[&Frame], span: (i64, i64), as_it_is: bool, grid: &mut Option<i64>, maker: &dyn Maker) -> Result<(u64, Vec<Vec<u8>>), Trouble> {
    let Some(first) = packets.first() else { return Ok((0, vec![])) };
    let rate = if as_it_is { t.rate as i64 } else { RATE };
    let at = |ns: i64| (ns as i128 * rate as i128 / 1_000_000_000) as i64;
    let round = |ns: i64| ((ns as i128 * rate as i128 + 500_000_000) / 1_000_000_000) as i64;
    let up = |n: i64| n.div_euclid(FRAME) + i64::from(n.rem_euclid(FRAME) > 0);
    if as_it_is {
        // The frames of the file, each at its place on a line of frames without gaps.
        let zero = *grid.get_or_insert(round(first.ns));
        let place = |f: &Frame| { let n = round(f.ns) - zero; zero + (n + FRAME / 2).div_euclid(FRAME) * FRAME };
        let mine: Vec<&&Frame> = packets.iter().filter(|f| place(f) >= at(span.0) && (span.1 == i64::MAX || place(f) < at(span.1))).collect();
        let begins = mine.first().map_or(0, |f| place(f)).max(0) as u64;
        return Ok((begins, mine.into_iter().map(|f| f.data.clone()).collect()));
    }
    let codec = name(&t.codec).ok_or(Trouble::Format("its sound can't be read"))?;
    let n0 = up(at(span.0));
    // Three frames before the first, so that nothing is heard of where the encoder began.
    let from = (n0 - 3) * FRAME;
    let long = |f: &Frame| f.long.or(t.packet_ns()).unwrap_or(0);
    let mut have: Vec<(i64, Vec<i16>)> = vec![];
    let mut k = 0;
    while k < packets.len() {
        // As long as nothing is missing in between, it is decoded in one go.
        let mut e = k + 1;
        while e < packets.len() && (packets[e].ns - packets[e - 1].ns - long(packets[e - 1]) < 80_000_000 || long(packets[e - 1]) == 0) {
            e += 1;
        }
        let data: Vec<&[u8]> = packets[k..e].iter().map(|f| f.data.as_slice()).collect();
        let samples = maker.decode(codec, &t.setup, t.rate, t.channels, &data).ok_or(Trouble::Sound)?;
        let mut place = round(packets[k].ns);
        if let Some(per) = t.packet().map(|p| p as f64 * RATE as f64 / t.rate.max(1) as f64) {
            let zero = *grid.get_or_insert(place);
            let on = zero + (((place - zero) as f64 / per).round() * per).round() as i64;
            // Further off than rounding explains: the sound really begins anew.
            if (on - place).abs() <= RATE / 500 { place = on } else { *grid = Some(place) }
        }
        have.push((place, samples));
        k = e;
    }
    let ends = have.iter().map(|(p, s)| p + s.len() as i64 / 2).max().unwrap_or(from);
    let n1 = if span.1 == i64::MAX { up(ends) } else { up(at(span.1)) };
    if n1 <= n0 {
        return Ok((0, vec![]));
    }
    let mut line = vec![0i16; ((n1 + 2) * FRAME - from) as usize * 2];
    for (place, samples) in &have {
        let (mut to, mut s) = ((place - from) * 2, &samples[..]);
        if to < 0 {
            s = s.get((-to) as usize..).unwrap_or(&[]);
            to = 0;
        }
        let to = to as usize;
        if to < line.len() {
            let n = s.len().min(line.len() - to);
            line[to..to + n].copy_from_slice(&s[..n]);
        }
    }
    let made = maker.encode(&line).ok_or(Trouble::Sound)?;
    let frames: Vec<Vec<u8>> = made.into_iter().skip(4).take((n1 - n0) as usize).collect();
    if frames.len() as i64 != n1 - n0 {
        return Err(Trouble::Sound);
    }
    Ok(((n0 * FRAME) as u64, frames))
}

/// FFmpeg as a program, where this machine has one.
pub(crate) struct Program;

impl Program {
    fn run(args: &[&str], input: Vec<u8>) -> Option<Vec<u8>> {
        let (ffmpeg, _) = crate::skips::tools()?;
        let mut c = Command::new(ffmpeg);
        c.args(["-hide_banner", "-loglevel", "error", "-nostdin"]).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        crate::api::no_window(&mut c);
        let mut child = c.spawn().ok()?;
        let mut to = child.stdin.take()?;
        let feeds = std::thread::spawn(move || { let _ = to.write_all(&input); });
        let mut out = vec![];
        let read = child.stdout.take()?.read_to_end(&mut out);
        let _ = feeds.join();
        let ended = child.wait().ok()?;
        (read.is_ok() && ended.success() && !out.is_empty()).then_some(out)
    }
}

impl Maker for Program {
    fn decode(&self, codec: &str, setup: &[u8], rate: u32, channels: u32, packets: &[&[u8]]) -> Option<Vec<i16>> {
        let t = Track { setup: setup.to_vec(), rate, channels, ..Track::default() };
        // Only the order matters here: where each belongs is known already.
        let frames: Vec<Frame> = packets.iter().enumerate().map(|(i, p)| Frame { track: 1, ns: i as i64 * 1_000_000, long: None, key: true, data: p.to_vec() }).collect();
        let file = super::mkv::sound_file(codec, &t, &frames.iter().collect::<Vec<_>>());
        let out = Self::run(&["-f", "matroska", "-i", "pipe:0", "-vn", "-ac", "2", "-ar", "48000", "-f", "s16le", "pipe:1"], file)?;
        Some(out.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect())
    }

    fn encode(&self, samples: &[i16]) -> Option<Vec<Vec<u8>>> {
        let raw = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let out = Self::run(&["-f", "s16le", "-ar", "48000", "-ac", "2", "-i", "pipe:0", "-c:a", "aac", "-b:a", "256k", "-f", "adts", "pipe:1"], raw)?;
        frames_of(&out)
    }
}

/// The frames in AAC that names each of them.
fn frames_of(mut b: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut out = vec![];
    while b.len() >= 7 {
        if b[0] != 0xFF || b[1] & 0xF0 != 0xF0 {
            return None;
        }
        let head = if b[1] & 1 == 1 { 7 } else { 9 };
        let size = (b[3] as usize & 3) << 11 | (b[4] as usize) << 3 | b[5] as usize >> 5;
        out.push(b.get(head..size)?.to_vec());
        b = &b[size..];
    }
    Some(out)
}
