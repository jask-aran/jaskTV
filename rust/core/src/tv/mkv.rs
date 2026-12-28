//! Reads Matroska and WebM: what is in the file, where its key frames are, and the frames of a stretch of it.
use super::bytes::Bytes;
use super::film::{Codec, Frame, Kind, Track};
use super::Trouble;

/// An element's id with its marker, its size (None: until its parent ends), and how long both are.
fn element(b: &[u8]) -> Option<(u32, Option<u64>, usize)> {
    let first = *b.first()?;
    let n = first.leading_zeros() as usize + 1;
    if n > 4 || b.len() < n {
        return None;
    }
    let id = b[..n].iter().fold(0u32, |v, x| v << 8 | *x as u32);
    let (size, m) = number(&b[n..])?;
    Some((id, size, n + m))
}

/// A number of EBML's own kind, and its length. None as the number: "not known".
fn number(b: &[u8]) -> Option<(Option<u64>, usize)> {
    let first = *b.first()?;
    let n = first.leading_zeros() as usize + 1;
    if n > 8 || b.len() < n {
        return None;
    }
    let v = b[1..n].iter().fold((first as u64) & ((1u64 << (8 - n)) - 1), |v, x| v << 8 | *x as u64);
    Some(((v != (1u64 << (7 * n)) - 1).then_some(v), n))
}

/// The elements in `b`, one after another.
fn children(mut b: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    std::iter::from_fn(move || {
        let (id, size, head) = element(b)?;
        let end = size.map_or(b.len(), |s| (head as u64).saturating_add(s).min(b.len() as u64) as usize);
        let body = &b[head..end];
        b = &b[end..];
        Some((id, body))
    })
}

fn uint(b: &[u8]) -> u64 {
    b.iter().take(8).fold(0, |v, x| v << 8 | *x as u64)
}

fn float(b: &[u8]) -> f64 {
    match b.len() {
        4 => f32::from_be_bytes(b.try_into().unwrap()) as f64,
        8 => f64::from_be_bytes(b.try_into().unwrap()),
        _ => 0.0,
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).trim_end_matches('\0').to_string()
}

/// How the frames of a track were made smaller.
#[derive(Clone, PartialEq, Debug)]
enum Packed {
    No,
    /// These bytes begin every frame, and were left out.
    Begins(Vec<u8>),
    Zlib,
}

/// A place to begin: when, and where its cluster is.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cue {
    pub ns: i64,
    pub cluster: u64,
}

pub(crate) struct Mkv {
    pub tracks: Vec<Track>,
    pub cues: Vec<Cue>,
    pub length_ns: i64,
    packed: Vec<(u64, Packed)>,
    scale: i64,
}

pub(crate) fn is_mkv(first: &[u8]) -> bool {
    first.starts_with(&[0x1A, 0x45, 0xDF, 0xA3])
}

const CLUSTER: u32 = 0x1F43B675;
const CUES: u32 = 0x1C53BB6B;

impl Mkv {
    pub fn open(b: &Bytes) -> Result<Mkv, Trouble> {
        let bad = || Trouble::Format("the file is damaged");
        let head = b.read(0, 64)?;
        let (_, size, n) = element(&head).ok_or_else(bad)?;
        let mut at = n as u64 + size.ok_or_else(bad)?;
        let (id, _, n) = element(&b.read(at, at + 12)?).ok_or_else(bad)?;
        if id != 0x18538067 {
            return Err(bad());
        }
        at += n as u64;
        let segment = at;
        let mut m = Mkv { tracks: vec![], cues: vec![], length_ns: 0, packed: vec![], scale: 1_000_000 };
        let (mut cues, mut index) = (None, None);
        let mut length = 0.0;
        while at < b.size {
            let Some((id, size, n)) = element(&b.read(at, at + 12)?) else { break };
            let from = at + n as u64;
            // The films begin here. What says where one can begin is often behind them.
            let Some(size) = size.filter(|_| id != CLUSTER) else { break };
            let whole = |most: u64| if size > most { Err(bad()) } else { b.read(from, from + size) };
            match id {
                0x114D9B74 => {
                    for (_, seek) in children(&whole(1 << 20)?).filter(|c| c.0 == 0x4DBB) {
                        let (mut what, mut place) = (0, 0);
                        for (id, v) in children(seek) {
                            match id {
                                0x53AB => what = uint(v) as u32,
                                0x53AC => place = uint(v),
                                _ => {}
                            }
                        }
                        if what == CUES {
                            index = Some(segment + place);
                        }
                    }
                }
                0x1549A966 => {
                    for (id, v) in children(&whole(1 << 20)?) {
                        match id {
                            0x2AD7B1 => m.scale = (uint(v) as i64).max(1),
                            0x4489 => length = float(v),
                            _ => {}
                        }
                    }
                }
                0x1654AE6B => {
                    for (_, t) in children(&whole(16 << 20)?).filter(|c| c.0 == 0xAE) {
                        m.track(t);
                    }
                }
                CUES => cues = Some(whole(32 << 20)?),
                _ => {}
            }
            at = from + size;
        }
        m.length_ns = (length * m.scale as f64) as i64;
        if cues.is_none() {
            if let Some(at) = index.filter(|at| *at < b.size) {
                if let Some((CUES, Some(size), n)) = element(&b.read(at, at + 12)?).filter(|e| e.1.is_some_and(|s| s < 32 << 20)) {
                    cues = Some(b.read(at + n as u64, at + n as u64 + size)?);
                }
            }
        }
        let video = m.tracks.iter().find(|t| t.kind == Kind::Video).ok_or(Trouble::Format("there is no picture in it"))?.number;
        for (_, point) in children(&cues.ok_or(Trouble::Format("it doesn't say where it can be started"))?).filter(|c| c.0 == 0xBB) {
            let time = children(point).find(|c| c.0 == 0xB3).map_or(0, |c| uint(c.1)) as i64;
            for (_, place) in children(point).filter(|c| c.0 == 0xB7) {
                let get = |id| children(place).find(|c| c.0 == id).map(|c| uint(c.1));
                if let (Some(track), Some(cluster)) = (get(0xF7), get(0xF1)) {
                    if track == video && segment + cluster < b.size {
                        m.cues.push(Cue { ns: time * m.scale, cluster: segment + cluster });
                    }
                }
            }
        }
        m.cues.sort_by_key(|c| c.ns);
        m.cues.dedup_by_key(|c| c.ns);
        if m.cues.is_empty() {
            return Err(Trouble::Format("it doesn't say where it can be started"));
        }
        Ok(m)
    }

    fn track(&mut self, b: &[u8]) {
        let mut t = Track { language: "eng".into(), default: true, ..Track::default() };
        let mut packed = Packed::No;
        let (mut codec, mut locked) = (String::new(), false);
        for (id, v) in children(b) {
            match id {
                0xD7 => t.number = uint(v),
                0x83 => t.kind = match uint(v) { 1 => Kind::Video, 2 => Kind::Sound, 17 => Kind::Words, _ => Kind::Other },
                0x86 => codec = text(v),
                0x63A2 => t.setup = v.to_vec(),
                0x22B59C | 0x22B59D => t.language = text(v),
                0x536E => t.name = text(v),
                0x88 => t.default = uint(v) == 1,
                0x55AA => t.forced = uint(v) == 1,
                0xE0 => for (id, v) in children(v) {
                    match id {
                        0xB0 => t.width = uint(v) as u32,
                        0xBA => t.height = uint(v) as u32,
                        _ => {}
                    }
                },
                0xE1 => for (id, v) in children(v) {
                    match id {
                        0xB5 => t.rate = float(v) as u32,
                        0x9F => t.channels = uint(v) as u32,
                        _ => {}
                    }
                },
                0x6D80 => for (_, one) in children(v).filter(|c| c.0 == 0x6240) {
                    for (id, v) in children(one) {
                        match id {
                            0x5035 => locked = true,
                            0x5034 => {
                                let get = |id| children(v).find(|c| c.0 == id).map(|c| c.1);
                                packed = match get(0x4254).map_or(0, uint) {
                                    3 => Packed::Begins(get(0x4255).unwrap_or_default().to_vec()),
                                    0 => Packed::Zlib,
                                    _ => { locked = true; Packed::No }
                                };
                            }
                            _ => {}
                        }
                    }
                },
                _ => {}
            }
        }
        if t.kind == Kind::Sound {
            t.channels = t.channels.max(1);
            if t.rate == 0 { t.rate = 8000; }
        }
        t.codec = match codec.as_str() {
            _ if locked => Codec::Other("locked".into()),
            "V_MPEG4/ISO/AVC" => Codec::H264,
            "V_MPEGH/ISO/HEVC" => Codec::H265,
            c if c.starts_with("A_AAC") => Codec::Aac,
            "A_AC3" => Codec::Ac3,
            "A_EAC3" => Codec::Eac3,
            "S_TEXT/UTF8" | "S_TEXT/ASCII" => Codec::Srt,
            "S_TEXT/ASS" | "S_TEXT/SSA" | "S_ASS" | "S_SSA" => Codec::Ass,
            _ => Codec::Other(codec),
        };
        self.packed.push((t.number, packed));
        self.tracks.push(t);
    }

    /// Where the cluster at `at` ends, or the file.
    pub fn cluster_end(&self, b: &Bytes, at: u64) -> Result<u64, Trouble> {
        Ok(match element(&b.read(at, at + 12)?) {
            Some((CLUSTER, Some(size), n)) => (at + n as u64 + size).min(b.size),
            _ => self.cues.iter().map(|c| c.cluster).find(|c| *c > at).unwrap_or(b.size),
        })
    }

    /// The frames of the tracks `wanted` in `bytes`, which begin with a cluster.
    pub fn frames(&self, mut b: &[u8], wanted: &[u64]) -> Vec<Frame> {
        let mut out = vec![];
        let mut cluster = 0i64;
        while let Some((id, size, n)) = element(b) {
            let body = &b[n..];
            if id == CLUSTER {
                b = body;
                continue;
            }
            // Only a cluster may have no size, and the last element may be cut off.
            let Some(v) = size.and_then(|s| body.get(..usize::try_from(s).ok()?)) else { break };
            match id {
                0xE7 => cluster = uint(v) as i64,
                0xA3 => self.block(v, cluster, None, v.get(self.head(v)).is_some_and(|f| f & 0x80 != 0), wanted, &mut out),
                0xA0 => {
                    let (mut block, mut long, mut key) = (None, None, true);
                    for (id, v) in children(v) {
                        match id {
                            0xA1 => block = Some(v),
                            0x9B => long = Some(uint(v) as i64 * self.scale),
                            0xFB => key = false,
                            _ => {}
                        }
                    }
                    if let Some(v) = block {
                        self.block(v, cluster, long, key, wanted, &mut out);
                    }
                }
                _ => {}
            }
            b = &body[v.len()..];
        }
        out
    }

    /// Where a block's flags are.
    fn head(&self, v: &[u8]) -> usize {
        number(v).map_or(usize::MAX - 8, |n| n.1 + 2)
    }

    fn block(&self, v: &[u8], cluster: i64, long: Option<i64>, key: bool, wanted: &[u64], out: &mut Vec<Frame>) {
        let Some((Some(track), n)) = number(v) else { return };
        if !wanted.contains(&track) || v.len() < n + 3 {
            return;
        }
        let ns = (cluster + i16::from_be_bytes([v[n], v[n + 1]]) as i64) * self.scale;
        let Some(frames) = laced(&v[n + 3..], v[n + 2] >> 1 & 3) else { return };
        let packed = self.packed.iter().find(|p| p.0 == track).map_or(&Packed::No, |p| &p.1);
        // Frames that share a block share its time: each comes as much later as the ones before it last.
        let step = match (frames.len(), long, self.tracks.iter().find(|t| t.number == track)) {
            (1, ..) => 0,
            (n, Some(all), _) => all / n as i64,
            (_, None, Some(t)) => t.packet_ns().unwrap_or(0),
            _ => 0,
        };
        for (i, f) in frames.iter().enumerate() {
            let data = match packed {
                Packed::No => f.to_vec(),
                Packed::Begins(with) => [with, *f].concat(),
                Packed::Zlib => {
                    let mut data = vec![];
                    let mut z = std::io::Read::take(flate2::read::ZlibDecoder::new(*f), 8 << 20);
                    if std::io::Read::read_to_end(&mut z, &mut data).is_err() {
                        continue;
                    }
                    data
                }
            };
            out.push(Frame { track, ns: ns + step * i as i64, long: long.filter(|_| frames.len() == 1), key, data });
        }
    }
}

/// The frames in a block, by how they are laced: not, or as Xiph, all alike, or as EBML does.
fn laced(b: &[u8], how: u8) -> Option<Vec<&[u8]>> {
    if how == 0 {
        return Some(vec![b]);
    }
    let count = *b.first()? as usize + 1;
    let mut b = &b[1..];
    let mut sizes = vec![];
    match how {
        2 => sizes = vec![b.len() / count; count - 1],
        1 => {
            for _ in 1..count {
                let mut size = 0;
                loop {
                    let v = *b.first()?;
                    b = &b[1..];
                    size += v as usize;
                    if v != 255 {
                        break;
                    }
                }
                sizes.push(size);
            }
        }
        _ => {
            let mut size = 0i64;
            for i in 1..count {
                let (v, n) = number(b)?;
                let v = v.unwrap_or((1u64 << (7 * n)) - 1) as i64;
                size = if i == 1 { v } else { size + v - ((1i64 << (7 * n - 1)) - 1) };
                sizes.push(usize::try_from(size).ok()?);
                b = &b[n..];
            }
        }
    }
    let mut out = vec![];
    for size in sizes {
        out.push(b.get(..size)?);
        b = &b[size..];
    }
    out.push(b);
    Some(out)
}

/// A small sound file of `frames`, for a program that wants to read one: see `sound.rs`.
pub(crate) fn sound_file(codec: &str, t: &Track, frames: &[&Frame]) -> Vec<u8> {
    fn put(out: &mut Vec<u8>, id: u32, body: &[u8]) {
        let id = id.to_be_bytes();
        out.extend_from_slice(&id[id.iter().position(|b| *b != 0).unwrap_or(3)..]);
        out.extend_from_slice(&(1u64 << 56 | body.len() as u64).to_be_bytes());
        out.extend_from_slice(body);
    }
    let num = |v: u64| v.to_be_bytes().to_vec();
    let mut head = vec![];
    put(&mut head, 0x4282, b"matroska");
    let mut out = vec![];
    put(&mut out, 0x1A45DFA3, &head);
    let mut sound = vec![];
    put(&mut sound, 0xB5, &(t.rate as f64).to_be_bytes());
    put(&mut sound, 0x9F, &num(t.channels as u64));
    let mut track = vec![];
    put(&mut track, 0xD7, &num(1));
    put(&mut track, 0x73C5, &num(1));
    put(&mut track, 0x83, &num(2));
    put(&mut track, 0x86, codec.as_bytes());
    if !t.setup.is_empty() {
        put(&mut track, 0x63A2, &t.setup);
    }
    put(&mut track, 0xE1, &sound);
    let (mut info, mut tracks, mut body) = (vec![], vec![], vec![]);
    put(&mut info, 0x2AD7B1, &num(1_000_000));
    put(&mut tracks, 0xAE, &track);
    put(&mut body, 0x1549A966, &info);
    put(&mut body, 0x1654AE6B, &tracks);
    for f in frames {
        let mut cluster = vec![];
        put(&mut cluster, 0xE7, &num((f.ns.max(0) / 1_000_000) as u64));
        put(&mut cluster, 0xA3, &[&[0x81, 0, 0, 0x80], f.data.as_slice()].concat());
        put(&mut body, CLUSTER, &cluster);
    }
    put(&mut out, 0x18538067, &body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn laces_come_apart() {
        assert_eq!(laced(b"abc", 0).unwrap(), [b"abc"]);
        assert_eq!(laced(&[1, 1, b'a', b'b', b'c'], 1).unwrap(), [&b"a"[..], b"bc"]);
        assert_eq!(laced(&[1, b'a', b'b'], 2).unwrap(), [b"a", b"b"]);
        // EBML: 1 byte, then one more (0xC0 is a difference of 1), then the rest.
        assert_eq!(laced(&[2, 0x81, 0xC0, b'a', b'b', b'c', b'd'], 3).unwrap(), [&b"a"[..], b"bc", b"d"]);
        assert!(laced(&[1, 200, 1], 1).is_none(), "more than there is");
    }

    #[test]
    fn numbers_and_unknown_sizes() {
        assert_eq!(number(&[0x81]), Some((Some(1), 1)));
        assert_eq!(number(&[0x40, 0x02]), Some((Some(2), 2)));
        assert_eq!(number(&[0xFF]), Some((None, 1)));
        assert_eq!(number(&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]), Some((None, 8)));
        assert_eq!(number(&[0x40]), None);
        assert_eq!(number(&[0]), None);
    }
}
