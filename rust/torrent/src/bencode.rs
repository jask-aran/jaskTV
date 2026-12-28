//! Bencode, as torrents, trackers and the DHT write it. What's read points into the text it came from.
#[derive(Debug, Clone, PartialEq)]
pub enum Ben<'a> { Int(i64), Text(&'a [u8]), List(Vec<Ben<'a>>), Dict(Vec<(&'a [u8], Ben<'a>)>) }

impl<'a> Ben<'a> {
    pub fn get(&self, key: &str) -> Option<&Ben<'a>> { match self { Ben::Dict(d) => d.iter().find(|(k, _)| *k == key.as_bytes()).map(|(_, v)| v), _ => None } }
    pub fn text(&self) -> Option<&'a [u8]> { if let Ben::Text(t) = self { Some(t) } else { None } }
    pub fn int(&self) -> Option<i64> { if let Ben::Int(n) = self { Some(*n) } else { None } }
    pub fn list(&self) -> &[Ben<'a>] { if let Ben::List(l) = self { l } else { &[] } }
    pub fn string(&self) -> Option<String> { self.text().map(|t| String::from_utf8_lossy(t).into_owned()) }
}

/// Reads one value, and says where it ends.
pub fn read(data: &[u8]) -> Option<(Ben<'_>, usize)> { value(data, 0, 0) }

fn value(d: &[u8], at: usize, deep: u8) -> Option<(Ben<'_>, usize)> {
    if deep > 24 { return None; }
    match *d.get(at)? {
        b'i' => {
            let end = at + d.get(at..(at + 24).min(d.len()))?.iter().position(|c| *c == b'e')?;
            Some((Ben::Int(std::str::from_utf8(&d[at + 1..end]).ok()?.parse().ok()?), end + 1))
        }
        b'l' => {
            let (mut all, mut at) = (Vec::new(), at + 1);
            while *d.get(at)? != b'e' { let (v, next) = value(d, at, deep + 1)?; all.push(v); at = next; }
            Some((Ben::List(all), at + 1))
        }
        b'd' => {
            let (mut all, mut at) = (Vec::new(), at + 1);
            while *d.get(at)? != b'e' { let (k, next) = text(d, at)?; let (v, next) = value(d, next, deep + 1)?; all.push((k, v)); at = next; }
            Some((Ben::Dict(all), at + 1))
        }
        b'0'..=b'9' => text(d, at).map(|(t, next)| (Ben::Text(t), next)),
        _ => None,
    }
}

fn text(d: &[u8], at: usize) -> Option<(&[u8], usize)> {
    let colon = at + d.get(at..(at + 12).min(d.len()))?.iter().position(|c| *c == b':')?;
    let n: usize = std::str::from_utf8(&d[at..colon]).ok()?.parse().ok()?;
    let end = (colon + 1).checked_add(n)?;
    Some((d.get(colon + 1..end)?, end))
}

/// The bytes a key of the outermost dictionary has, as they're written: a torrent's hash is made from those.
pub fn raw<'a>(d: &'a [u8], key: &str) -> Option<&'a [u8]> {
    if d.first() != Some(&b'd') { return None; }
    let mut at = 1;
    while *d.get(at)? != b'e' {
        let (k, start) = text(d, at)?;
        let (_, end) = value(d, start, 1)?;
        if k == key.as_bytes() { return d.get(start..end); }
        at = end;
    }
    None
}

pub fn put_text(out: &mut Vec<u8>, t: &[u8]) { out.extend_from_slice(t.len().to_string().as_bytes()); out.push(b':'); out.extend_from_slice(t); }
