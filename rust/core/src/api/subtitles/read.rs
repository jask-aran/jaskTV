//! A subtitle file as it came, made into the lines an engine would hand over: ASS events, which the app reads and draws
//! as it does those inside a film (clients/rune/src/subs.rs).

/// From, to (seconds), and "ReadOrder,Layer,Style,Name,MarginL,MarginR,MarginV,Effect,Text".
pub type Cue = (f64, f64, String);

const MOST: usize = 20_000;

/// The words of a file. OpenSubtitles says all of its are UTF-8; an old one that isn't is read by its language. None:
/// they can't be made out here, which is better said than shown as nonsense.
pub fn decode(bytes: &[u8], language: &str) -> Option<String> {
    let wide = |bytes: &[u8], of: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes.chunks_exact(2).map(|b| of([b[0], b[1]])).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => return Some(String::from_utf8_lossy(rest).into_owned()),
        [0xFF, 0xFE, rest @ ..] => return Some(wide(rest, u16::from_le_bytes)),
        [0xFE, 0xFF, rest @ ..] => return Some(wide(rest, u16::from_be_bytes)),
        // It begins with a number, so without a mark every other byte is 0.
        [a, 0, _, 0, ..] if *a != 0 => return Some(wide(bytes, u16::from_le_bytes)),
        [0, a, 0, _, ..] if *a != 0 => return Some(wide(bytes, u16::from_be_bytes)),
        _ => {}
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Some(text.to_string());
    }
    let high: fn(u8) -> char = match language.split('-').next().unwrap_or("") {
        "ru" | "uk" | "bg" | "sr" | "mk" | "be" => cyrillic,
        "en" | "fr" | "de" | "es" | "it" | "pt" | "nl" | "sv" | "no" | "da" | "fi" | "is" | "ca" | "eu" | "gl" | "id" | "ms" | "af" | "sq" => western,
        _ => return None,
    };
    Some(bytes.iter().map(|b| if b.is_ascii() { *b as char } else { high(*b) }).collect())
}

/// Windows-1252 and Windows-1251, above ASCII.
fn western(b: u8) -> char {
    const FROM_80: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ',
        '\u{9d}', 'ž', 'Ÿ',
    ];
    if (0x80..0xA0).contains(&b) { FROM_80[b as usize - 0x80] } else { b as char }
}

fn cyrillic(b: u8) -> char {
    const FROM_80: [char; 64] = [
        'Ђ', 'Ѓ', '‚', 'ѓ', '„', '…', '†', '‡', '€', '‰', 'Љ', '‹', 'Њ', 'Ќ', 'Ћ', 'Џ', 'ђ', '‘', '’', '“', '”', '•', '–', '—', '\u{98}', '™', 'љ', '›', 'њ', 'ќ', 'ћ', 'џ', '\u{a0}',
        'Ў', 'ў', 'Ј', '¤', 'Ґ', '¦', '§', 'Ё', '©', 'Є', '«', '¬', '\u{ad}', '®', 'Ї', '°', '±', 'І', 'і', 'ґ', 'µ', '¶', '·', 'ё', '№', 'є', '»', 'ј', 'Ѕ', 'ѕ', 'ї',
    ];
    match b {
        0xC0.. => char::from_u32(0x410 + (b as u32 - 0xC0)).unwrap_or('?'),
        0x80.. => FROM_80[b as usize - 0x80],
        _ => b as char,
    }
}

/// The lines of an SRT file (WebVTT's are near enough the same), in order of time.
pub fn cues(text: &str) -> Vec<Cue> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = text.lines().collect();
    let timed: Vec<(usize, f64, f64)> = lines.iter().enumerate().filter_map(|(i, l)| times(l).map(|(from, to)| (i, from, to))).collect();
    let mut out: Vec<Cue> = Vec::new();
    for (n, (at, from, to)) in timed.iter().enumerate().take(MOST) {
        let next = timed.get(n + 1);
        let mut said = &lines[at + 1..next.map_or(lines.len(), |t| t.0)];
        // The number of the next one stands over its times.
        if let (Some(_), [before @ .., last]) = (next, said) {
            if !last.trim().is_empty() && last.trim().bytes().all(|b| b.is_ascii_digit()) { said = before; }
        }
        let said: Vec<String> = said.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).map(dressed).collect();
        if said.is_empty() || to <= from { continue; }
        out.push((*from, *to, format!("{n},0,Default,,0,0,0,,{}", said.join("\\N"))));
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

fn times(line: &str) -> Option<(f64, f64)> {
    let (from, to) = line.split_once("-->")?;
    Some((time(from.trim())?, time(to.split_whitespace().next()?)?))
}

/// "01:02:03,456", with a dot in WebVTT, which also leaves out the hour.
fn time(text: &str) -> Option<f64> {
    let mut all = 0.0;
    let parts: Vec<&str> = text.split(':').collect();
    if !(2..=3).contains(&parts.len()) { return None; }
    for part in parts {
        all = all * 60.0 + part.trim().replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0)?;
    }
    Some(all)
}

/// A line's `<i>` and the like as ASS has them. What isn't a tag is part of what is said.
fn dressed(line: &str) -> String {
    let (mut out, mut rest) = (String::new(), line);
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find('>') else { break };
        let tag = rest[1..end].trim().to_ascii_lowercase();
        let name = tag.trim_start_matches('/').split([' ', '.']).next().unwrap_or("");
        let shut = tag.starts_with('/');
        match name {
            "i" | "b" | "u" => out.push_str(&format!("{{\\{name}{}}}", u8::from(!shut))),
            "font" if shut => out.push_str("{\\c}"),
            "font" => if let Some(ink) = ink(&tag) { out.push_str(&ink); },
            "s" | "c" | "v" | "span" | "ruby" | "rt" | "lang" | "br" | "br/" => {}
            _ => {
                out.push('<');
                rest = &rest[1..];
                continue;
            }
        }
        rest = &rest[end + 1..];
    }
    out + rest
}

/// `font color="#rrggbb"`, which ASS writes the other way round.
fn ink(tag: &str) -> Option<String> {
    let value = tag.split_once("color=")?.1.trim_start_matches(['"', '\'', '#']);
    let hex = value.get(..6).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    Some(format!("{{\\c&H{}{}{}&}}", &hex[4..6], &hex[2..4], &hex[..2]).to_uppercase().replace("{\\C", "{\\c"))
}
