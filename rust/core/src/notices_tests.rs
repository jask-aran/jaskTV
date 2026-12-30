use super::*;
use serde_json::{json, Value};

const NOW: i64 = 1_798_632_000_000; // 2026-12-30, noon in UTC

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("jasktv-notices-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(live(&dir)).unwrap();
    dir
}

/// ESPN's scoreboard of a day: (game, start, home team, away team).
fn day(games: &[(&str, &str, &str, &str)]) -> Vec<u8> {
    let side = |id: &str, home: bool| json!({ "id": id, "homeAway": if home { "home" } else { "away" }, "team": { "id": id, "displayName": format!("Team {id}"), "shortDisplayName": id } });
    let events: Vec<Value> = games.iter().map(|(id, at, home, away)| json!({
        "id": id, "date": at, "name": format!("Team {away} at Team {home}"), "status": { "type": { "state": "pre" } },
        "competitions": [{ "id": id, "date": at, "competitors": [side(home, true), side(away, false)], "status": { "type": { "state": "pre" } } }],
    })).collect();
    json!({ "events": events }).to_string().into_bytes()
}

fn all() -> Wants { Wants { games: true, programmes: true, episodes: true } }

#[test]
fn a_teams_games_and_a_game_that_was_moved_are_in_the_plan() {
    let dir = folder("team");
    let at = |id: &str| save(&live(&dir).join(format!("nba-{id}.json")), &day(match id {
        "20261230" => &[("1", "2026-12-30T20:00Z", "13", "20"), ("2", "2026-12-30T21:00Z", "5", "6")],
        _ => &[("3", "2027-01-01T02:00Z", "7", "13")],
    }));
    at("20261230");
    at("20261231");
    let single = |id: &str| Reminder { id: id.into(), title: "As it was set".into(), at: NOW + 8 * HOUR, keys: vec![] };
    let plan = Plan { profile: "sam".into(), wants: all(), teams: vec!["nba:13".into()], reminders: vec![single("espn:nba:2"), single("espn:nba:1")], ..Default::default() };
    put(&dir, plan.clone(), NOW);
    let told: Vec<(String, i64)> = read(&dir).entries.iter().map(|e| (e.id.clone(), (e.at - NOW) / HOUR)).collect();
    // The second was moved an hour since it was asked for. The first is asked for twice, and told once.
    assert_eq!(told, [("game|espn:nba:1".to_string(), 8), ("game|espn:nba:2".to_string(), 9), ("game|espn:nba:3".to_string(), 38)]);
    assert_eq!(read(&dir).entries[1].open, "game/espn%3Anba%3A2");
    // Off for games: none, and nothing is asked of anyone.
    let off = Plan { wants: Wants { games: false, ..all() }, ..plan };
    assert!(feeds(&off, NOW).is_empty());
    put(&dir, off, NOW);
    assert!(read(&dir).entries.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn another_profile_leaves_nothing_of_the_last_ones() {
    let dir = folder("switch");
    let of = |profile: &str, id: &str| Plan { profile: profile.into(), wants: all(), reminders: vec![Reminder { id: id.into(), title: id.into(), at: NOW + HOUR, keys: vec![] }], ..Default::default() };
    put(&dir, of("sam", "bbc one|1798635600000"), NOW);
    assert_eq!((read(&dir).entries[0].kind.as_str(), read(&dir).entries[0].open.as_str()), ("programme", "channel//bbc%20one%7C1798635600000"));
    put(&dir, of("alex", "itv|1798635600000"), NOW);
    let now = read(&dir);
    assert_eq!((now.profile.as_str(), now.entries.len(), now.entries[0].title.as_str()), ("alex", 1, "itv|1798635600000"));
    assert!(!std::fs::read_to_string(file(&dir)).unwrap().contains("bbc"));
    // Past its time it's no more told.
    put(&dir, read(&dir), NOW + 2 * HOUR);
    assert!(read(&dir).entries.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn only_the_days_that_matter_are_asked_for() {
    let r = Reminder { id: "espn:afl:9".into(), title: String::new(), at: NOW + 6 * DAY, keys: vec![] };
    let plan = Plan { wants: all(), teams: vec!["nba:13".into()], reminders: vec![r, Reminder { id: "bbc|1".into(), at: NOW, ..Default::default() }], ..Default::default() };
    let names: Vec<String> = feeds(&plan, NOW).into_iter().map(|(_, f)| f.name).collect();
    assert_eq!(names, ["afl-20270104", "afl-20270105", "afl-20270106", "nba-20261229", "nba-20261230", "nba-20261231", "nba-20270101"]);
    assert_eq!((dated("f1-2026"), dated("nba-20261230"), sport_of("f1:2026:3:race"), sport_of("espn:nba:1")), (None, Some(NOW.div_euclid(DAY)), Some("f1"), Some("nba")));
}

#[test]
fn a_notice_keeps_its_plain_words_and_adds_a_key_for_readers() {
    let dir = folder("entry-key");
    let plan = Plan { profile: "sam".into(), wants: all(), reminders: vec![Reminder { id: "espn:nba:1".into(), title: "A v B".into(), at: NOW + HOUR, keys: vec![] }], ..Default::default() };
    put(&dir, plan, NOW);
    let raw: Value = serde_json::from_slice(&std::fs::read(file(&dir)).unwrap()).unwrap();
    let entry = &raw["entries"][0];
    let words = (entry["title"].as_str(), entry["text"].as_str(), entry["key"].as_str());
    assert_eq!(words, (Some("A v B"), Some("Starting now"), Some("core.notice.starting")), "old readers still find title and text");
    assert_eq!(entry["args"], json!({}));
    // A notices.json written before the key and args still reads, with them empty.
    let old = json!({ "id": "game|x", "kind": "game", "at": NOW, "until": NOW + HOUR, "title": "Old title", "text": "Old words", "open": "game/x" });
    let entry: Entry = serde_json::from_value(old).unwrap();
    assert_eq!((entry.title.as_str(), entry.text.as_str(), entry.key.as_str(), entry.args.is_empty()), ("Old title", "Old words", "", true));
    let _ = std::fs::remove_dir_all(dir);
}
