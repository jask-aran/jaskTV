//! Whether two names are the same anime's: "Shingeki no Kyojin S2", "Shingeki no Kyojin Season 2" and "進撃の巨人 Season２"
//! are written differently and mean one thing. Nothing is guessed at: a name that is only near another isn't it.
use serde_json::Value;

/// A name without its spelling: the words run together, and the season and part it says it is.
#[derive(Debug, PartialEq, Clone)]
pub struct Name {
    pub text: String,
    pub season: i64,
    pub part: i64,
}

/// Lower case, no accents or marks, full-width letters as plain ones; words apart by one space.
pub fn plain(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let c = match c {
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
            '×' => 'x',
            c => c,
        };
        for c in c.to_lowercase() {
            match c {
                '\'' | '’' | '`' | '‘' => {}
                'à'..='å' | 'ā' => out.push('a'),
                'è'..='ë' | 'ē' => out.push('e'),
                'ì'..='ï' | 'ī' => out.push('i'),
                'ò'..='ö' | 'ō' => out.push('o'),
                'ù'..='ü' | 'ū' => out.push('u'),
                'ç' => out.push('c'),
                'ñ' => out.push('n'),
                c if c.is_alphanumeric() => out.push(c),
                _ if out.ends_with(' ') => {}
                _ => out.push(' '),
            }
        }
    }
    out.trim().to_string()
}

fn number(w: &str) -> Option<i64> {
    let words = ["first", "second", "third", "fourth", "fifth", "sixth"];
    let romans = ["i", "ii", "iii", "iv", "v", "vi", "vii", "viii"];
    let digits = w.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let ordinal = matches!(&w[digits.len()..], "" | "st" | "nd" | "rd" | "th");
    let at = |all: &[&str]| all.iter().position(|x| *x == w).map(|i| i as i64 + 1);
    digits.parse().ok().filter(|n| ordinal && (1..30).contains(n)).or_else(|| at(&words)).or_else(|| at(&romans))
}

pub fn name(s: &str) -> Name {
    let flat = plain(s);
    let mut words: Vec<&str> = flat.split(' ').filter(|w| !w.is_empty()).collect();
    // "Fruits Basket (2019)": the year is told apart by its own.
    if words.len() > 1 && s.trim_end().ends_with(')') && words.last().is_some_and(|w| w.len() == 4 && w.parse::<i64>().is_ok_and(|y| (1920..2100).contains(&y))) { words.pop(); }
    let (mut season, mut part) = (None, None);
    let mut left: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let (w, next) = (words[i], words.get(i + 1).copied());
        let glued = |start: &str| w.strip_prefix(start).filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).and_then(number);
        if w == "season" && next.and_then(number).is_some() { season = next.and_then(number); i += 2; }
        else if next == Some("season") && number(w).is_some() { season = number(w); i += 2; }
        else if matches!(w, "part" | "cour") && next.and_then(number).is_some() { part = next.and_then(number); i += 2; }
        else if let Some(n) = glued("season").or_else(|| glued("s").filter(|_| i > 0)).or_else(|| w.strip_prefix('第')?.strip_suffix('期')?.parse().ok()) { season = Some(n); i += 1; }
        else { left.push(w); i += 1; }
    }
    // "Overlord II", "Boku no Hero Academia 3".
    if season.is_none() && left.len() > 1 {
        if let Some(n) = left.last().filter(|w| w.len() > 1 || w.as_bytes()[0].is_ascii_digit()).filter(|w| w.len() < 5 && !w.ends_with(['t', 'd', 'h'])).and_then(|w| number(w)).filter(|n| (2..10).contains(n)) {
            season = Some(n);
            left.pop();
        }
    }
    let filler = ["movie", "film", "gekijouban", "gekijoban", "the"];
    let kept: Vec<&str> = left.iter().copied().filter(|w| !filler.contains(w)).collect();
    // Long vowels are written as two letters or one: "Yuukaku", "Yukaku".
    let text = if kept.is_empty() { left.concat() } else { kept.iter().map(|w| if *w == "wo" { "o" } else { w }).collect() };
    Name { text: text.replace("ou", "o").replace("oo", "o").replace("uu", "u"), season: season.unwrap_or(1), part: part.unwrap_or(1) }
}

pub fn same(a: &str, b: &str) -> bool {
    name(a) == name(b)
}

/// The words of a name that tell it from others.
fn telling(s: &str) -> Vec<String> {
    let common = ["the", "and", "movie", "film", "season", "series", "part", "first", "second", "third", "final", "special", "specials", "ova", "episode", "anime"];
    plain(s).split(' ').filter(|w| (w.chars().count() > 2 || !w.is_ascii()) && number(w).is_none() && !common.contains(w)).map(String::from).collect()
}

/// Whether two names have anything to do with each other.
pub fn alike(a: &str, b: &str) -> bool {
    let (x, y) = (name(a).text, name(b).text);
    let within = |x: &str, y: &str| x.chars().count() > 3 && y.contains(x);
    let (p, q) = (telling(a), telling(b));
    (!x.is_empty() && x == y) || within(&x, &y) || within(&y, &x) || p.iter().any(|w| q.contains(w))
}

pub fn titles(m: &Value) -> Vec<&str> {
    ["english", "romaji", "native"].iter().filter_map(|k| m["title"][k].as_str()).collect()
}

/// What a file says of itself, to find among AniList's titles.
pub struct Sought<'a> {
    pub names: &'a [String],
    pub film: bool,
    pub year: Option<i64>,
}

/// The one title among `found` that has the name in one of its spellings, and the kind and year the file says. The bool:
/// whether it's by one of its proper names, not one its fans gave it. None if there's none, or more than one it could be.
pub fn agreed<'a>(sought: &Sought, found: &'a [Value]) -> Option<(&'a Value, Name, bool)> {
    let fits = |m: &Value| {
        let kind = match m["format"].as_str().unwrap_or("") {
            "MOVIE" => sought.film,
            "OVA" | "ONA" | "SPECIAL" => !sought.film || m["episodes"].as_i64() == Some(1),
            "TV" | "TV_SHORT" => !sought.film,
            _ => false,
        };
        kind && sought.year.is_none_or(|y| m["startDate"]["year"].as_i64().is_some_and(|s| (s - y).abs() <= 1))
    };
    for written in sought.names {
        let want = name(written);
        if want.text.chars().count() < if want.text.is_ascii() { 3 } else { 2 } { continue; }
        for proper in [true, false] {
            let said = |m: &Value| if proper { titles(m).iter().any(|t| name(t) == want) } else { m["synonyms"].as_array().into_iter().flatten().filter_map(Value::as_str).any(|t| name(t) == want) };
            let mut all: Vec<&Value> = found.iter().filter(|m| said(m)).collect();
            all.sort_by_key(|m| m["id"].as_i64());
            all.dedup_by_key(|m| m["id"].as_i64());
            if all.is_empty() { continue; }
            all.retain(|m| fits(m));
            // A series before the extras that go by its name.
            if all.len() > 1 && !sought.film { all.retain(|m| m["format"] == "TV"); }
            return match all[..] { [one] => Some((one, want, proper)), _ => None };
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_name_is_the_same_however_its_written() {
        let same = |a: &str, b: &str| assert_eq!(name(a), name(b), "{a} / {b}");
        same("Shingeki no Kyojin S2", "Shingeki no Kyojin Season 2");
        same("進撃の巨人 Season２", "進撃の巨人 第2期");
        same("Boku no Hero Academia 3rd Season", "Boku no Hero Academia 3");
        same("Overlord II", "Overlord 2nd Season");
        same("Kimetsu no Yaiba - Yukaku-hen", "Kimetsu no Yaiba: Yuukaku-hen");
        same("Fruits Basket 1st Season", "Fruits Basket (2019)");
        same("Frieren Beyond Journeys End", "Frieren: Beyond Journey’s End");
        same("HUNTER×HUNTER", "Hunter x Hunter");
        let other = |a: &str, b: &str| assert_ne!(name(a), name(b), "{a} / {b}");
        other("Shingeki no Kyojin Season 3", "Shingeki no Kyojin Season 3 Part 2");
        other("Jujutsu Kaisen", "Jujutsu Kaisen 0");
        other("Mob Psycho 100", "Mob Psycho 100 II");
        other("Death Note", "Death Notes");
        other("Steins;Gate", "Steins;Gate 0");
        assert_eq!(name("K").text, "k");
    }

    #[test]
    fn one_of_that_name_kind_and_year_or_none() {
        let m = |id: i64, format: &str, eps: i64, year: i64, title: &str, others: &[&str]| json!({ "id": id, "format": format, "episodes": eps, "startDate": { "year": year }, "title": { "romaji": title, "english": null, "native": null }, "synonyms": others });
        let found = [m(120, "TV", 26, 2001, "Fruits Basket", &["Furuba"]), m(105334, "TV", 25, 2019, "Fruits Basket: 1st Season", &["Furuba"]), m(5, "MOVIE", 1, 2022, "Fruits Basket: prelude", &[]), m(6, "TV", 12, 2010, "Kaichou", &["Maid"])];
        let ask = |n: &str, film: bool, year: Option<i64>| agreed(&Sought { names: &[n.to_string()], film, year }, &found).map(|(m, _, proper)| (m["id"].as_i64().unwrap(), proper));
        assert_eq!(ask("Fruits Basket", false, None), None, "either of two");
        assert_eq!(ask("Fruits Basket", false, Some(2019)), Some((105334, true)));
        assert_eq!(ask("Fruits Basket", false, Some(1990)), None);
        assert_eq!(ask("Furuba", false, Some(2001)), Some((120, false)));
        assert_eq!(ask("Fruits Basket Prelude", false, None), None, "a film isn't a show");
        assert_eq!(ask("Fruits Basket Prelude", true, None), Some((5, true)));
        assert_eq!(ask("Fruits Baskets", false, Some(2001)), None);
        assert_eq!(ask("Kaicho", false, None), Some((6, true)));
    }

    #[test]
    fn what_plainly_isnt_it() {
        assert!(alike("Demon Slayer", "Demon Slayer: Kimetsu no Yaiba") && alike("The Office", "Office") && alike("Money Heist Season 2", "Money Heist"));
        assert!(!alike("Monogatari Series Second Season", "The Second Season") && !alike("Shingeki no Kyojin", "Attack on Titan"));
    }
}
