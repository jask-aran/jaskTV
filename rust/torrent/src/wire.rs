//! What two peers say to each other (BEP 3), with the additions a player gains by: all or nothing in one word and an
//! answer for what won't come (6), asking what the torrent holds (9, 10) and who else has it (11).
use crate::bencode::{put_text, read, Ben};
use crate::meta::Hash;
use std::net::{IpAddr, SocketAddr};

pub const META: u8 = 1;
pub const PEX: u8 = 2;
/// Longer than any message that means something here.
pub const LONGEST: usize = 4 << 20;

pub fn hello(hash: &Hash, me: &[u8; 20]) -> Vec<u8> {
    let mut o = b"\x13BitTorrent protocol\0\0\0\0\0\x10\0\x04".to_vec();
    o.extend_from_slice(hash);
    o.extend_from_slice(me);
    o
}

/// (extensions, all-or-nothing words), or None when it isn't for this torrent.
pub fn read_hello(b: &[u8], hash: &Hash) -> Option<(bool, bool)> {
    (b.len() >= 68 && b.starts_with(b"\x13BitTorrent protocol") && &b[28..48] == hash).then(|| (b[25] & 0x10 != 0, b[27] & 4 != 0))
}

pub fn put(out: &mut Vec<u8>, id: u8, words: &[u32]) {
    out.extend_from_slice(&(1 + 4 * words.len() as u32).to_be_bytes());
    out.push(id);
    for w in words { out.extend_from_slice(&w.to_be_bytes()); }
}

pub fn put_bytes(out: &mut Vec<u8>, id: u8, words: &[u32], data: &[u8]) {
    out.extend_from_slice(&((1 + 4 * words.len() + data.len()) as u32).to_be_bytes());
    out.push(id);
    for w in words { out.extend_from_slice(&w.to_be_bytes()); }
    out.extend_from_slice(data);
}

fn extended(out: &mut Vec<u8>, id: u8, body: &[u8], after: &[u8]) {
    out.extend_from_slice(&((2 + body.len() + after.len()) as u32).to_be_bytes());
    out.extend_from_slice(&[20, id]);
    out.extend_from_slice(body);
    out.extend_from_slice(after);
}

pub fn introduce(out: &mut Vec<u8>, info: Option<usize>) {
    let mut b = format!("d1:md11:ut_metadatai{META}e6:ut_pexi{PEX}ee").into_bytes();
    if let Some(n) = info { b.extend_from_slice(format!("13:metadata_sizei{n}e").as_bytes()); }
    b.extend_from_slice(b"4:reqqi250e1:v");
    put_text(&mut b, b"jaskTV 1");
    b.push(b'e');
    extended(out, 0, &b, &[]);
}

pub fn ask_info(out: &mut Vec<u8>, their: u8, part: u32) { extended(out, their, format!("d8:msg_typei0e5:piecei{part}ee").as_bytes(), &[]); }
pub fn give_info(out: &mut Vec<u8>, their: u8, part: u32, total: usize, data: &[u8]) { extended(out, their, format!("d8:msg_typei1e5:piecei{part}e10:total_sizei{total}ee").as_bytes(), data); }
pub fn refuse_info(out: &mut Vec<u8>, their: u8, part: u32) { extended(out, their, format!("d8:msg_typei2e5:piecei{part}ee").as_bytes(), &[]); }

#[derive(Default)]
pub struct Introduced { pub meta: u8, pub info: usize, pub reqq: usize }

pub fn read_introduction(b: &[u8]) -> Option<Introduced> {
    let (d, _) = read(b)?;
    let n = |v: Option<&Ben>| v.and_then(Ben::int).unwrap_or(0);
    Some(Introduced {
        meta: n(d.get("m").and_then(|m| m.get("ut_metadata"))) as u8,
        info: usize::try_from(n(d.get("metadata_size"))).ok().filter(|n| *n <= 64 << 20).unwrap_or(0),
        reqq: usize::try_from(n(d.get("reqq"))).unwrap_or(0),
    })
}

/// (kind, part, what comes after it)
pub fn read_info(b: &[u8]) -> Option<(i64, u32, &[u8])> {
    let (d, end) = read(b)?;
    Some((d.get("msg_type")?.int()?, u32::try_from(d.get("piece")?.int()?).ok()?, &b[end..]))
}

pub fn read_pex(b: &[u8]) -> Vec<SocketAddr> {
    let Some((d, _)) = read(b) else { return vec![] };
    let of = |k: &str| d.get(k).and_then(Ben::text).unwrap_or_default();
    let mut all = compact(of("added"), false);
    all.extend(compact(of("added6"), true));
    all
}

/// Addresses as trackers and peers pack them.
pub fn compact(b: &[u8], six: bool) -> Vec<SocketAddr> {
    let n = if six { 16 } else { 4 };
    b.chunks_exact(n + 2).filter_map(|c| {
        let ip: IpAddr = if six { <[u8; 16]>::try_from(&c[..16]).ok()?.into() } else { <[u8; 4]>::try_from(&c[..4]).ok()?.into() };
        let port = u16::from_be_bytes([c[n], c[n + 1]]);
        (port > 0 && !ip.is_unspecified() && !ip.is_multicast()).then_some(SocketAddr::new(ip, port))
    }).collect()
}
