//! Reads an MP4's index, and writes the pieces of one that a TV plays: an opening, and parts that each begin with a key frame.
use super::bytes::Bytes;
use super::film::{Codec, Kind, Track};
use super::Trouble;

fn boxes(mut b: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let (size, head) = size_of(b)?;
        let size = if size == 0 { b.len() } else { usize::try_from(size).ok()? };
        let (one, rest) = (b.get(..size)?, &b[size..]);
        b = rest;
        Some((&one[4..8], one.get(head..)?))
    })
}

/// How long the box at the start of `b` is (0: to the end), and its head.
fn size_of(b: &[u8]) -> Option<(u64, usize)> {
    let size = u32_at(b, 0)? as u64;
    b.get(4..8)?;
    match size {
        1 => u64_at(b, 8).filter(|s| *s >= 16).map(|s| (s, 16)),
        0 => Some((0, 8)),
        s if s >= 8 => Some((s, 8)),
        _ => None,
    }
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().unwrap()))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(at..at + 8)?.try_into().unwrap()))
}

fn find<'a>(b: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(b, |b, name| boxes(b).find(|x| x.0 == &name[..]).map(|x| x.1))
}

#[derive(Clone, Copy)]
pub(crate) struct Sample {
    pub at: u64,
    pub size: u32,
    pub ns: i64,
    pub long: i64,
    pub key: bool,
}

pub(crate) struct Mp4 {
    pub tracks: Vec<Track>,
    /// Those of each track, in the order they are read.
    pub samples: Vec<Vec<Sample>>,
}

pub(crate) fn is_mp4(first: &[u8]) -> bool {
    matches!(first.get(4..8), Some(b"ftyp" | b"moov" | b"mdat" | b"free" | b"wide" | b"skip"))
}

impl Mp4 {
    pub fn open(b: &Bytes) -> Result<Mp4, Trouble> {
        let bad = || Trouble::Format("the file is damaged");
        let mut at = 0;
        let moov = loop {
            if at + 8 > b.size {
                return Err(bad());
            }
            let head = b.read(at, at + 16)?;
            let (size, n) = size_of(&head).ok_or_else(bad)?;
            let end = if size == 0 { b.size } else { at.saturating_add(size) };
            if &head[4..8] == b"moov" {
                if end - at > 96 << 20 {
                    return Err(bad());
                }
                break b.read(at + n as u64, end)?;
            }
            at = end;
        };
        if find(&moov, &[b"mvex"]).is_some() {
            return Err(Trouble::Format("it is made for streaming in pieces"));
        }
        let movie = find(&moov, &[b"mvhd"]).and_then(|h| u32_at(h, if h.first() == Some(&1) { 20 } else { 12 })).unwrap_or(1000).max(1) as i64;
        let mut m = Mp4 { tracks: vec![], samples: vec![] };
        for (_, trak) in boxes(&moov).filter(|x| x.0 == b"trak") {
            if let Some((t, samples)) = track(trak, movie, b.size) {
                m.tracks.push(Track { number: m.tracks.len() as u64 + 1, ..t });
                m.samples.push(samples);
            }
        }
        Ok(m)
    }
}

fn track(trak: &[u8], movie: i64, size: u64) -> Option<(Track, Vec<Sample>)> {
    let mdia = find(trak, &[b"mdia"])?;
    let mdhd = find(mdia, &[b"mdhd"])?;
    let long = mdhd.first() == Some(&1);
    let scale = u32_at(mdhd, if long { 20 } else { 12 })?.max(1) as i64;
    let lang = u16::from_be_bytes(mdhd.get(if long { 32..34 } else { 20..22 })?.try_into().unwrap());
    let language: String = [10, 5, 0].iter().map(|s| ((lang >> s & 31) as u8 + 0x60) as char).collect();
    let kind = match find(mdia, &[b"hdlr"])?.get(8..12)? {
        b"vide" => Kind::Video,
        b"soun" => Kind::Sound,
        _ => return None,
    };
    let stbl = find(mdia, &[b"minf", b"stbl"])?;
    let stsd = find(stbl, &[b"stsd"])?.get(8..)?;
    let (entry_size, _) = size_of(stsd)?;
    let entry = stsd.get(..entry_size as usize)?;
    let mut t = Track { kind, language, default: true, entry: entry.to_vec(), ..Track::default() };
    let name = entry.get(4..8)?;
    if kind == Kind::Video {
        t.width = u16::from_be_bytes(entry.get(32..34)?.try_into().unwrap()) as u32;
        t.height = u16::from_be_bytes(entry.get(34..36)?.try_into().unwrap()) as u32;
        let inside = entry.get(86..)?;
        t.codec = match name {
            b"avc1" | b"avc3" => Codec::H264,
            b"hvc1" | b"hev1" => Codec::H265,
            _ => Codec::Other(String::from_utf8_lossy(name).into()),
        };
        t.setup = find(inside, &[if t.codec == Codec::H264 { b"avcC" } else { b"hvcC" }]).unwrap_or_default().to_vec();
        t.entry.clear();
    } else {
        t.channels = u16::from_be_bytes(entry.get(24..26)?.try_into().unwrap()) as u32;
        t.rate = u32_at(entry, 32)? >> 16;
        // QuickTime's later kinds of it are longer.
        let more = match entry.get(16..18)? { [0, 1] => 16, [0, 2] => 36, _ => 0 };
        t.codec = match name {
            b"mp4a" => Codec::Aac,
            b"ac-3" => Codec::Ac3,
            b"ec-3" => Codec::Eac3,
            _ => Codec::Other(String::from_utf8_lossy(name).into()),
        };
        if t.codec == Codec::Aac {
            let (kind, setup) = find(entry.get(36 + more..)?, &[b"esds"]).and_then(described)?;
            t.setup = setup;
            // MP3 can say it is mp4a too.
            if kind != 0x40 {
                t.codec = Codec::Other(if matches!(kind, 0x69 | 0x6B) { "A_MPEG/L3" } else { "mp4a" }.into());
                t.setup.clear();
            }
        }
        t.entry.clear();
    }
    // An edit can begin later than the first sample, or leave a gap before it.
    let mut shift = 0i64;
    if let Some(e) = find(trak, &[b"edts", b"elst"]) {
        let (long, count) = (e.first() == Some(&1), u32_at(e, 4)? as usize);
        for i in 0..count.min(8) {
            let (span, from) = if long { (u64_at(e, 8 + i * 20)? as i64, u64_at(e, 16 + i * 20)? as i64) } else { (u32_at(e, 8 + i * 12)? as i64, u32_at(e, 12 + i * 12)? as i32 as i64) };
            if from >= 0 {
                shift -= (from as i128 * 1_000_000_000 / scale as i128) as i64;
                break;
            }
            shift += (span as i128 * 1_000_000_000 / movie as i128) as i64;
        }
    }
    Some((t, samples(stbl, scale, shift, size)?))
}

/// What an `esds` says: which kind of sound, and what its decoder has to know.
fn described(b: &[u8]) -> Option<(u8, Vec<u8>)> {
    fn one(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
        let (mut size, mut at) = (0usize, 1);
        loop {
            let v = *b.get(at)?;
            at += 1;
            size = size << 7 | (v & 0x7F) as usize;
            if v & 0x80 == 0 || at > 4 {
                break;
            }
        }
        Some((b[0], b.get(at..(at + size).min(b.len()))?, b.get((at + size).min(b.len())..)?))
    }
    let (_, es, _) = one(b.get(4..)?).filter(|d| d.0 == 3)?;
    let flags = *es.get(2)?;
    let mut at = 3;
    if flags & 0x80 != 0 { at += 2; }
    if flags & 0x40 != 0 { at += 1 + *es.get(at)? as usize; }
    if flags & 0x20 != 0 { at += 2; }
    let (_, config, _) = one(es.get(at..)?).filter(|d| d.0 == 4)?;
    let setup = one(config.get(13..)?).filter(|d| d.0 == 5).map_or(vec![], |d| d.1.to_vec());
    Some((*config.first()?, setup))
}

fn samples(stbl: &[u8], scale: i64, shift: i64, size: u64) -> Option<Vec<Sample>> {
    let table = |name: &[u8; 4]| find(stbl, &[name]);
    let stsz = table(b"stsz")?;
    let (same, count) = (u32_at(stsz, 4)?, u32_at(stsz, 8)? as usize);
    if count > 4_000_000 || same == 0 && stsz.len() < 12 + count * 4 {
        return None;
    }
    let ns = |t: i64| (t as i128 * 1_000_000_000 / scale as i128) as i64 + shift;
    let mut out = Vec::with_capacity(count);
    let stts = table(b"stts")?;
    let mut time = 0i64;
    'all: for i in 0..u32_at(stts, 4)? as usize {
        let (n, long) = (u32_at(stts, 8 + i * 8)?, u32_at(stts, 12 + i * 8)? as i64);
        for _ in 0..n {
            if out.len() == count {
                break 'all;
            }
            // The time of the picture comes on top of this one, below.
            out.push((time, long));
            time += long;
        }
    }
    let mut later = vec![0i64; out.len()];
    if let Some(ctts) = table(b"ctts") {
        let mut k = 0;
        for i in 0..u32_at(ctts, 4)? as usize {
            let (n, by) = (u32_at(ctts, 8 + i * 8)? as usize, u32_at(ctts, 12 + i * 8)? as i32 as i64);
            let end = (k + n).min(later.len());
            later[k..end].fill(by);
            k = end;
        }
    }
    let keys: Option<std::collections::HashSet<u32>> = table(b"stss").map(|s| (0..u32_at(s, 4).unwrap_or(0) as usize).filter_map(|i| u32_at(s, 8 + i * 4)).collect());
    let (short, long) = (table(b"stco"), table(b"co64"));
    let chunks = u32_at(short.or(long)?, 4)? as usize;
    let chunk = |i: usize| short.map_or_else(|| u64_at(long?, 8 + i * 8), |s| u32_at(s, 8 + i * 4).map(u64::from));
    let stsc = table(b"stsc")?;
    let runs = u32_at(stsc, 4)? as usize;
    let mut all = Vec::with_capacity(out.len());
    'runs: for r in 0..runs {
        let first = (u32_at(stsc, 8 + r * 12)? as usize).checked_sub(1)?;
        let per = u32_at(stsc, 12 + r * 12)?;
        let end = if r + 1 < runs { (u32_at(stsc, 8 + (r + 1) * 12)? as usize).checked_sub(1)?.min(chunks) } else { chunks };
        for c in first..end {
            let mut at = chunk(c)?;
            for _ in 0..per {
                let i = all.len();
                let Some((time, long)) = out.get(i) else { break 'runs };
                let bytes = if same > 0 { same } else { u32_at(stsz, 12 + i * 4)? };
                if at + bytes as u64 > size {
                    break 'runs;
                }
                all.push(Sample { at, size: bytes, ns: ns(time + later[i]), long: (*long as i128 * 1_000_000_000 / scale as i128) as i64, key: keys.as_ref().is_none_or(|k| k.contains(&(i as u32 + 1))) });
                at += bytes as u64;
            }
        }
    }
    Some(all)
}

// ---- writing

fn boxed(name: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let size = 8 + parts.iter().map(|p| p.len()).sum::<usize>();
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(&(size as u32).to_be_bytes());
    out.extend_from_slice(name);
    parts.iter().for_each(|p| out.extend_from_slice(p));
    out
}

fn words(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_be_bytes()).collect()
}

/// One track of what comes out: how many ticks a second has, and what its frames are.
pub(crate) struct Outlet {
    pub id: u32,
    pub scale: u32,
    pub entry: Vec<u8>,
    /// Width and height, for a picture.
    pub shape: Option<(u32, u32)>,
}

/// The entry that says what a picture is made of.
pub(crate) fn picture_entry(t: &Track) -> Vec<u8> {
    let (name, setup) = if t.codec == Codec::H264 { (b"avc1", b"avcC") } else { (b"hvc1", b"hvcC") };
    let mut head = vec![0; 78];
    head[7] = 1;
    head[24..26].copy_from_slice(&(t.width as u16).to_be_bytes());
    head[26..28].copy_from_slice(&(t.height as u16).to_be_bytes());
    head[28..36].copy_from_slice(&words(&[0x0048_0000, 0x0048_0000]));
    head[41] = 1;
    head[74..78].copy_from_slice(&[0, 0x18, 0xFF, 0xFF]);
    boxed(name, &[&head, &boxed(setup, &[&t.setup])])
}

/// The entry of AAC whose decoder has to know `setup`.
pub(crate) fn sound_entry(setup: &[u8], rate: u32, channels: u32) -> Vec<u8> {
    let mut head = vec![0; 28];
    head[7] = 1;
    head[16..18].copy_from_slice(&(channels as u16).to_be_bytes());
    head[18..20].copy_from_slice(&16u16.to_be_bytes());
    head[24..28].copy_from_slice(&(rate.min(65535) << 16).to_be_bytes());
    let named = |tag: u8, body: &[u8]| [&[tag, body.len() as u8], body].concat();
    let config = [&[0x40, 0x15, 0, 0, 0][..], &words(&[256_000, 256_000]), &named(5, setup)].concat();
    let es = [&[0, 0, 0][..], &named(4, &config), &named(6, &[2])].concat();
    boxed(b"mp4a", &[&head, &boxed(b"esds", &[&[0; 4], &named(3, &es)])])
}

/// What a TV reads before the first part.
pub(crate) fn opening(outlets: &[Outlet]) -> Vec<u8> {
    const SAME: [u32; 9] = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000];
    let mvhd = [words(&[0, 0, 0, 1000, 0, 0x10000, 0x0100_0000, 0, 0]), words(&SAME), vec![0; 24], words(&[outlets.len() as u32 + 1])].concat();
    let mut inside = boxed(b"mvhd", &[&mvhd]);
    let mut mvex = vec![];
    for o in outlets {
        let (w, h) = o.shape.unwrap_or_default();
        let tkhd = [words(&[7, 0, 0, o.id, 0, 0, 0, 0, 0, if o.shape.is_some() { 0 } else { 0x0100_0000 }]), words(&SAME), words(&[w << 16, h << 16])].concat();
        let mdhd = [words(&[0, 0, 0, o.scale, 0]), vec![0x55, 0xC4, 0, 0]].concat();
        let handler: &[u8; 4] = if o.shape.is_some() { b"vide" } else { b"soun" };
        let hdlr = [&[0; 8][..], handler, &[0; 13]].concat();
        let head = if o.shape.is_some() { boxed(b"vmhd", &[&[0, 0, 0, 1], &[0; 8]]) } else { boxed(b"smhd", &[&[0; 8]]) };
        let dinf = boxed(b"dinf", &[&boxed(b"dref", &[&words(&[0, 1]), &boxed(b"url ", &[&[0, 0, 0, 1]])])]);
        let stbl = boxed(b"stbl", &[&boxed(b"stsd", &[&words(&[0, 1]), &o.entry]), &boxed(b"stts", &[&[0; 8]]), &boxed(b"stsc", &[&[0; 8]]), &boxed(b"stsz", &[&[0; 12]]), &boxed(b"stco", &[&[0; 8]])]);
        let mdia = boxed(b"mdia", &[&boxed(b"mdhd", &[&mdhd]), &boxed(b"hdlr", &[&hdlr]), &boxed(b"minf", &[&head, &dinf, &stbl])]);
        inside.extend(boxed(b"trak", &[&boxed(b"tkhd", &[&tkhd]), &mdia]));
        mvex.extend(boxed(b"trex", &[&words(&[0, o.id, 1, 0, 0, 0])]));
    }
    inside.extend(boxed(b"mvex", &[&mvex]));
    [boxed(b"ftyp", &[b"iso6", &[0; 4], b"iso6", b"mp41", b"cmfc"]), boxed(b"moov", &[&inside])].concat()
}

/// A frame as it goes out, in ticks of its track.
pub(crate) struct Out<'a> {
    pub data: &'a [u8],
    pub long: u32,
    /// How much later it is shown than it is read.
    pub later: i32,
    pub key: bool,
}

/// Part `number`: for each track its id, when it begins, and its frames.
pub(crate) fn part(number: u32, tracks: &[(u32, u64, Vec<Out>)]) -> Vec<u8> {
    let head = |at: &[u32]| {
        let mut moof = boxed(b"mfhd", &[&words(&[0, number])]);
        for ((id, begins, frames), at) in tracks.iter().zip(at) {
            let mut run = words(&[0x0100_0F01, frames.len() as u32, *at]);
            for f in frames {
                run.extend(words(&[f.long, f.data.len() as u32, if f.key { 0x0200_0000 } else { 0x0101_0000 }, f.later as u32]));
            }
            moof.extend(boxed(b"traf", &[&boxed(b"tfhd", &[&words(&[0x0002_0000, *id])]), &boxed(b"tfdt", &[&words(&[0x0100_0000]), &begins.to_be_bytes()]), &boxed(b"trun", &[&run])]));
        }
        boxed(b"moof", &[&moof])
    };
    let mut at = head(&vec![0; tracks.len()]).len() as u32 + 8;
    let places: Vec<u32> = tracks.iter().map(|t| { let here = at; at += t.2.iter().map(|f| f.data.len() as u32).sum::<u32>(); here }).collect();
    let mut out = head(&places);
    let size = tracks.iter().flat_map(|t| &t.2).map(|f| f.data.len()).sum::<usize>() + 8;
    out.reserve(size);
    out.extend_from_slice(&(size as u32).to_be_bytes());
    out.extend_from_slice(b"mdat");
    tracks.iter().flat_map(|t| &t.2).for_each(|f| out.extend_from_slice(f.data));
    out
}
