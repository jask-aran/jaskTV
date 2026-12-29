//! What a live stream is made of: "hevc eac3", "h264 none" for one without sound. Every piece of a transport stream starts
//! with the tables that say so (ISO/IEC 13818-1, 2.4.4), and a look (live_look.rs) reads that much of one anyway, so it
//! costs no request.

/// The stream's picture and its first sound. "?" where the tables name something that isn't known here. None: not the
/// start of a transport stream.
pub(super) fn made(head: &[u8]) -> Option<String> {
    let pat = table(head, 0)?;
    let programme = pat.get(8..pat.len().checked_sub(4)?)?.chunks_exact(4).find(|p| p[0] != 0 || p[1] != 0)?;
    let pmt = table(head, number(&programme[2..]) & 0x1fff)?;
    let mut rest = pmt.get(12 + usize::from(number(pmt.get(10..12)?) & 0xfff)..pmt.len().checked_sub(4)?)?;
    let (mut picture, mut sound, mut unknown) = (None, None, false);
    while rest.len() >= 5 {
        let long = usize::from(number(&rest[3..]) & 0xfff);
        match kind(rest[0], rest.get(5..5 + long)?) {
            Kind::Picture(p) => picture = picture.or(Some(p)),
            Kind::Sound(s) => sound = sound.or(Some(s)),
            Kind::Words => {}
            Kind::Unknown => unknown = true,
        }
        rest = &rest[5 + long..];
    }
    let sound = sound.unwrap_or(if unknown || picture.is_none() { "?" } else { "none" });
    Some(format!("{} {sound}", picture.unwrap_or("?")))
}

fn number(two: &[u8]) -> u16 {
    u16::from_be_bytes([two[0], two[1]])
}

/// The first whole table sent under `id`, which may be spread over several packets.
fn table(head: &[u8], id: u16) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = Vec::new();
    for p in head.chunks_exact(188) {
        if p[0] != 0x47 {
            return None;
        }
        if number(&p[1..]) & 0x1fff != id || p[3] & 0x10 == 0 {
            continue;
        }
        let mut at = if p[3] & 0x20 != 0 { 5 + usize::from(p[4]) } else { 4 };
        // A table begins in this packet, after the end of the one before.
        if p[1] & 0x40 != 0 {
            out.clear();
            at += 1 + usize::from(*p.get(at)?);
        } else if out.is_empty() {
            continue;
        }
        out.extend_from_slice(p.get(at..)?);
        let long = 3 + usize::from(number(out.get(1..3)?) & 0xfff);
        if out.len() >= long {
            out.truncate(long);
            return Some(out);
        }
    }
    None
}

enum Kind {
    Picture(&'static str),
    Sound(&'static str),
    /// Subtitles, and marks for the broadcaster's own use.
    Words,
    Unknown,
}

fn kind(number: u8, about: &[u8]) -> Kind {
    match number {
        0x01 | 0x02 => Kind::Picture("mpeg2"),
        0x1b => Kind::Picture("h264"),
        0x24 => Kind::Picture("hevc"),
        0x03 | 0x04 => Kind::Sound("mp2"),
        0x0f | 0x11 => Kind::Sound("aac"),
        0x81 => Kind::Sound("ac3"),
        0x87 => Kind::Sound("eac3"),
        0x05 | 0x15 | 0x86 => Kind::Words,
        // Private data: Europe's broadcasters say what it is beside it.
        0x06 => {
            let mut rest = about;
            while rest.len() >= 2 {
                let end = (2 + usize::from(rest[1])).min(rest.len());
                match (rest[0], &rest[2..end]) {
                    (0x6a, _) | (0x05, b"AC-3") => return Kind::Sound("ac3"),
                    (0x7a, _) | (0x05, b"EAC3") => return Kind::Sound("eac3"),
                    (0x7c, _) => return Kind::Sound("aac"),
                    (0x7b, _) => return Kind::Sound("dts"),
                    (0x45 | 0x46 | 0x56 | 0x59, _) => return Kind::Words,
                    _ => rest = &rest[end..],
                }
            }
            Kind::Unknown
        }
        _ => Kind::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `table` as packets under `id`, `room` bytes of it in each.
    fn sent(id: u16, table: &[u8], room: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for (n, part) in table.chunks(room).enumerate() {
            let first = u8::from(n == 0);
            let mut p = vec![0x47, first << 6 | (id >> 8) as u8, id as u8, 0x30];
            let stuffing = 188 - 4 - 1 - usize::from(first) - part.len();
            p.push(stuffing as u8);
            p.resize(5 + stuffing, 0xff);
            if n == 0 {
                p.push(0);
            }
            p.extend_from_slice(part);
            out.extend(p);
        }
        out
    }

    /// The start of a stream with these in it: (number, what is said beside it).
    fn stream(streams: &[(u8, &[u8])], room: usize) -> Vec<u8> {
        let table = |id: u8, body: &[u8]| {
            let long = body.len() + 4;
            [&[id, 0xb0 | (long >> 8) as u8, long as u8][..], body, &[0; 4]].concat()
        };
        let mut body = vec![0, 1, 0xc1, 0, 0, 0xe1, 0, 0xf0, 0];
        for (n, (kind, about)) in streams.iter().enumerate() {
            body.extend([*kind, 0xe1, n as u8 + 1, 0xf0, about.len() as u8]);
            body.extend_from_slice(about);
        }
        let pat = table(0, &[0, 1, 0xc1, 0, 0, 0, 0, 0xe0, 0x10, 0, 1, 0xe1, 0]);
        [sent(0, &pat, 100), sent(0x100, &table(2, &body), room), sent(0x101, &[7; 150], 170)].concat()
    }

    #[test]
    fn the_tables_say_what_a_stream_is_made_of() {
        let of = |streams: &[(u8, &[u8])]| made(&stream(streams, 170));
        assert_eq!(of(&[(0x1b, &[]), (0x0f, &[0x0a, 4, b'e', b'n', b'g', 0])]).as_deref(), Some("h264 aac"));
        assert_eq!(of(&[(0x24, &[]), (0x87, &[]), (0x0f, &[])]).as_deref(), Some("hevc eac3"));
        assert_eq!(of(&[(0x24, &[]), (0x06, &[0x52, 1, 9, 0x7a, 1, 0])]).as_deref(), Some("hevc eac3"));
        assert_eq!(of(&[(0x1b, &[]), (0x06, &[0x59, 1, 0]), (0x86, &[])]).as_deref(), Some("h264 none"), "subtitles are no sound");
        assert_eq!(of(&[(0x1b, &[]), (0x06, &[])]).as_deref(), Some("h264 ?"), "it may be sound");
        // The second table over several packets.
        let many = stream(&[(0x24, &[0x52, 1, 1]), (0x06, &[0x0a, 4, b'd', b'e', b'u', 0, 0x6a, 1, 0])], 12);
        assert_eq!(made(&many).as_deref(), Some("hevc ac3"));
        // Cut short, not a transport stream, nothing.
        assert_eq!(made(&many[..188 * 2]), None);
        assert_eq!(made(&vec![7; 32 * 1024]), None);
        assert_eq!(made(&[]), None);
    }
}
