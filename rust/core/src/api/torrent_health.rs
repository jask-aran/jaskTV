//! Whether a torrent will stream: what the film needs a second, against what those who have it can be expected to send.
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// What one who has all of it was seen to give, in Mbit/s, counting those that can't be reached (measured on films with 50 to
/// 200 of them, which gave 0.4 to 3 each).
const EACH: f64 = 1.0;
/// How long one that didn't open goes to the end.
const LATELY: Duration = Duration::from_secs(6 * 3600);

/// "great": it has a few times what it needs. "good": enough. "slow": it will stop now and then. "poor": download it
/// instead. "dead": nobody has all of it.
pub(super) fn goes(size: Option<u64>, seconds: Option<f64>, pack: bool, height: i64, seeders: u64, leechers: u64) -> (&'static str, f64) {
    // A season's size says nothing of one episode, and some sites give none.
    let usual = match height { h if h >= 2000 => 20.0, h if h >= 1000 => 8.0, h if h >= 700 => 4.0, _ => 2.0 };
    let needs = match (size, seconds) { (Some(b), Some(s)) if !pack && b > 0 && s > 300.0 => b as f64 * 8.0 / s / 1e6, _ => usual };
    if seeders == 0 { return ("dead", needs); }
    let (s, l) = (seeders as f64, leechers as f64);
    // Those still getting it take a share.
    let spare = s * EACH * s / (s + 0.3 * l) / needs.max(0.1);
    // With so few, one leaving or not answering is the end of it.
    let most = match seeders { 1..=2 => 1, 3..=9 => 2, _ => 3 };
    let word = match spare { r if r >= 3.0 => 3, r if r >= 1.2 => 2, r if r >= 0.4 => 1, _ => 0 };
    (["poor", "slow", "good", "great"][word.min(most)], needs)
}

fn hash(r: &Value) -> Option<String> {
    if r["origin"] != "torrent" { return None; }
    r["key"].as_str()?.strip_prefix("tor:")?.get(..40).filter(|h| h.bytes().all(|b| b.is_ascii_alphanumeric())).map(str::to_owned)
}

/// Asks the trackers how many have each torrent now. Sites say it too, and are often months behind.
pub(super) fn count(rows: &mut [Value]) {
    let bytes = |h: &str| -> Option<[u8; 20]> { let mut o = [0; 20]; for (i, b) in o.iter_mut().enumerate() { *b = u8::from_str_radix(h.get(i * 2..i * 2 + 2)?, 16).ok()?; } Some(o) };
    let mut all: Vec<[u8; 20]> = rows.iter().filter_map(hash).filter_map(|h| bytes(&h)).collect();
    all.sort_unstable();
    all.dedup();
    let live = jasktv_torrent::count(&all, Duration::from_millis(1300));
    for r in rows.iter_mut() {
        let Some(c) = hash(r).and_then(|h| bytes(&h)).and_then(|h| live.get(&h).copied()) else { continue };
        (r["seeders"], r["leechers"], r["counted"]) = (json!(c.seeders), json!(c.leechers), json!(true));
    }
}

/// Says how each torrent among `rows` will go, and marks the one to take ("pick") when there is one that will do. `rank`: how
/// well its picture and language suit, less is better.
pub(super) fn judge(rows: &mut [Value], seconds: Option<f64>, failed: &HashMap<String, Instant>, rank: &dyn Fn(&Value) -> (i64, i64, i64)) {
    let mut best: Option<((i64, i64, i64, i64), usize)> = None;
    for (n, r) in rows.iter_mut().enumerate() {
        if r["origin"] != "torrent" { continue; }
        // A site's own count can be months old: without a tracker's word it counts half.
        let sure = r["counted"] == true;
        let seeders = r["seeders"].as_u64().unwrap_or(0);
        let (mut word, needs) = goes(r["size"].as_u64(), seconds, r["pack"] == true, r["resolution"].as_i64().unwrap_or(0),
            if sure { seeders } else { seeders.div_ceil(2) }, r["leechers"].as_u64().unwrap_or(0));
        if hash(r).is_some_and(|h| failed.get(&h).is_some_and(|at| at.elapsed() < LATELY)) {
            r["did"] = json!("broken");
            word = if word == "dead" { "dead" } else { "poor" };
        }
        (r["goes"], r["needs"]) = (json!(word), json!((needs * 10.0).round() / 10.0));
        if matches!(word, "great" | "good") {
            let (a, b, c) = rank(r);
            let at = (a, b, c, i64::from(word == "good") * 1_000_000 - seeders as i64);
            if best.is_none_or(|(b, _)| at < b) { best = Some((at, n)); }
        }
    }
    if let Some((_, n)) = best { rows[n]["pick"] = json!(true); }
}

/// Where a torrent goes in the list: the pick, then those that will do, and last those nobody has.
pub(super) fn place(r: &Value) -> i64 {
    if r["origin"] != "torrent" { return 0; }
    if r["pick"] == true { return -1; }
    match r["goes"].as_str() { Some("great" | "good") => 0, Some("slow") => 1, Some("poor") => 2, _ => 3 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_film_is_weighed_against_those_who_have_it() {
        let film = |gb: f64, s: u64, l: u64| goes(Some((gb * 1e9) as u64), Some(5796.0), false, 2160, s, l).0;
        // As their trackers said on 2026-12-29: the first never started, the others streamed.
        assert_eq!(film(43.7, 8, 8), "poor");
        assert_eq!((film(10.6, 90, 10), film(1.6, 198, 74), film(4.7, 57, 13)), ("great", "great", "great"));
        assert_eq!((film(1.6, 1, 0), film(1.6, 5, 0), film(1.6, 0, 40)), ("slow", "good", "dead"));
        assert!(film(25.0, 50, 200) != "great");
        assert_eq!(goes(Some(60_000_000_000), Some(2600.0), true, 1080, 40, 5), ("great", 8.0), "a season is not one episode");
    }

    #[test]
    fn the_best_that_will_stream_is_picked() {
        let row = |h: char, res: i64, gb: f64, s: u64| json!({ "origin": "torrent", "key": format!("tor:{}", h.to_string().repeat(40)), "resolution": res, "size": (gb * 1e9) as u64, "seeders": s, "counted": true });
        let mut rows = vec![row('0', 2160, 43.7, 8), row('g', 2160, 4.7, 120), row('h', 1080, 1.6, 400), json!({ "origin": "playlist", "key": "movie|a|1" })];
        judge(&mut rows, Some(5796.0), &HashMap::new(), &|r| (0, 0, -r["resolution"].as_i64().unwrap()));
        assert_eq!(rows.iter().map(|r| r["pick"] == true).collect::<Vec<_>>(), [false, true, false, false], "4K that streams, not the 4K that won't");
        assert_eq!((place(&rows[0]), place(&rows[1]), place(&rows[2]), rows[3]["goes"].is_null()), (2, -1, 0, true));
        let failed = HashMap::from([("g".repeat(40), Instant::now())]);
        rows.iter_mut().for_each(|r| r["pick"] = Value::Null);
        judge(&mut rows, Some(5796.0), &failed, &|r| (0, 0, -r["resolution"].as_i64().unwrap()));
        assert!(rows[2]["pick"] == true && rows[1]["did"] == "broken", "one that just failed isn't offered again");
    }
}
