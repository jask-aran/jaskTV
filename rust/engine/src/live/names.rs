//! A provider's channel name, cleaned, and the key names are compared by.
//! "UK| BBC ONE ᶠᴴᴰ", "UK - BBC One HD" and a guide's "BBC One" all come to the key `bbc1`.

use super::rx;
use crate::matching::{fold_superscripts, is_stream_marker, quality_rank_of_token};
use std::borrow::Cow;

#[derive(Debug, Clone, PartialEq)]
pub struct Normalized {
    /// The name without country tag, quality words and decoration: `BBC ONE`.
    pub base: String,
    /// Higher is better, 0 when the name doesn't say.
    pub quality: u32,
    /// The stripped country tag (`UK`, `USA`), as written.
    pub region: Option<String>,
}

// Brackets are their own delimiter; a bare code needs one, or "BBC ONE" would lose its BBC.
rx!(country_prefix, r"^\s*(?:[\[(]([A-Z]{2,3})[\])]\s*[|:\-–—]?|([A-Z]{2,3})\s*[|:\-–—])\s*");
rx!(two_tags, r"^\s*[A-Z]{2}\s+[A-Z]{2}\s*:\s*");
rx!(lead_tag, r"^\s*[A-Za-z0-9&+]{2,8}(?:-[A-Za-z]+)?\s*:\s*");
rx!(bullets, r"(?i)[◉●•]|\bHDTV\b");

pub fn normalize(raw: &str) -> Normalized {
    let folded = fold_superscripts(raw.trim());
    let mut rest = folded.as_str();
    let mut region = None;
    if let Some(c) = country_prefix().captures(rest) {
        region = c.get(1).or(c.get(2)).map(|m| m.as_str().to_string());
        rest = &rest[c.get(0).unwrap().end()..];
    }
    // Anything that isn't a letter, a digit or punctuation real names use is decoration.
    let plain: String = rest
        .chars()
        .map(|c| if c.is_alphanumeric() || " &+-./:|()'".contains(c) { c } else { ' ' })
        .collect();
    let mut quality = 0;
    let mut kept: Vec<&str> = Vec::new();
    for token in plain.split([' ', '/']) {
        let bare = token.trim_matches(|c| ".,:;|-()[]".contains(c));
        if bare.is_empty() {
            continue;
        }
        match quality_rank_of_token(bare) {
            Some(rank) => quality = quality.max(rank),
            None if is_stream_marker(bare) => {}
            None => kept.push(bare),
        }
    }
    let base = kept.join(" ");
    Normalized {
        base: if base.is_empty() { raw.trim().to_string() } else { base },
        quality,
        region,
    }
}

/// The key two spellings of one name share: lower-case letters and digits, number words as digits
/// ("BBC One", "BBC1", "bbc-one"). Whole words only, so "money" stays money.
pub fn key(name: &str) -> String {
    let mut spaced = String::with_capacity(name.len() + 4);
    let mut lower = false;
    for c in name.chars() {
        if lower && c.is_ascii_uppercase() {
            spaced.push(' ');
        }
        lower = c.is_ascii_lowercase();
        spaced.push(c.to_ascii_lowercase());
    }
    spaced
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(|word| match word {
            "one" => "1",
            "two" => "2",
            "three" => "3",
            "four" => "4",
            "five" => "5",
            "six" => "6",
            "seven" => "7",
            "eight" => "8",
            "nine" => "9",
            w => w,
        })
        .collect()
}

/// The key of a name as other catalogues write it (no provider tags to strip).
pub fn alias_key(name: &str) -> String {
    key(&normalize(name).base)
}

/// The channel's own name: up to two leading service or language tags off ("CA EN: NBA TV", "PRIME: …"), then
/// [normalize]d.
pub fn clean(raw: &str) -> String {
    let folded = fold_superscripts(raw);
    let mut rest = folded.as_str();
    for tag in [two_tags(), lead_tag(), lead_tag()] {
        if let Some(m) = tag.find(rest) {
            rest = &rest[m.end()..];
        }
    }
    let rest = if rest.trim().is_empty() { folded.as_str() } else { rest };
    let base = normalize(rest).base;
    bullets().replace_all(&base, "").trim().to_string()
}

/// Lower-case words with single spaces, and one at each end, so " alpha owls " is found as whole words.
pub fn words(text: &str) -> String {
    let folded = fold_superscripts(text);
    let mut out = String::with_capacity(folded.len() + 2);
    out.push(' ');
    for c in folded.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if c == '\'' || c == '`' {
            // "Queen's" and "Queens" are one word.
        } else if c.is_alphanumeric() {
            // Accents off ("Atlético" is "atletico" in most slot names).
            match unaccent(c) {
                Some(a) => out.push(a),
                None if !out.ends_with(' ') => out.push(' '),
                None => {}
            }
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    if !out.ends_with(' ') {
        out.push(' ');
    }
    out
}

fn unaccent(c: char) -> Option<char> {
    use unicode_normalization::UnicodeNormalization;
    std::iter::once(c)
        .nfd()
        .next()
        .filter(char::is_ascii_alphabetic)
        .map(|c| c.to_ascii_lowercase())
}

/// "BOSTON 25 NEWS" → "Boston 25 News". Acronyms, call signs and names already in mixed case are left alone.
pub fn display_case(name: &str) -> Cow<'_, str> {
    const ACRONYMS: &[&str] = &[
        "ESPN", "ESPNU", "CNBC", "MSNBC", "HGTV", "NDTV", "WION", "TVNZ",
    ];
    const WORDS: &[&str] = &[
        "THE", "AND", "OF", "FOR", "ONE", "TWO", "NEW", "OLD", "FOX", "SKY", "BAY", "LAS", "LOS", "SAN", "ART",
        "KID", "GO", "MY", "BIG", "TOP", "HIT", "POP", "GEO", "AAJ", "HUM", "WAR", "CAR", "DOG", "PET", "LAW", "AIR",
        "SEA", "SUN", "BOX",
    ];
    if name.chars().any(char::is_lowercase) {
        return Cow::Borrowed(name);
    }
    let word = |w: &str| {
        let bare = w.trim_matches(|c| "(),.".contains(c));
        let call = (3..=4).contains(&bare.len())
            && bare.starts_with(['K', 'W'])
            && bare.bytes().all(|b| b.is_ascii_uppercase());
        let keep = !WORDS.contains(&bare)
            && (bare.chars().count() <= 3
                || call
                || ACRONYMS.contains(&bare)
                || bare.contains(|c: char| c == '-' || c == '+' || c.is_ascii_digit()));
        if keep { w.to_string() } else { title_word(w) }
    };
    Cow::Owned(name.split(' ').map(word).collect::<Vec<_>>().join(" "))
}

/// "PEACOCK" → "Peacock".
pub(crate) fn title_word(w: &str) -> String {
    let lower = w.to_lowercase();
    let mut chars = lower.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => lower,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spellings_of_one_channel_share_a_key() {
        for raw in ["UK| BBC ONE FHD", "UK - BBC One HD", "[UK] BBC 1 ᵁᴴᴰ", "BBC One", "BbcOne"] {
            assert_eq!(alias_key(raw), "bbc1", "{raw}");
        }
        assert_eq!(key("Money"), "money");
        assert_eq!(normalize("UK| BBC ONE FHD").quality, 300);
        assert_eq!(normalize("BBC ONE").region, None);
    }

    #[test]
    fn leading_tags_come_off() {
        assert_eq!(clean("TUBI: EXAMPLE NEWS LIVE ᴿᴬᵂ"), "EXAMPLE NEWS LIVE");
        assert_eq!(clean("CA EN: NBA TV"), "NBA TV");
        assert_eq!(clean("US:"), "US:");
    }

    #[test]
    fn shouting_becomes_a_name() {
        assert_eq!(display_case("BOSTON 25 NEWS"), "Boston 25 News");
        assert_eq!(display_case("FOX SPORTS 506"), "Fox Sports 506");
        assert_eq!(display_case("ESPN DEPORTES"), "ESPN Deportes");
        assert_eq!(display_case("beIN SPORTS"), "beIN SPORTS");
    }

    #[test]
    fn words_ignore_case_accents_and_punctuation() {
        assert_eq!(words("Atlético v. King's-XI"), " atletico v kings xi ");
        assert_eq!(words(""), " ");
    }
}
