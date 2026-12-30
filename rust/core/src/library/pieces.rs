//! A stream that comes as a list of pieces (HLS), read into one file. Only a whole one, in the open: a stream that is
//! still going on, is encrypted, or keeps its sound apart is refused, in words.

#[derive(Debug, PartialEq)]
pub(super) enum List {
    /// A list of lists: the best picture's.
    Best(String),
    /// The pieces in order; the first may be the header the others need.
    Pieces { all: Vec<String>, ext: &'static str },
}

/// `part` as an address: whole, from the host's root, or beside `list`.
pub(super) fn beside(list: &str, part: &str) -> String {
    if part.starts_with("http://") || part.starts_with("https://") { return part.into(); }
    let path = list.split(['?', '#']).next().unwrap_or(list);
    let host = path.find("://").map(|i| i + 3).and_then(|i| path[i..].find('/').map(|j| i + j)).unwrap_or(path.len());
    if part.starts_with("//") { return format!("{}:{part}", path.split("://").next().unwrap_or("https")); }
    if part.starts_with('/') { return format!("{}{part}", &path[..host]); }
    let folder = path.rfind('/').filter(|i| *i >= host).map_or(format!("{path}/"), |i| path[..=i].to_string());
    format!("{folder}{part}")
}

/// One of a tag's values: `URI="a.mp4"` in `#EXT-X-MAP:URI="a.mp4",BYTERANGE="1@0"`.
fn value<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = line.split_once(':')?.1;
    while !rest.is_empty() {
        let (k, v) = rest.split_once('=')?;
        let (v, after) = match v.strip_prefix('"') {
            Some(q) => { let (v, after) = q.split_once('"')?; (v, after.trim_start_matches(',')) }
            None => v.split_once(',').unwrap_or((v, "")),
        };
        if k.trim() == name { return Some(v); }
        rest = after;
    }
    None
}

pub(super) fn read(text: &str, at: &str) -> Result<List, String> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if !lines.first().is_some_and(|l| l.trim_start_matches('\u{feff}').starts_with("#EXTM3U")) { return Err("The source answered with something else than a stream.".into()); }
    let sealed = |l: &&str| (l.starts_with("#EXT-X-KEY") || l.starts_with("#EXT-X-SESSION-KEY")) && value(l, "METHOD") != Some("NONE");
    if lines.iter().any(|l| sealed(l)) { return Err("This stream is protected, so it can’t be downloaded.".into()); }
    let mut best: Option<(u64, String)> = None;
    for (n, l) in lines.iter().enumerate().filter(|(_, l)| l.starts_with("#EXT-X-STREAM-INF")) {
        let Some(to) = lines[n + 1..].iter().find(|l| !l.starts_with('#')) else { continue };
        let apart = value(l, "AUDIO").is_some_and(|g| lines.iter().any(|m| m.starts_with("#EXT-X-MEDIA") && value(m, "TYPE") == Some("AUDIO") && value(m, "GROUP-ID") == Some(g) && value(m, "URI").is_some()));
        if apart { return Err("This stream keeps its sound apart from its picture, which can’t be downloaded.".into()); }
        let rate = value(l, "BANDWIDTH").and_then(|b| b.parse().ok()).unwrap_or(0);
        if best.as_ref().is_none_or(|(r, _)| rate > *r) { best = Some((rate, beside(at, to))); }
    }
    if let Some((_, to)) = best { return Ok(List::Best(to)); }
    if !lines.iter().any(|l| l.starts_with("#EXT-X-ENDLIST")) { return Err("This stream is still going on, so it can’t be downloaded.".into()); }
    if lines.iter().any(|l| l.starts_with("#EXT-X-BYTERANGE") || l.starts_with("#EXT-X-MAP") && value(l, "BYTERANGE").is_some()) { return Err("This kind of stream can’t be downloaded.".into()); }
    let mut heads: Vec<&str> = lines.iter().filter(|l| l.starts_with("#EXT-X-MAP")).filter_map(|l| value(l, "URI")).collect();
    heads.dedup();
    if heads.len() > 1 { return Err("This kind of stream can’t be downloaded.".into()); }
    let ext = if heads.is_empty() { "ts" } else { "mp4" };
    let all: Vec<String> = heads.iter().chain(lines.iter().filter(|l| !l.starts_with('#'))).map(|p| beside(at, p)).collect();
    if all.len() == heads.len() { return Err("The stream is empty.".into()); }
    Ok(List::Pieces { all, ext })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_best_picture_and_its_pieces() {
        let at = "https://a.test/x/y/list.m3u8?t=1";
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=100,CODECS=\"a,b\"\nlow.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=900,CODECS=\"a,b\"\n/hi/i.m3u8\n";
        assert_eq!(read(master, at), Ok(List::Best("https://a.test/hi/i.m3u8".into())));
        let list = "#EXTM3U\n#EXTINF:4,\n1.ts\n#EXTINF:4,\nhttps://b.test/2.ts\n#EXT-X-ENDLIST\n";
        assert_eq!(read(list, at), Ok(List::Pieces { all: vec!["https://a.test/x/y/1.ts".into(), "https://b.test/2.ts".into()], ext: "ts" }));
        let mp4 = "#EXTM3U\n#EXT-X-MAP:URI=\"i.mp4\"\n#EXTINF:4,\n1.m4s\n#EXT-X-ENDLIST\n";
        assert_eq!(read(mp4, at), Ok(List::Pieces { all: vec!["https://a.test/x/y/i.mp4".into(), "https://a.test/x/y/1.m4s".into()], ext: "mp4" }));
        assert_eq!(beside("https://a.test", "1.ts"), "https://a.test/1.ts");
        assert_eq!(beside("https://a.test/x/l.m3u8", "//b.test/1.ts"), "https://b.test/1.ts");
    }

    #[test]
    fn what_is_protected_or_still_going_is_refused() {
        for (list, says) in [
            ("#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n#EXTINF:4,\n1.ts\n#EXT-X-ENDLIST", "protected"),
            ("#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://x\"\n#EXTINF:4,\n1.ts\n#EXT-X-ENDLIST", "protected"),
            ("#EXTM3U\n#EXTINF:4,\n1.ts", "still going"),
            ("#EXTM3U\n#EXT-X-BYTERANGE:10@0\n1.ts\n#EXT-X-ENDLIST", "can’t be downloaded"),
            ("#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",URI=\"a.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1,AUDIO=\"a\"\nv.m3u8", "sound apart"),
            ("<html>", "something else"),
        ] {
            let e = read(list, "https://a.test/l.m3u8").unwrap_err();
            assert!(e.contains(says), "{e}");
        }
        assert!(read("#EXTM3U\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:4,\n1.ts\n#EXT-X-ENDLIST", "https://a.test/l.m3u8").is_ok());
    }
}
