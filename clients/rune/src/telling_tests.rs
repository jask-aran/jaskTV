//! Who is told, when, and once only. The tests' own clock is UTC (`ui::live` `local` on Linux).
use super::*;
use crate::prefs::Reminder;
use rune::{App, AppSpec};

/// 2026-12-30, noon.
const NOON: i64 = 1_798_632_000_000;
const HERE: Here = Here { front: false, quiet: false };

fn game(id: &str, at: i64) -> Entry {
    Entry { id: format!("game|{id}"), kind: "game".into(), at, day: None, until: at + 2 * HOUR, title: "76ers at Lakers".into(), text: "Starting now".into(), open: format!("game/{id}"), ..Default::default() }
}
fn episode(n: i64, at: i64) -> Entry {
    Entry { id: format!("episode|{n}|1|2"), kind: "episode".into(), at, day: None, until: at + 2 * DAY, title: format!("Show {n}"), text: "S1 E2 is out".into(), open: format!("show/{n}/Show"), ..Default::default() }
}
fn plan(profile: &str, entries: Vec<Entry>) -> Plan { Plan { profile: profile.into(), entries, ..Default::default() } }
fn telling(entries: Vec<Entry>) -> Telling { let mut t = Telling::default(); t.take(plan("main", entries)); t }
fn ids(says: &[Say]) -> Vec<&str> { says.iter().map(|s| s.id.as_str()).collect() }

#[test]
fn a_start_is_told_when_it_starts_and_once() {
    let mut t = telling(vec![game("a", NOON)]);
    assert_eq!(t.due(NOON - MIN, HERE), (vec![], NOON));
    let (says, next) = t.due(NOON + 5, HERE);
    assert_eq!((says[0].title.as_str(), says[0].text.as_str(), says[0].open.as_str(), says[0].start), ("76ers at Lakers", "Starting now", "game/a", true));
    assert_eq!((says.len(), next), (1, i64::MAX));
    assert!(t.due(NOON + MIN, HERE).0.is_empty());
    // Core writes the same plan again.
    t.take(plan("main", vec![game("a", NOON)]));
    assert!(t.due(NOON + MIN, HERE).0.is_empty());
    // Put off by an hour after it was told.
    t.take(plan("main", vec![game("a", NOON + HOUR)]));
    assert_eq!(t.due(NOON + HOUR, HERE).0.len(), 1);
}

#[test]
fn a_pc_that_slept_through_the_start_says_when_it_was_and_nothing_once_its_over() {
    let mut t = telling(vec![game("a", NOON)]);
    assert_eq!(t.due(NOON + 20 * MIN, HERE).0[0].text, "Started at 12:00 pm");
    let mut t = telling(vec![game("a", NOON)]);
    assert!(t.due(NOON + 3 * HOUR, HERE).0.is_empty());
}

#[test]
fn what_was_told_is_known_after_a_new_start() {
    let dir = std::env::temp_dir().join(format!("jasktv-telling-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("telling.json");
    let start = || { let mut t = Telling::default(); t.load(file.clone(), || "secret".into()); t };
    let mut t = start();
    t.take(plan("main", vec![game("a", NOON)]));
    assert_eq!(t.due(NOON, HERE).0.len(), 1);
    // Ended over a film: it waits, over a new start too.
    t.saved("d1", "Dune", true);
    assert!(t.due(NOON, Here { quiet: true, ..HERE }).0.is_empty());
    let mut t = start();
    assert_eq!(t.key(), "secret");
    assert!(!t.take(plan("main", vec![game("a", NOON)])), "the same person");
    assert_eq!(ids(&t.due(NOON + MIN, HERE).0), ["saved|d1"]);
    assert!(start().due(NOON + MIN, HERE).0.is_empty());
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn the_window_and_windows_never_both_tell() {
    // In front: the window's banner has a minute.
    let front = Here { front: true, quiet: false };
    let mut t = telling(vec![game("a", NOON)]);
    t.front = true;
    let (says, next) = t.due(NOON, front);
    assert!(says.is_empty() && next <= NOON + 10_000);
    assert!(t.window_tells("a", NOON, NOON + 10_000));
    assert!(t.due(NOON + 2 * MIN, front).0.is_empty() && t.due(NOON + 2 * MIN, HERE).0.is_empty());
    // The window never got to it.
    let mut t = telling(vec![game("a", NOON)]);
    t.front = true;
    assert_eq!(t.due(NOON + MIN, front).0.len(), 1);
    assert!(!t.window_tells("a", NOON, NOON + MIN));
    // Behind others: Windows'. The window tells only what isn't in the plan, as with the switch off.
    let mut t = telling(vec![game("a", NOON)]);
    assert!(!t.window_tells("a", NOON, NOON) && t.window_tells("b", NOON, NOON));
    assert_eq!(t.due(NOON, HERE).0.len(), 1);
    // Windows shows none: back to the window.
    t.refused("game|a");
    assert!(t.window_tells("a", NOON, NOON + MIN) && !t.window_tells("a", NOON, NOON + MIN));
}

#[test]
fn a_programme_is_the_same_one_in_the_plan_and_in_the_window() {
    let mut t = telling(vec![Entry { id: "programme|x|5|100".into(), kind: "programme".into(), at: NOON, until: NOON + HOUR, ..Default::default() }]);
    assert!(!t.window_tells("x|5|100", NOON, NOON));
    assert_eq!(ids(&t.due(NOON, HERE).0), ["programme|x|5|100"]);
}

#[test]
fn only_a_reminder_comes_up_over_a_film_in_full_screen() {
    let film = Here { front: false, quiet: true };
    let mut t = telling(vec![game("a", NOON), episode(1, NOON)]);
    t.saved("d1", "Dune", true);
    let (says, next) = t.due(NOON, film);
    assert_eq!((ids(&says), next), (vec!["game|a"], NOON + LATER));
    // The film is over.
    let (says, next) = t.due(NOON + HOUR, HERE);
    assert_eq!((ids(&says), next), (vec!["episode|1|1|2", "saved|d1"], i64::MAX));
}

#[test]
fn another_profile_is_told_nothing_of_the_last_ones() {
    let mut t = telling(vec![game("a", NOON)]);
    t.saved("d1", "Dune", true);
    t.forget();
    assert_eq!(t.due(NOON, HERE), (vec![], i64::MAX));
    assert!(t.take(plan("sam", vec![game("b", NOON)])), "what is up is taken back");
    assert_eq!(ids(&t.due(NOON, HERE).0), ["game|b"]);
    // Back again: theirs are told, and none twice.
    assert!(t.take(plan("main", vec![game("a", NOON), game("b", NOON)])));
    assert_eq!(ids(&t.due(NOON, HERE).0), ["game|a", "game|b"], "each has asked for it");
    t.take(plan("sam", vec![game("b", NOON)]));
    assert!(t.due(NOON, HERE).0.is_empty());
}

#[test]
fn episodes_come_in_the_evening_of_their_day_never_at_night_and_together() {
    let day = |d: &str, at: i64| when(&Entry { day: Some(d.into()), ..episode(1, at) });
    let midnight = NOON - 12 * HOUR;
    assert_eq!(day("2026-12-30", NOON), midnight + 18 * HOUR);
    // An American evening is the next morning here.
    assert_eq!(day("2026-12-30", midnight + 26 * HOUR), midnight + 32 * HOUR);
    assert_eq!(when(&episode(1, midnight + 23 * HOUR)), midnight + 32 * HOUR);
    assert_eq!(when(&game("a", midnight + 3 * HOUR)), midnight + 3 * HOUR, "a game was asked for");
    let mut t = telling(vec![episode(1, NOON), episode(2, NOON)]);
    let (says, _) = t.due(NOON, HERE);
    assert_eq!((says.len(), says[0].title.as_str(), says[0].text.as_str(), says[0].open.as_str()), (1, "2 new episodes", "Show 1, Show 2", "home"));
}

#[test]
fn a_download_opens_the_downloads_and_says_how_it_went() {
    let mut t = telling(vec![]);
    t.saved("d1", "Dune", true);
    t.saved("d2", "Arrival", false);
    let (says, _) = t.due(NOON, HERE);
    assert_eq!(says.iter().map(|s| (s.title.as_str(), s.text.as_str(), s.open.as_str())).collect::<Vec<_>>(), [("Dune", "Downloaded", "downloads"), ("Arrival", "Couldn’t be downloaded", "downloads")]);
    // The window shows it itself.
    t.front = true;
    t.saved("d3", "Heat", true);
    assert!(t.due(NOON, HERE).0.is_empty());
}

#[test]
fn the_banner_waits_for_windows_when_the_window_is_behind_others() {
    let app = App::new(AppSpec::without_init("t", (900.0, 700.0), crate::ui::view));
    let s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
    let mut rt = rune::Runtime::new(s, crate::ui::view, (900.0, 700.0), rune::Env::new(true, 1.0));
    rt.update(|s, tx| {
        let now = crate::net::wall_ms();
        s.asked = crate::notices::Asked { reminders: vec![Reminder { id: "a".into(), title: "76ers at Lakers".into(), at: now - 1000, keys: vec![] }], at: s.clock + 999.0, ..Default::default() };
        s.telling.take(plan("main", vec![game("a", now - 1000)]));
        assert!(!s.poll_reminders(tx));
        assert_eq!(s.tell(now, false).0.len(), 1);
        // Windows refused it, so the window says it after all, once.
        s.not_shown("game|a");
        assert!(s.poll_reminders(tx));
        assert!(!s.poll_reminders(tx) && s.tell(now, false).0.is_empty());
    });
}
