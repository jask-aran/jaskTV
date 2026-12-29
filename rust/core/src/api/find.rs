//! One search over everything there is to watch, whatever page it's asked from:
//!
//!  - `GET /api/search/titles?q=`: films and shows alone, which take a few milliseconds and wait for nothing else, and in
//!    which order the kinds are to be shown once the others are there. `weights`: what each title counts for besides its
//!    name, so that whoever shows them can put them in order for the next letter before this has answered again.
//!  - `GET /api/search/all?q=`: films and shows, games and channels, each the likeliest first, and in which order the kinds
//!    are to be shown.
//!  - `GET /api/search/people?q=`: people TMDB knows. Asked apart, as it's over the internet and the rest is here.
//!  - `GET /api/search/named?q=`: films and shows by the other names they have ("shingeki no kyojin", "la casa de papel"),
//!    which only TMDB knows. For when nothing here has the words as they were typed (`guessed`).
//!
//! Nothing here opens a stream or asks the playlist's provider anything: games are what Live TV last found.
use super::live_pages;
use crate::Core;
use jasktv_engine::search::Query;
use serde_json::{json, Value};

const GAMES: usize = 12;
const CHANNELS: usize = 24;
const PEOPLE: usize = 12;
/// A slip counts for less than any name that has the word: a game or channel isn't guessed at where one was found.
const GUESS: i32 = 40;

/// What `order` gives films and shows over a channel whose name fits as well, and from where no channel's fits better.
const FIRST: i32 = 12;
const SURELY: i32 = 90 - FIRST;

/// How well any of the names fits.
fn best<'a>(q: &Query, names: impl IntoIterator<Item = &'a str>, close: bool) -> Option<i32> {
    names.into_iter().filter_map(|n| if close { q.close(n, None) } else { q.score(n, None) }).max()
}

/// The ones that fit as written, or with none the ones that nearly do, if it's to be guessed at.
fn fitting<T>(all: &[T], guess: bool, score: impl Fn(&T, bool) -> Option<i32>) -> Vec<(i32, usize)> {
    let look = |close: bool| -> Vec<(i32, usize)> { all.iter().enumerate().filter_map(|(i, x)| Some((score(x, close)?, i))).collect() };
    let found = look(false);
    if found.is_empty() && guess { look(true) } else { found }
}

/// The games Live TV last found.
fn on_offer(held: &Option<std::sync::Arc<Value>>) -> &[Value] {
    held.as_ref().and_then(|v| v["listings"].as_array()).map_or(&[], Vec::as_slice)
}

pub(super) fn titles(core: &Core, ix: &super::Index, typed: &str) -> Value {
    let Some(q) = Query::new(typed) else { return json!({"titles": [], "order": [], "weights": []}) };
    let (titles, weights) = super::search_here(core, ix, typed.trim());
    let written = titles.first().and_then(|t| t["title"].as_str()).and_then(|t| best(&q, [t], false));
    // Where nothing fits as written the others are guessed at as well, which takes them longer: `all` says.
    let order = written.map_or_else(Vec::new, |fit| {
        let held = core.api.whats_on.held(core);
        // No channel goes over a film or show of that very name, so there they needn't be looked at.
        order(fit, games(&q, false, on_offer(&held)).1, if fit >= SURELY { 0 } else { live_pages::fit(core, &q) })
    });
    json!({"titles": titles, "weights": weights, "order": order, "guessed": written.is_none()})
}

pub(super) fn all(core: &Core, titles: Value, typed: &str) -> Value {
    let Some(q) = Query::new(typed) else { return json!({"titles": [], "games": [], "channels": [], "order": []}) };
    let first = titles.as_array().and_then(|t| t.first()).and_then(|t| t["title"].as_str());
    let written = first.and_then(|t| best(&q, [t], false));
    // With a film or show of that name, the word wasn't a slip.
    let guess = written.is_none();
    let (games, game_fit) = games(&q, guess, on_offer(&core.api.whats_on.held(core)));
    let (channels, channel_fit) = live_pages::find(core, &q, guess, CHANNELS);
    let title_fit = written.or_else(|| first.and_then(|t| best(&q, [t], true))).unwrap_or(0);
    // The channels are sorted the first time anything asks for them, which takes a few seconds.
    let sorting = core.api.whats_on.made() == 0;
    json!({"order": order(title_fit, game_fit, channel_fit), "titles": titles, "games": games, "channels": channels, "sorting": sorting, "guessed": guess})
}

/// Films and shows first, unless a game's or channel's name is clearly what was typed.
fn order(titles: i32, games: i32, channels: i32) -> Vec<&'static str> {
    let mut all = [(titles + FIRST, "titles"), (games + 6, "games"), (channels, "channels")];
    all.sort_by_key(|(fit, _)| std::cmp::Reverse(*fit));
    all.map(|(_, k)| k).to_vec()
}

/// Games by their sides, name or league: those being played first, then those to come. And how well the best fits.
fn games(q: &Query, guess: bool, listings: &[Value]) -> (Vec<Value>, i32) {
    let text = |v: &'_ Value| v.as_str().unwrap_or("").to_string();
    let mut found = fitting(listings, guess, |g, close| {
        let e = &g["event"];
        let mut names = vec![text(&e["title"])];
        for s in e["sides"].as_array().into_iter().flatten() {
            names.push(text(&s["place"]));
            names.extend(s["names"].as_array().into_iter().flatten().map(|n| text(n)));
            names.push(names[names.len() - s["names"].as_array().map_or(0, Vec::len) - 1].clone() + " " + s["names"][0].as_str().unwrap_or(""));
        }
        let side = best(q, names.iter().filter(|n| !n.is_empty()).map(String::as_str), close);
        // "nba", "premier league": all of them, but after a side of that name.
        let sport = jasktv_engine::live::events::sport_by_key(g["sport"].as_str().unwrap_or("")).map_or("", |s| s.label);
        let league = if close { None } else { best(q, [sport, e["league"].as_str().unwrap_or("")].into_iter().filter(|n| !n.is_empty()), false).filter(|n| *n > GUESS).map(|n| n - 8) };
        side.max(league)
    });
    let fit = found.iter().map(|f| f.0).max().unwrap_or(0);
    let start = |g: &Value| g["start"].as_i64().unwrap_or(i64::MAX);
    found.sort_by_key(|(score, i)| {
        let (g, e) = (&listings[*i], &listings[*i]["event"]);
        let when = if e["live"] == true { 0 } else if e["finished"] == true { 2 } else { 1 };
        // What's over: the latest first.
        (when, g["ways"].as_array().is_none_or(Vec::is_empty), std::cmp::Reverse(score / 10), if when == 2 { -start(g) } else { start(g) })
    });
    let cards = found.iter().take(GAMES).map(|(_, i)| {
        let (g, e) = (&listings[*i], &listings[*i]["event"]);
        let sides: Vec<Value> = e["sides"].as_array().into_iter().flatten().map(|s| {
            // "LA Clippers", not "LA": the feeds have it whole, or apart from its city.
            let (place, own) = (s["place"].as_str().unwrap_or(""), s["names"][0].as_str().unwrap_or(""));
            json!({"name": if place.contains(own) { place.to_string() } else if own.contains(place) { own.to_string() } else { format!("{place} {own}") }, "logo": s["logo"]})
        }).collect();
        // "NBA" says it shorter; a cricket tour's own name says more than "Cricket".
        let label = jasktv_engine::live::events::sport_by_key(g["sport"].as_str().unwrap_or("")).map(|s| s.label);
        let league = e["league"].as_str().filter(|_| g["sport"] == "cricket").or(label);
        json!({"id": e["id"], "title": e["title"], "sport": g["sport"], "league": league, "live": e["live"], "over": e["finished"], "start": g["start"], "allDay": e["all_day"],
            "sides": sides, "ways": g["ways"].as_array().map_or(0, Vec::len)})
    }).collect();
    (cards, fit)
}

/// What there is to play of what TMDB finds under these words, the best known first.
pub(super) fn named(core: &Core, ix: &super::Index, typed: &str) -> Value {
    let typed = typed.trim();
    if typed.chars().count() < 3 { return json!([]); }
    let ask = format!("query={}&include_adult=false", crate::search::enc(typed));
    let (films, shows) = std::thread::scope(|scope| {
        let shows = scope.spawn(|| super::tmdb(core, "search/tv", &ask));
        (super::tmdb(core, "search/movie", &ask), shows.join().ok().flatten())
    });
    let owned = super::owned_snapshot(core);
    let cards = known_titles(&films, &shows).into_iter().filter_map(|(show, id)| {
        let mine = owned.iter().position(|o| o.show == show && o.tmdb == Some(id));
        let entry = match ix.listed(show, id) {
            Some((info, quality)) => super::Entry::Listed { info, quality, added: 0, owned: mine.is_some() },
            None => super::Entry::Owned(mine?),
        };
        super::entry_card(&owned, show, entry)
    });
    cards.take(12).collect()
}

/// TMDB's first finds of each kind, the more popular first: it puts a film of that very name nobody saw over the one
/// everybody calls that.
fn known_titles(films: &Option<Value>, shows: &Option<Value>) -> Vec<(bool, i64)> {
    let rows = |v: &Option<Value>, show: bool| -> Vec<(f64, bool, i64)> {
        v.as_ref().and_then(|v| v["results"].as_array()).into_iter().flatten().take(10).filter_map(|r| Some((r["popularity"].as_f64().unwrap_or(0.0), show, r["id"].as_i64()?))).collect()
    };
    let mut all = rows(films, false);
    all.extend(rows(shows, true));
    all.sort_by(|a, b| b.0.total_cmp(&a.0));
    all.into_iter().map(|(_, show, id)| (show, id)).collect()
}

/// People by name, the best known first.
pub(super) fn people(core: &Core, typed: &str) -> Value {
    let Some(q) = Query::new(typed).filter(|_| typed.trim().chars().count() > 2) else { return json!([]) };
    let found = super::tmdb(core, "search/person", &format!("query={}&include_adult=false", crate::search::enc(typed.trim())));
    found.as_ref().and_then(|v| v["results"].as_array()).map_or(json!([]), |r| known_people(&q, r))
}

fn known_people(q: &Query, results: &[Value]) -> Value {
    let mut found: Vec<(f64, Value)> = results.iter().filter_map(|p| {
        let name = p["name"].as_str()?;
        // TMDB finds people under other names of theirs too; those have no place under what was typed.
        let fit = best(q, [name], false).or_else(|| best(q, [name], true))?;
        // Someone nobody has a picture of is seldom who was meant.
        let photo = super::img(p["profile_path"].as_str(), "w185")?;
        let known: Vec<&str> = p["known_for"].as_array().into_iter().flatten().filter_map(|k| k["title"].as_str().or_else(|| k["name"].as_str())).take(2).collect();
        let role = if known.is_empty() { p["known_for_department"].as_str().unwrap_or("").to_string() } else { known.join(", ") };
        Some((f64::from(fit) + 12.0 * (1.0 + p["popularity"].as_f64().unwrap_or(0.0)).log2(), json!({"id": p["id"].as_i64()?, "name": name, "role": role, "photo": photo})))
    }).collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    found.into_iter().take(PEOPLE).map(|(_, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(id: &str, sides: [(&str, &str); 2], live: bool, over: bool, start: i64, ways: usize) -> Value {
        json!({"sport": "nba", "start": start, "ways": vec![json!({}); ways], "event": {"id": id, "title": format!("{} v {}", sides[0].0, sides[1].0), "league": "NBA", "live": live, "finished": over, "all_day": false,
            "sides": sides.map(|(place, name)| json!({"place": place, "names": [name], "logo": null}))}})
    }

    #[test]
    fn a_game_is_found_by_its_sides_or_league_what_is_on_first() {
        let all = [game("old", [("Cleveland", "Cavaliers"), ("Boston", "Celtics")], false, true, 1, 0), game("next", [("Miami", "Heat"), ("Cleveland", "Cavaliers")], false, false, 9, 1),
            game("now", [("Cleveland", "Cavaliers"), ("New York", "Knicks")], true, false, 5, 2), game("else", [("Utah", "Jazz"), ("Denver", "Nuggets")], true, false, 5, 2)];
        let ids = |q: &str| games(&Query::new(q).unwrap(), true, &all).0.iter().map(|g| g["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(ids("cavaliers"), ["now", "next", "old"]);
        assert_eq!(ids("cleveland cavaliers"), ["now", "next", "old"]);
        assert_eq!(ids("cavalires"), ["now", "next", "old"], "a slip");
        assert_eq!(ids("nba").len(), 4);
        let sides = |name: &str| games(&Query::new("cleveland").unwrap(), true, &[game("g", [("Cleveland", name), ("Boston", "Celtics")], false, false, 1, 1)]).0[0]["sides"][0]["name"].clone();
        assert_eq!([sides("Cavaliers"), sides("Cleveland Cavaliers"), sides("Cleveland")], ["Cleveland Cavaliers", "Cleveland Cavaliers", "Cleveland"]);
        assert!(ids("dune").is_empty());
    }

    #[test]
    fn films_come_first_unless_it_is_a_channel_or_a_side() {
        assert_eq!(order(90, 90, 90)[0], "titles");
        assert_eq!(order(61, 0, 90), ["channels", "titles", "games"]);
        assert_eq!(order(0, 90, 0)[0], "games");
        assert_eq!(order(SURELY, 0, 90)[0], "titles", "however well a channel's name fits");
    }

    #[test]
    fn other_names_give_the_best_known_first() {
        let v = |rows: &[(i64, f64)]| Some(json!({"results": rows.iter().map(|(id, p)| json!({"id": id, "popularity": p})).collect::<Vec<_>>()}));
        assert_eq!(known_titles(&v(&[(1, 2.0), (2, 9.0)]), &v(&[(7, 50.0)])), [(true, 7), (false, 2), (false, 1)]);
        assert!(known_titles(&None, &Some(json!({"success": false}))).is_empty());
    }

    #[test]
    fn people_are_who_was_named() {
        let p = |name: &str, popularity: f64, photo: Value| json!({"id": 1, "name": name, "popularity": popularity, "profile_path": photo, "known_for_department": "Directing", "known_for": [{"title": "Tenet"}]});
        let found = known_people(&Query::new("nolan").unwrap(), &[p("Nolan Nobody", 0.1, json!("/a")), p("Christopher Nolan", 30.0, json!("/b")), p("No Picture Nolan", 50.0, Value::Null), p("Someone Else", 90.0, json!("/c"))]);
        assert_eq!(found.as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect::<Vec<_>>(), ["Christopher Nolan", "Nolan Nobody"]);
        assert_eq!(found[0]["role"], "Tenet");
    }
}
