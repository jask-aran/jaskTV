//! What a search shows on the letter itself, before core has been asked: the titles the app already holds that fit what is
//! typed. They are the last answer's, narrowed, and your own: owned, listed and being watched. The likeliest first, by core's
//! own rules, so that its answer a moment later puts the same ones in the same places.
use crate::{Card, State};
use std::collections::HashMap;

/// As many as core answers with.
const MOST: usize = 120;

/// What the last answer's titles count for besides their names (core's `weights`), by key.
pub(crate) type Weights = HashMap<String, f64>;

/// None of them when nothing the app holds fits. A slip isn't guessed at: core has all there is to guess from.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn at_once(s: &State, typed: &str) -> Vec<Card> {
    let Some(q) = jasktv_core::TitleQuery::new(typed) else { return Vec::new() };
    // In no playlist and nobody's file: core doesn't find it either, and it would be gone again in a moment.
    let there = |c: &&Card| c.owned || c.playlists || c.quality > 0;
    let lib = s.library.as_ref();
    let mine = lib.iter().flat_map(|l| l.watchlist.iter().filter(there)).chain(s.watching.iter().map(|w| &w.card)).chain(lib.iter().flat_map(|l| &l.owned));
    // The last answer's first: those are the cards core will answer with.
    let all = s.results.iter().flatten().map(|c| (c, false)).chain(mine.map(|c| (c, true)));
    let mut seen = std::collections::HashSet::new();
    let mut fits: Vec<(f64, &Card)> = all.filter_map(|(c, mine)| {
        let fit = q.score(&c.title, c.year)?;
        // A title is there once, however it's held; a file nothing identifies is only itself.
        if !seen.insert((c.show, c.tmdb.map_or(Err(c.key.as_str()), Ok))) { return None; }
        Some((f64::from(fit) + s.search_weights.get(&c.key).copied().unwrap_or_else(|| guessed(c, mine)), c))
    }).collect();
    // Alike, as they were.
    fits.sort_by(|a, b| b.0.total_cmp(&a.0));
    fits.into_iter().take(MOST).map(|(_, c)| c.clone()).collect()
}

/// About what core gives a title it hasn't answered with yet: how it's liked, that it's yours, and a playlist's few copies.
#[cfg(not(target_arch = "wasm32"))]
fn guessed(c: &Card, mine: bool) -> f64 {
    c.rating.filter(|r| *r > 0.0).map_or(-2.0, |r| (r - 6.0).clamp(-3.0, 3.0)) + if mine { 8.0 } else { 0.0 } + if c.playlists || c.quality > 0 && !c.owned { 12.0 } else { 0.0 }
}

/// A browser has no core in it to match with, and its answers come at once or from far away.
#[cfg(target_arch = "wasm32")]
pub(crate) fn at_once(_: &State, _: &str) -> Vec<Card> { Vec::new() }

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::{poll_search, Found, Library, Watching};

    fn card(key: &str, title: &str, tmdb: i64) -> Card { Card { key: key.into(), title: title.into(), tmdb: Some(tmdb), playlists: true, ..Default::default() } }
    fn runtime() -> rune::Runtime<State> {
        let app = rune::App::new(rune::AppSpec::without_init("t", (1280.0, 800.0), crate::ui::view));
        let s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        rune::Runtime::new(s, crate::ui::view, (1280.0, 800.0), rune::Env::new(true, 1.0))
    }
    fn type_in(rt: &mut rune::Runtime<State>, words: &str) {
        rt.update(|s, tx| { s.query = rune::TextEdit::new(words); let now = s.clock; poll_search(s, now, tx); });
    }
    fn shown(rt: &rune::Runtime<State>) -> Vec<&str> { rt.state.results.iter().flatten().map(|c| c.key.as_str()).collect() }
    fn answer(titles: Vec<Card>, weights: &[f64], order: &[&str]) -> Found {
        Found { titles, weights: weights.to_vec(), order: order.iter().map(|k| k.to_string()).collect(), ..Default::default() }
    }

    #[test]
    fn what_is_yours_is_found_on_the_letter_itself() {
        let mut rt = runtime();
        rt.update(|s, _| {
            s.library = Some(Library {
                owned: vec![Card { owned: true, playlists: false, ..card("own:1", "Bear Country", 1) }, card("own:2", "Heat", 2)],
                watchlist: vec![card("movie:3", "Paddington Bear", 3), Card { playlists: false, ..card("movie:4", "Bear Nobody Has", 4) }],
                ..Default::default()
            });
            s.watching = vec![Watching { card: card("show:5", "The Bear", 5), ..Default::default() }];
        });
        type_in(&mut rt, "bear");
        assert_eq!(shown(&rt), ["show:5", "movie:3", "own:1"], "one many can have over one only you do, as core has it, and none core wouldn't find");
        // What core says of it is what stays, and is what the next letter goes through, in core's order.
        rt.update(|s, _| s.take_titles(Ok(answer(vec![card("show:5", "The Bear", 5), card("movie:8", "Brother Bear", 8), card("movie:7", "Teddy Bears", 7), card("movie:3", "Paddington Bear", 3)], &[9.0, 40.0, 60.0, 8.0], &["titles", "games", "channels"]))));
        assert_eq!(shown(&rt), ["show:5", "movie:8", "movie:7", "movie:3"]);
        type_in(&mut rt, "bears");
        assert_eq!(shown(&rt), ["movie:7"]);
        // Nothing the app holds: what was there stays until core has said.
        type_in(&mut rt, "bearsx");
        assert_eq!(shown(&rt), ["movie:7"]);
        type_in(&mut rt, "");
        assert!(rt.state.results.is_none());
    }

    /// Run by hand: how long the letter itself takes with a large library.
    #[test]
    #[ignore = "prints a time"]
    fn times_a_large_library() {
        let mut rt = runtime();
        let words = ["The Bear", "Heat", "Star Wars", "Paddington", "Se7en", "Amélie", "Breaking Bad", "Up", "Spider-Man", "Dune"];
        let many = |from: usize| (0..3000).map(|n| Card { overview: Some("About it. ".repeat(30)), ..card(&format!("movie:{}", from + n), &format!("{} {} {n}", words[n % 10], words[n / 10 % 10]), (from + n) as i64) }).collect::<Vec<_>>();
        rt.update(|s, _| s.library = Some(Library { owned: many(0), watchlist: many(9000), ..Default::default() }));
        for typed in ["s", "bear", "the bear", "spiderman", "xyz"] {
            let mut took: Vec<f64> = (0..9).map(|_| { let t = std::time::Instant::now(); std::hint::black_box(at_once(&rt.state, typed)); t.elapsed().as_secs_f64() * 1000.0 }).collect();
            took.sort_by(f64::total_cmp);
            println!("{typed:10} {:5.2} ms of 6000, {} fit", took[4], at_once(&rt.state, typed).len());
        }
    }

    #[test]
    fn polling_search_copies_the_query_only_when_it_changes() {
        let mut rt = runtime();
        rt.update(|s, tx| { s.query = rune::TextEdit::new("bear"); s.searched = "bear".into(); let now = s.clock; poll_search(s, now, tx); });
        crate::copy_watch::reset();
        for _ in 0..30 {
            rt.update(|s, tx| { let now = s.clock + 0.05; poll_search(s, now, tx); });
        }
        assert_eq!(crate::copy_watch::query(), 0, "an unchanged query was copied every poll");
        rt.update(|s, tx| { s.query = rune::TextEdit::new("bear 2"); let now = s.clock; poll_search(s, now, tx); });
        assert_eq!(rt.state.searched, "bear 2");
        assert_eq!(crate::copy_watch::query(), 1, "a changed query was copied once");
    }

    #[test]
    fn the_rest_of_a_search_leaves_the_titles_where_they_are() {
        let mut rt = runtime();
        type_in(&mut rt, "bear");
        let due = |rt: &rune::Runtime<State>| rt.state.search_due.is_some_and(|due| due <= rt.state.clock);
        rt.update(|s, _| s.take_titles(Ok(answer(vec![card("a", "Bear", 1)], &[1.0], &["titles", "channels", "games"]))));
        assert!(!due(&rt), "the rest waits for a pause in typing");
        assert_eq!(rt.state.found.order[0], "titles");
        // With more, from an add-on, after them.
        rt.update(|s, _| s.take_found(answer(vec![card("a", "Bear", 1), card("b", "Bear Two", 2)], &[], &["titles", "channels", "games"])));
        assert_eq!(shown(&rt), ["a", "b"]);
        // One that comes after the whole answer has less in it.
        rt.update(|s, _| s.take_titles(Ok(answer(vec![card("a", "Bear", 1)], &[1.0], &["titles"]))));
        assert_eq!(shown(&rt), ["a", "b"]);

        // A channel's name, or nothing by that name: the rest is asked for at once, and the page doesn't say there's nothing.
        type_in(&mut rt, "espn");
        rt.update(|s, _| s.take_titles(Ok(answer(vec![], &[], &[]))));
        assert!(due(&rt) && shown(&rt) == ["a", "b"]);
        type_in(&mut rt, "espn 2");
        assert!(!due(&rt));
        rt.update(|s, _| s.take_titles(Ok(answer(vec![card("c", "ESPN 2 Films", 3)], &[1.0], &["channels", "titles", "games"]))));
        assert!(due(&rt));
        assert_eq!(rt.state.found.order[0], "channels");
        // A core from before has no such answer.
        type_in(&mut rt, "espn 3");
        rt.update(|s, _| s.take_titles(Err("404".into())));
        assert!(rt.state.search_due.is_some());
    }
}
