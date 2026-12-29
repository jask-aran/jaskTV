//! What someone types, against a name: how well it fits, whatever is searched (films, shows, channels, games, people).
//!
//! Spelling is taken as people write it: no accents, points or capitals, "spiderman" for Spider-Man, "rocky 2" for Rocky II,
//! "lord rings" for The Lord of the Rings, "dune 2021" for that year's. A word may be unfinished, as it's asked while typing.
//! [`Query::close`] also forgives slips ("foundatoin"), for when nothing fits as it's written.
//!
//! A score says how the words fit and nothing else: 90 is the whole name, 75 its beginning, under 40 a guess. Whoever asks
//! adds what it knows of the thing itself.
use unicode_normalization::UnicodeNormalization;

/// What was typed, taken apart once for all the names it's held against.
pub struct Query {
    said: Said,
    /// The words without a year at the end, and that year.
    dated: Option<(Said, i64)>,
    /// The letters a name must have, and how many of them slips could account for. Most names are ruled out by it
    /// before anything is made of them: there are 80,000, and a TV's processor is slow.
    needs: u32,
    spare: u32,
}

/// Which of a to z are in it. None with anything beyond ASCII, which may stand for other letters.
fn letters(text: &str) -> Option<u32> {
    let mut has = 0;
    for b in text.bytes() {
        if b >= 0x80 { return None; }
        if b.is_ascii_alphabetic() { has |= 1 << (b.to_ascii_lowercase() - b'a'); }
    }
    Some(has)
}

/// Words, with what they are together.
#[derive(Default)]
struct Said { words: Vec<String>, line: String, joined: String }

/// Words that may be left out.
const SMALL: [&str; 5] = ["the", "a", "an", "of", "and"];
fn small(w: &str) -> bool { SMALL.contains(&w) }

impl Said {
    fn of(words: Vec<String>) -> Said { Said { line: words.join(" "), joined: words.concat(), words } }
}

/// Small letters and digits without accents, a space between words, and "The" at the start off unless it's all there is.
fn words(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut word = String::new();
    let end = |word: &mut String, out: &mut Vec<String>| if !word.is_empty() { out.push(std::mem::take(word)) };
    let take = |c: char, word: &mut String, out: &mut Vec<String>| match c {
        'a'..='z' | '0'..='9' => word.push(c),
        'A'..='Z' => word.push(c.to_ascii_lowercase()),
        '\'' | '`' | '’' | '‘' => {}
        '&' => { end(word, out); out.push("and".into()); }
        'ß' => word.push_str("ss"), 'æ' | 'Æ' => word.push_str("ae"), 'œ' | 'Œ' => word.push_str("oe"),
        'ø' | 'Ø' => word.push('o'), 'ł' | 'Ł' => word.push('l'), 'đ' | 'Đ' => word.push('d'), 'ı' => word.push('i'),
        // What an accent leaves behind when it's taken off its letter.
        '\u{300}'..='\u{36f}' => {}
        c if c.is_alphanumeric() => word.extend(c.to_lowercase()),
        _ => end(word, out),
    };
    if text.is_ascii() { text.chars().for_each(|c| take(c, &mut word, &mut out)); }
    else { text.nfkd().for_each(|c| take(c, &mut word, &mut out)); }
    if !word.is_empty() { out.push(word); }
    if out.len() > 1 && matches!(out[0].as_str(), "the" | "a" | "an") { out.remove(0); }
    // A second part by its number, however that's written. Not I, V and X, which are also just letters.
    for w in out.iter_mut().skip(1) {
        if let Some(n) = ["ii", "iii", "iv", "vi", "vii", "viii", "ix"].iter().position(|r| r == w) { *w = ["2", "3", "4", "6", "7", "8", "9"][n].into(); }
    }
    out
}

impl Query {
    /// None when there's nothing to look for.
    pub fn new(typed: &str) -> Option<Query> {
        let all = words(typed);
        if all.is_empty() { return None; }
        let year = all.last().filter(|w| all.len() > 1 && w.len() == 4).and_then(|w| w.parse::<i64>().ok()).filter(|y| (1900..2100).contains(y));
        let dated = year.map(|y| (Said::of(all[..all.len() - 1].to_vec()), y));
        // Words that may be left out ask for nothing, unless they're all there is; digits may be written as letters.
        let asked = |small_too: bool| all.iter().filter(|w| small_too || !small(w)).map(|w| letters(w).unwrap_or(0)).fold(0, |a, b| a | b);
        let needs = if all.iter().all(|w| small(w)) { asked(true) } else { asked(false) };
        // As many as `slipped` could let through: by each word, or by the whole run together.
        let spare = all.iter().map(|w| if w.chars().count() == 3 { 1 } else { allowed(w.chars().count()) }).sum::<usize>().max(2) as u32;
        Some(Query { said: Said::of(all), dated, needs, spare })
    }

    /// Whether the name can't fit, by its letters alone.
    fn ruled_out(&self, name: &str, spare: u32) -> bool { letters(name).is_some_and(|has| (self.needs & !has).count_ones() > spare) }

    /// How well a name fits as it's written. None: it doesn't.
    pub fn score(&self, name: &str, year: Option<i64>) -> Option<i32> {
        if self.ruled_out(name, 0) { return None; }
        let name = Said::of(words(name));
        written(&self.said, &name).max(self.dated.as_ref().filter(|(_, y)| year == Some(*y)).and_then(|(said, _)| written(said, &name)))
    }

    /// How well a name fits allowing for slips, and for the middle of a word.
    pub fn close(&self, name: &str, year: Option<i64>) -> Option<i32> {
        if self.ruled_out(name, self.spare) { return None; }
        let name = Said::of(words(name));
        slipped(&self.said, &name).max(self.dated.as_ref().filter(|(_, y)| year == Some(*y)).and_then(|(said, _)| slipped(said, &name)))
    }
}

/// Where in `line` the words stand side by side, the last perhaps unfinished: (at the start, finished).
fn together(line: &str, words: &str) -> Option<(bool, bool)> {
    let mut best = None;
    for (at, _) in line.match_indices(words) {
        if at > 0 && line.as_bytes()[at - 1] != b' ' { continue; }
        let end = at + words.len();
        best = best.max(Some((end == line.len() || line.as_bytes()[end] == b' ', at == 0)));
    }
    best.map(|(whole, start)| (start, whole))
}

/// The same with the spaces off both, from the start of a word: "spiderman" in "ultimate spider man".
fn run_together(name: &Said, joined: &str) -> Option<(bool, bool)> {
    let mut at = 0;
    let mut best = None;
    for (i, w) in name.words.iter().enumerate() {
        if name.joined[at..].starts_with(joined) {
            let mut end = at;
            let whole = name.words[i..].iter().any(|w| { end += w.len(); end == at + joined.len() });
            // "nolan" isn't the start of "No Land", though it could be.
            if !whole && w.len() < 3 { at += w.len(); continue; }
            best = best.max(Some((whole, i == 0)));
        }
        at += w.len();
    }
    best.map(|(whole, start)| (start, whole))
}

fn written(q: &Said, name: &Said) -> Option<i32> {
    if name.line == q.line { return Some(90); }
    if name.joined == q.joined { return Some(88); }
    let more = |n: usize| (name.words.len().saturating_sub(n) as i32).min(8);
    if let Some((start, whole)) = together(&name.line, &q.line) {
        return Some(match (start, whole) { (true, true) => 75, (true, false) => 61, (false, true) => 63, (false, false) => 54 } - more(q.words.len()));
    }
    if q.joined.len() > 2 {
        if let Some((start, whole)) = run_together(name, &q.joined) {
            return Some(match (start, whole) { (true, true) => 73, (true, false) => 60, (false, true) => 61, (false, false) => 48 } - more(q.words.len()));
        }
    }
    // "lotr", "got": three letters or more, or half of everything would be one.
    if let [w] = &q.words[..] {
        if w.len() > 2 && w.len() <= name.words.len() && w.chars().eq(name.words.iter().filter_map(|n| n.chars().next()).take(w.len())) {
            return Some(if w.len() == name.words.len() { 58 } else { 48 });
        }
    }
    // Each somewhere, in any order. One left alone says too little for that.
    let mut whole = true;
    let mut found = 0;
    for w in q.words.iter() {
        if name.words.iter().any(|n| n == w) { found += 1; continue; }
        if small(w) { continue; }
        if name.words.iter().any(|n| n.starts_with(w.as_str())) || name.words.windows(2).any(|p| w.strip_prefix(p[0].as_str()).is_some_and(|rest| !rest.is_empty() && (p[1] == rest || p[0].len() > 2 && p[1].starts_with(rest)))) { whole = false; found += 1; continue; }
        return None;
    }
    (found > 0 && q.words.iter().any(|w| !small(w))).then(|| (if whole { 56 } else { 46 }) - more(found))
}

/// How many slips a word may have.
fn allowed(len: usize) -> usize { match len { 0..=3 => 0, 4..=6 => 1, _ => 2 } }

fn slipped(q: &Said, name: &Said) -> Option<i32> {
    let (mut slips, mut found) = (0, 0);
    let last = q.words.len() - 1;
    // One word for two, or two for one: tried whole.
    if q.words.len() > 1 || name.words.len() > 1 {
        let may = allowed(q.joined.len());
        if let Some(n) = apart(&q.joined, &name.joined, may, false) { return Some(44 - 7 * n as i32); }
    }
    for (i, w) in q.words.iter().enumerate() {
        if name.words.iter().any(|n| n.starts_with(w.as_str())) { found += 1; continue; }
        if small(w) { continue; }
        // Three letters are too few to guess from, but not beside other words.
        let long = w.chars().count();
        let may = if long == 3 && q.words.len() > 1 { 1 } else { allowed(long) };
        let mut best: Option<usize> = None;
        for n in &name.words { best = [best, apart(w, n, may, i == last)].into_iter().flatten().min(); }
        // "spidrman": the pair as one word.
        if best.is_none() && may > 0 {
            for p in name.words.windows(2).filter(|p| p[0].as_bytes()[0] == w.as_bytes()[0]) { best = [best, apart(w, &p.concat(), may, i == last)].into_iter().flatten().min(); }
        }
        if best.is_none() && w.len() > 3 && name.words.iter().any(|n| n.contains(w.as_str())) { best = Some(2); }
        slips += best?;
        found += 1;
    }
    (found > 0).then(|| 38 - 6 * slips as i32 - (name.words.len().saturating_sub(found) as i32).min(6))
}

/// How many letters are wrong, missing, too many or swapped with the next, if no more than `may`. `unfinished`: `b` may go on.
fn apart(a: &str, b: &str, may: usize, unfinished: bool) -> Option<usize> {
    if may == 0 || a.len() > b.len() + may * 4 || (!unfinished && b.len() > a.len() + may * 4) { return None; }
    // Few start a word with the wrong letter; swapping the first two is another matter. Nearly every pair ends here.
    let (x, y) = (a.as_bytes(), b.as_bytes());
    if x.first() != y.first() && (x.first() != y.get(1) || x.get(1) != y.first()) { return None; }
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().take(a.chars().count() + may + 1).collect());
    if a.len().abs_diff(b.len()) > may && !(unfinished && b.len() > a.len()) { return None; }
    let (mut before, mut above): (Vec<usize>, Vec<usize>) = (Vec::new(), (0..=b.len()).collect());
    for i in 1..=a.len() {
        let mut row = Vec::with_capacity(b.len() + 1);
        row.push(i);
        for j in 1..=b.len() {
            let mut n = (above[j - 1] + usize::from(a[i - 1] != b[j - 1])).min(above[j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] { n = n.min(before[j - 2] + 1); }
            row.push(n);
        }
        if row.iter().min().is_some_and(|n| *n > may) { return None; }
        before = std::mem::replace(&mut above, row);
    }
    let n = if unfinished { *above.iter().min()? } else { *above.last()? };
    (n <= may).then_some(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fits(q: &str, name: &str) -> Option<i32> { Query::new(q).unwrap().score(name, None) }
    fn close(q: &str, name: &str) -> Option<i32> { Query::new(q).unwrap().close(name, None) }

    #[test]
    fn it_is_found_as_people_write_it() {
        for (q, name) in [
            ("spiderman", "Spider-Man: Homecoming"), ("spider man", "Spiderman"), ("lord rings", "The Lord of the Rings: The Two Towers"),
            ("avengers endgame", "Avengers: Endgame"), ("the bear", "The Bear"), ("bear", "The Bear"), ("amelie", "Amélie"), ("rocky 2", "Rocky II"),
            ("schindlers list", "Schindler’s List"), ("fast and furious", "Fast & Furious"), ("wall e", "WALL·E"), ("walle", "WALL·E"), ("et", "E.T. the Extra-Terrestrial"),
            ("aveng", "Avengers: Endgame"), ("spiderman no way", "Spider-Man: No Way Home"), ("rings lord", "The Lord of the Rings"), ("xmen", "X-Men"),
            ("進撃", "進撃の巨人"), ("lotr", "The Lord of the Rings: The Two Towers"), ("got", "Game of Thrones"), ("the", "The The"),
        ] { assert!(fits(q, name).is_some(), "{q} finds {name}"); }
        for (q, name) in [("bear", "The Unbearable Weight"), ("it", "Avengers: Infinity"), ("lord rings", "Lord of War"), ("the of", "The Matrix"), ("go", "Game of Thrones"), ("nolan", "No Land No Food")] { assert_eq!(fits(q, name), None, "{q} isn't {name}"); }
        assert!(Query::new(" -: ").is_none());
    }

    #[test]
    fn the_nearer_name_comes_first() {
        let order = |q: &str, names: &[&str]| {
            let scores: Vec<i32> = names.iter().map(|n| fits(q, n).unwrap_or_else(|| panic!("{q} finds {n}"))).collect();
            assert!(scores.windows(2).all(|s| s[0] > s[1]), "{q}: {names:?} {scores:?}");
        };
        order("bear", &["The Bear", "Bear Country", "Cocaine Bear", "The Bearded Man"]);
        order("dark kn", &["The Dark Knight", "Before the Dark Knight"]);
        order("alien", &["Alien", "Alien: Romulus", "Aliens Abroad"]);
    }

    /// The quick look at a name's letters never rules out one that fits.
    #[test]
    fn letters_rule_out_only_what_cannot_fit() {
        let names = ["The Lord of the Rings: The Two Towers", "Rocky II", "Spider-Man", "WALL·E", "Amélie", "Fast & Furious", "E.T.", "Game of Thrones", "The The", "Se7en", "Breaking Bad", "Up", "Oppenheimer"];
        for q in ["lotr", "rocky 2", "spidrman", "wal e", "ameile", "fast and furious", "et", "got", "the", "fast furios", "breakign bda", "up", "seven", "oppenhiemer", "lord of teh rings", "gmae of thornes"] {
            let q = Query::new(q).unwrap();
            for name in names {
                let said = Said::of(words(name));
                assert_eq!((q.score(name, None), q.close(name, None)), (written(&q.said, &said), slipped(&q.said, &said)), "{} in {name}", q.said.line);
            }
        }
    }

    #[test]
    fn a_year_picks_the_one_of_that_year() {
        let q = Query::new("dune 2021").unwrap();
        assert_eq!((q.score("Dune", Some(2021)), q.score("Dune", Some(1984))), (Some(90), None));
        assert_eq!(Query::new("blade runner 2049").unwrap().score("Blade Runner 2049", Some(2017)), Some(90));
    }

    #[test]
    fn slips_are_forgiven_but_not_other_words() {
        for (q, name) in [("foundatoin", "Foundation"), ("spidrman", "Spider-Man: Homecoming"), ("inceptoin", "Inception"), ("avangers endgme", "Avengers: Endgame"), ("intersteller", "Interstellar"),
            ("breakign bad", "Breaking Bad"), ("strnger thi", "Stranger Things"), ("oppenhiemer", "Oppenheimer"), ("john wik", "John Wick: Chapter 4"), ("breaking bda", "Breaking Bad"), ("bearable", "The Unbearable Weight")] {
            assert!(close(q, name).is_some(), "{q} finds {name}");
        }
        for (q, name) in [("heat", "Meat"), ("dune", "June"), ("dark", "Dork and Mindy"), ("bear", "Beat")] {
            assert!(close(q, name).is_none_or(|n| n < 34), "{q} is hardly {name}");
        }
        assert!(close("foundatoin", "Foundation") > close("foundatoin", "Foundations of a House"));
    }
}
