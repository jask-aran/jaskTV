//! Watched and unwatched, said by hand: of a film, an episode, a season or a whole show.
//!
//! What was watched is where each copy of a title was left, so a mark is such a place too: at the end of the copy that was
//! watched last (else the first there is), or at the start of every copy that was begun.
use super::*;

/// Season and episode; a film is (0, 0).
type At = (i64, i64);

/// The copies there are of each episode, the one to mark first.
type Copies = std::collections::BTreeMap<At, Vec<String>>;

impl Api {
    /// `{show, tmdb, key, season, episode, watched}`: `key` is the card's, for a title nobody could name. Without an episode
    /// the whole season, without a season all of it.
    pub(super) fn mark_watched(&self, core: &Core, ix: &Index, v: &Value) -> Result<usize, String> {
        let watched = v["watched"].as_bool().ok_or("no watched")?;
        let (show, id, key) = (v["show"] == true, v["tmdb"].as_i64(), v["key"].as_str().unwrap_or(""));
        if id.is_none() && key.is_empty() { return Err("no title".into()); }
        let (season, episode) = (v["season"].as_i64(), v["episode"].as_i64());
        let positions = self.positions(core);
        let copies = self.copies_of(core, ix, show, id, key, &positions);
        let chosen = |at: At| !show || season.is_none_or(|s| s == at.0 && episode.is_none_or(|e| e == at.1));
        if !copies.keys().any(|at| chosen(*at)) { return Err("nothing of it is here".into()); }
        let profile = core.link.profile();
        let marks: Vec<_> = marks(&copies, &positions, chosen, watched, now_ms()).into_iter().map(|(k, p)| (format!("{profile}|{k}"), p)).collect();
        let (n, lan) = (marks.len(), core.lan.clone());
        if n > 0 { core.link.put_positions(marks, move |r| lan.share(r)); }
        Ok(n)
    }

    fn copies_of(&self, core: &Core, ix: &Index, show: bool, id: Option<i64>, key: &str, positions: &serde_json::Map<String, Value>) -> Copies {
        let mut out = Copies::new();
        let mut add = |at: At, key: String| { let keys = out.entry(at).or_default(); if !keys.contains(&key) { keys.push(key); } };
        let at = |f: &Value| if show { (f["season"].as_i64().unwrap_or(0), f["episode"].as_i64().unwrap_or(0)) } else { (0, 0) };
        for o in owned_snapshot(core).iter().filter(|o| o.show == show && if id.is_some() { o.tmdb == id } else { o.card["key"] == key }) {
            for f in &o.files { if let Some(k) = f["mediaKey"].as_str() { add(at(f), k.into()); } }
        }
        let Some(id) = id else { return out };
        let policy = SourcePolicy::default();
        if show {
            let mut here: Vec<Value> = Vec::new();
            for c in ix.shows(id) {
                if self.series_here(ix, c.login, &c.series) { here.extend(self.provider_episodes_cached(ix, c.login, &c.series, positions)); }
            }
            for e in &here { if let Some(k) = e["mediaKey"].as_str() { add(at(e), k.into()); } }
        } else {
            for c in ix.films(id) { add((0, 0), format!("movie|{}|{}", ix.logins[c.login].uid, c.stream)); }
        }
        for k in positions.keys().filter_map(|k| addons::Key::parse(k)).filter(|k| k.show == show && k.tmdb == id) {
            add(k.at.unwrap_or((0, 0)), k.text());
        }
        if !show {
            if out.is_empty() { out.insert((0, 0), vec![addons::Key::any(false, id, None, policy).text()]); }
            return out;
        }
        // Not opened yet, so its episodes aren't here: asked for as its page does.
        if out.is_empty() {
            if let Some(c) = Self::chosen_show(ix, id, None, policy) {
                for e in self.provider_episodes(core, ix, c.login, &c.series, positions) {
                    if let Some(k) = e["mediaKey"].as_str() { out.entry(at(&e)).or_default().push(k.into()); }
                }
            }
        }
        // Those its page has from add-ons and torrents only.
        let others = self.addons.has(core) || core.search.can_play();
        if out.is_empty() || others && addons::episodes_here(core, id) {
            for e in addons::episodes(core, id, positions, None, policy) {
                if let Some(k) = e["mediaKey"].as_str() { out.entry(at(&e)).or_insert_with(|| vec![k.into()]); }
            }
        }
        out
    }
}

/// The places that say so. What Continue watching goes by is the episode watched last, so a mark on one before it (or on a
/// special, which comes after every season) is dated just before that: catching up on the past doesn't lose your place.
fn marks(copies: &Copies, positions: &serde_json::Map<String, Value>, chosen: impl Fn(At) -> bool, watched: bool, now: i64) -> Vec<(String, Value)> {
    let time = |k: &str| positions.get(k).map_or(0, |p| p["t"].as_i64().unwrap_or(0));
    let length = |k: &str| positions.get(k).and_then(|p| p["d"].as_i64()).filter(|d| *d > 0);
    // Of an episode, the copy left last of those that count for anything.
    let last = |keys: &[String]| keys.iter().filter(|k| positions.get(*k).is_some_and(meaningful)).max_by_key(|k| time(k)).cloned();
    if !watched {
        return copies.iter().filter(|(at, _)| chosen(**at)).flat_map(|(_, keys)| keys)
            .filter(|k| positions.get(*k).is_some_and(|p| p["p"].as_i64().unwrap_or(0) > 0))
            .map(|k| (k.clone(), json!({ "p": 0, "d": length(k).unwrap_or(0), "t": now.max(time(k) + 1) })))
            .collect();
    }
    let kept: Vec<(At, i64)> = copies.iter().filter(|(at, _)| !chosen(**at) && at.0 > 0).filter_map(|(at, keys)| Some((*at, time(&last(keys)?)))).collect();
    let regular = copies.keys().any(|at| at.0 > 0 && chosen(*at));
    copies.iter().filter(|(at, _)| chosen(**at)).filter_map(|(at, keys)| {
        let left = last(keys);
        if left.as_ref().is_some_and(|k| finished(&positions[k])) { return None; }
        let key = left.or_else(|| keys.first().cloned())?;
        let special = at.0 == 0;
        let before = kept.iter().filter(|(k, _)| special || k > at).map(|(_, t)| t - 1).max();
        let date = before.map_or(now, |t| t.min(now)) - i64::from(special && regular);
        // Newer than anything said of this episode before, or that would still be what counts.
        let newest = keys.iter().map(|k| time(k)).max().unwrap_or(0);
        // How long it is isn't known of a copy that was never opened.
        let d = length(&key).unwrap_or(1);
        Some((key, json!({ "p": d, "d": d, "t": date.max(newest + 1) })))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copies(list: &[(At, &[&str])]) -> Copies { list.iter().map(|(at, keys)| (*at, keys.iter().map(|k| k.to_string()).collect())).collect() }
    fn at(list: &[(&str, i64, i64, i64)]) -> serde_json::Map<String, Value> {
        list.iter().map(|(k, p, d, t)| (k.to_string(), json!({ "p": p, "d": d, "t": t, "own": true }))).collect()
    }
    /// The positions as they are once the marks are in.
    fn after(positions: &serde_json::Map<String, Value>, marks: Vec<(String, Value)>) -> serde_json::Map<String, Value> {
        let mut all = positions.clone();
        all.extend(marks);
        all
    }
    fn next(copies: &Copies, positions: &serde_json::Map<String, Value>) -> Option<At> {
        let rows = copies.iter().flat_map(|(at, keys)| keys.iter().map(move |k| json!({ "season": at.0, "episode": at.1, "mediaKey": k, "position": positions.get(k) }))).collect();
        let row = continuation(&json!({}), &merge_episodes(rows))?;
        Some((row["season"].as_i64()?, row["episode"].as_i64()?))
    }
    const LONG: i64 = 1_000_000;

    /// 2026-12-31: a press was refused for minutes as core had just been reading how large the copies are.
    #[test]
    fn with_one_stream_nothing_is_read_while_a_device_is_in_use() {
        assert!(!super::super::may_look(1, false) && !super::super::may_look(0, false));
        assert!(super::super::may_look(1, true), "in the hours set for it, once nobody is about");
        assert!(super::super::may_look(2, false), "an account with a stream to spare can");
        let at = |set: Option<&str>, h: u32| super::super::within_hours(set, h * 60 + 59);
        assert_eq!([2, 3, 5, 6].map(|h| at(None, h)), [false, true, true, false], "3 to 6 without a word");
        assert_eq!([21, 22, 0, 1, 2].map(|h| at(Some("22-2"), h)), [false, true, true, true, false], "past midnight");
        assert!(!at(Some("off"), 4) && at(Some("nonsense"), 4));
    }

    /// A copy that was set stays the one that plays, from where another was left; without one it's the copy watched last.
    #[test]
    fn a_set_copy_goes_on_from_where_another_was_left() {
        let rows = |set: bool| vec![json!({ "season": 3, "episode": 4, "mediaKey": "ep|p|9/4", "set": set, "position": null }),
            json!({ "season": 3, "episode": 4, "mediaKey": "own:a", "position": { "p": 400_000, "d": LONG, "t": 9, "own": true } })];
        let got = merge_episodes(rows(true));
        assert_eq!((got.len(), got[0]["mediaKey"].as_str(), got[0]["position"]["p"].as_i64()), (1, Some("ep|p|9/4"), Some(400_000)));
        assert_eq!(merge_episodes(rows(false))[0]["mediaKey"], "own:a");
    }

    #[test]
    fn a_film_is_marked_on_the_copy_watched_last_and_unmarked_on_all() {
        let film = copies(&[((0, 0), &["own:a", "movie|p|1", "movie|p|2"])]);
        assert_eq!(marks(&film, &at(&[]), |_| true, true, 50), [("own:a".to_string(), json!({ "p": 1, "d": 1, "t": 50 }))]);
        let had = at(&[("movie|p|1", 500_000, LONG, 90), ("own:a", 400_000, LONG, 10)]);
        // Another device's clock was ahead.
        assert_eq!(marks(&film, &had, |_| true, true, 50), [("movie|p|1".to_string(), json!({ "p": LONG, "d": LONG, "t": 91 }))]);
        let seen = after(&had, marks(&film, &had, |_| true, true, 50));
        assert!(marks(&film, &seen, |_| true, true, 60).is_empty(), "it is already");
        let none = after(&seen, marks(&film, &seen, |_| true, false, 60));
        assert!(none.values().all(|p| !meaningful(p)) && none.len() == 2, "{none:?}");
    }

    #[test]
    fn marking_an_earlier_season_keeps_your_place() {
        let show = copies(&[((0, 1), &["s"]), ((1, 1), &["a"]), ((1, 2), &["b", "b2"]), ((2, 1), &["c"]), ((2, 2), &["d"]), ((3, 1), &["e"])]);
        let had = at(&[("d", 500_000, LONG, 100)]);
        assert_eq!(next(&show, &had), Some((2, 2)));
        let one = after(&had, marks(&show, &had, |x| x.0 == 1, true, 1000));
        assert!(finished(&one["a"]) && finished(&one["b"]) && !one.contains_key("b2"));
        assert_eq!(next(&show, &one), Some((2, 2)), "still in the middle of it");
        let special = after(&had, marks(&show, &had, |x| x.0 == 0, true, 1000));
        assert_eq!(next(&show, &special), Some((2, 2)));
        // The one being watched: on to the next.
        assert_eq!(next(&show, &after(&had, marks(&show, &had, |x| x == (2, 2), true, 1000))), Some((3, 1)));
        // A season nobody began: on to the one after it.
        assert_eq!(next(&show, &after(&at(&[]), marks(&show, &at(&[]), |x| x.0 == 1, true, 1000))), Some((2, 1)));
    }

    #[test]
    fn a_whole_show_marked_still_says_when_there_is_more_of_it() {
        let mut show = copies(&[((0, 1), &["s"]), ((1, 1), &["a"]), ((1, 2), &["b"])]);
        let seen = after(&at(&[]), marks(&show, &at(&[]), |_| true, true, 1000));
        assert_eq!((seen.len(), next(&show, &seen)), (3, None));
        show.insert((1, 3), vec!["c".into()]);
        assert_eq!(next(&show, &seen), Some((1, 3)), "a new episode, though a special was marked too");
        let none = after(&seen, marks(&show, &seen, |_| true, false, 2000));
        assert_eq!(next(&show, &none), None);
        assert!(none.values().all(|p| !meaningful(p)));
    }
}
