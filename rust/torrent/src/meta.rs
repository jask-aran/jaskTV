//! What a torrent holds, and the links that stand for one.
use crate::bencode::{raw, read, Ben};
use sha1::{Digest, Sha1};
use std::net::SocketAddr;
use std::path::PathBuf;

pub type Hash = [u8; 20];
pub const BLOCK: u32 = 16_384;

pub struct FileAt { pub path: PathBuf, pub offset: u64, pub len: u64, /// Only there to fill a piece: nothing of it is kept.
    pub filler: bool }

pub struct Meta { pub hash: Hash, pub piece_len: u32, pub hashes: Vec<Hash>, pub total: u64, pub files: Vec<FileAt>, pub info: Vec<u8> }

pub fn sha1(d: &[u8]) -> Hash { Sha1::digest(d).into() }
pub fn hex(h: &[u8]) -> String { h.iter().map(|b| format!("{b:02x}")).collect() }

/// A name that stays where it's put, on any system.
fn safe(part: &str) -> Option<String> {
    let s: String = part.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c }).take(200).collect();
    let s = s.trim().trim_end_matches(['.', ' ']).to_string();
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let kept = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    if s.is_empty() { None } else if kept { Some(format!("_{s}")) } else { Some(s) }
}

impl Meta {
    /// From the part of a torrent that its hash is made of.
    pub fn from_info(info: &[u8]) -> Result<Meta, String> {
        let (d, _) = read(info).ok_or("it isn't a torrent")?;
        let piece_len = d.get("piece length").and_then(Ben::int).filter(|n| (1024..=1 << 27).contains(n)).ok_or("its pieces have no size")? as u32;
        let sums = d.get("pieces").and_then(Ben::text).filter(|p| !p.is_empty() && p.len() % 20 == 0).ok_or("it's of a kind that can't be played yet")?;
        let name = |b: Option<&Ben>, utf: Option<&Ben>| utf.or(b).and_then(Ben::string).unwrap_or_default();
        let top = safe(&name(d.get("name"), d.get("name.utf-8"))).unwrap_or_else(|| "torrent".into());
        let (mut files, mut offset) = (Vec::new(), 0u64);
        if let Some(n) = d.get("length").and_then(Ben::int) {
            let len = u64::try_from(n).map_err(|_| "a file has no size")?;
            files.push(FileAt { path: top.into(), offset, len, filler: false });
            offset = len;
        } else {
            for f in d.get("files").map(Ben::list).unwrap_or_default() {
                let len = f.get("length").and_then(Ben::int).and_then(|n| u64::try_from(n).ok()).ok_or("a file has no size")?;
                let parts = f.get("path.utf-8").or(f.get("path")).map(Ben::list).unwrap_or_default();
                let mut path = PathBuf::from(&top);
                for p in parts { if let Some(p) = p.string().as_deref().and_then(safe) { path.push(p); } }
                if path.as_os_str() == top.as_str() { path.push(format!("file {}", files.len() + 1)); }
                // Two that come to the same name on this system stay apart.
                if files.iter().any(|o: &FileAt| o.path == path) { path.set_file_name(format!("{} {}", files.len() + 1, path.file_name().unwrap_or_default().to_string_lossy())); }
                files.push(FileAt { path, offset, len, filler: f.get("attr").and_then(Ben::text).is_some_and(|a| a.contains(&b'p')) });
                offset = offset.checked_add(len).ok_or("it's too big")?;
            }
        }
        let hashes: Vec<Hash> = sums.chunks_exact(20).map(|c| c.try_into().unwrap()).collect();
        if offset == 0 || offset.div_ceil(piece_len.into()) != hashes.len() as u64 { return Err("its pieces and its files don't add up".into()); }
        Ok(Meta { hash: sha1(info), piece_len, hashes, total: offset, files, info: info.to_vec() })
    }
    /// From a .torrent, with the trackers it names.
    pub fn from_torrent(t: &[u8]) -> Result<(Meta, Vec<String>), String> {
        let meta = Meta::from_info(raw(t, "info").ok_or("it isn't a torrent")?)?;
        let mut trackers = Vec::new();
        if let Some((d, _)) = read(t) {
            trackers.extend(d.get("announce").and_then(Ben::string));
            for tier in d.get("announce-list").map(Ben::list).unwrap_or_default() { trackers.extend(tier.list().iter().filter_map(Ben::string)); }
        }
        let mut seen = std::collections::HashSet::new();
        trackers.retain(|t| seen.insert(t.clone()));
        Ok((meta, trackers))
    }
    pub fn count(&self) -> u32 { self.hashes.len() as u32 }
    pub fn size(&self, piece: u32) -> u32 { (self.total - u64::from(piece) * u64::from(self.piece_len)).min(self.piece_len.into()) as u32 }
    /// The parts of files that `len` bytes from `at` are: which, from where in it, and how many.
    pub fn parts(&self, at: u64, len: usize) -> Vec<(usize, u64, usize)> {
        let (end, mut out) = (at + len as u64, Vec::new());
        let first = self.files.partition_point(|f| f.offset + f.len <= at);
        for (i, f) in self.files.iter().enumerate().skip(first) {
            if f.offset >= end { break; }
            let (from, to) = (at.max(f.offset), end.min(f.offset + f.len));
            if to > from { out.push((i, from - f.offset, (to - from) as usize)); }
        }
        out
    }
}

pub struct Magnet { pub hash: Hash, pub trackers: Vec<String>, pub peers: Vec<SocketAddr> }

impl Magnet {
    pub fn read(link: &str) -> Option<Magnet> {
        let q = link.strip_prefix("magnet:?")?;
        let mut m = Magnet { hash: [0; 20], trackers: vec![], peers: vec![] };
        let mut found = false;
        for pair in q.split('&') {
            let (k, v) = pair.split_once('=')?;
            let v = unescape(v);
            match k.split('.').next()? {
                "xt" => if let Some(h) = v.strip_prefix("urn:btih:").and_then(hash_of) { m.hash = h; found = true; },
                "tr" => if !m.trackers.contains(&v) { m.trackers.push(v) },
                "x" if k == "x.pe" => m.peers.extend(v.parse::<SocketAddr>().ok()),
                _ => {}
            }
        }
        found.then_some(m)
    }
}

/// A hash as links write it: 40 hex digits, or 32 of base32.
fn hash_of(s: &str) -> Option<Hash> {
    let mut h = [0u8; 20];
    if s.len() == 40 && s.is_ascii() {
        for (i, b) in h.iter_mut().enumerate() { *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?; }
        return Some(h);
    }
    if s.len() != 32 { return None; }
    let (mut bits, mut n, mut i) = (0u32, 0, 0);
    for c in s.bytes() {
        let v = match c.to_ascii_uppercase() { c @ b'A'..=b'Z' => c - b'A', c @ b'2'..=b'7' => c - b'2' + 26, _ => return None };
        bits = bits << 5 | u32::from(v); n += 5;
        if n >= 8 { n -= 8; h[i] = (bits >> n) as u8; i += 1; bits &= (1 << n) - 1; }
    }
    Some(h)
}

pub fn unescape(s: &str) -> String {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        match (b[i], s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(v)) => { out.push(v); i += 3; }
            (b'+', _) => { out.push(b' '); i += 1; }
            (c, _) => { out.push(c); i += 1; }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_and_names_from_strangers() {
        let m = Magnet::read("magnet:?xt=urn:btih:DD8255ECDC7CA55FB0BBF81323D87062DB1F6D1C&dn=a+b&tr=udp%3A%2F%2Fa%3A1&tr=udp%3A%2F%2Fa%3A1&x.pe=1.2.3.4:5").unwrap();
        assert_eq!((hex(&m.hash).as_str(), m.trackers.as_slice(), m.peers.len()), ("dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c", &["udp://a:1".to_string()][..], 1));
        assert_eq!(hex(&Magnet::read("magnet:?xt=urn:btih:3WBFL3G4PSSV7MF37AJSHWDQMLNR63I4").unwrap().hash), hex(&m.hash), "the short way of writing it");
        assert!(Magnet::read("magnet:?dn=x").is_none() && Magnet::read("http://x").is_none());
        // Names that would lead out of the folder, or that Windows has other uses for.
        let info = |files: &str| format!("d5:filesl{files}e4:name4:../a12:piece lengthi16384e6:pieces20:{}e", "x".repeat(20));
        let m = Meta::from_info(info("d6:lengthi5e4:pathl2:..5:../..3:CONeed6:lengthi6e4:pathl2:..5:../..3:CONee").as_bytes()).unwrap();
        for f in &m.files { assert!(f.path.components().all(|c| matches!(c, std::path::Component::Normal(_))), "{:?}", f.path); }
        assert!(m.files[0].path != m.files[1].path);
        assert_eq!(m.parts(3, 5), [(0, 3, 2), (1, 0, 3)]);
        for bad in ["", "i5e", "d6:lengthi-5ee", "d6:lengthi99999e4:name1:a12:piece lengthi16384e6:pieces20:xxxxxxxxxxxxxxxxxxxxe", "d6:lengthi5e6:pieces99999999999:e", &"l".repeat(5000)] { assert!(Meta::from_info(bad.as_bytes()).is_err(), "{bad:.20}"); }
    }
}
