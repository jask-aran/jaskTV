use super::*;
use rune::{App, AppSpec};

fn runtime(p: crate::prefs::Prefs) -> rune::Runtime<State> {
    let app = App::new(AppSpec::without_init("t", (900.0, 700.0), ui::view));
    let s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..p }, None, true, true);
    rune::Runtime::new(s, ui::view, (900.0, 700.0), rune::Env::new(true, 1.0))
}

fn game(id: &str) -> Reminder { Reminder { id: id.into(), title: "76ers at Lakers".into(), at: net::wall_ms() + 3_600_000, keys: vec![] } }

#[test]
fn reminders_from_before_show_until_core_has_them() {
    let mut rt = runtime(crate::prefs::Prefs { reminders: vec![game("espn:nba:1")], remind_teams: vec!["nba:13".into()], ..Default::default() });
    rt.update(|s, tx| {
        assert!(s.reminded("espn:nba:1") && s.asked.teams == ["nba:13"]);
        // Core's word is the last, unless something was pressed since it was asked.
        let change = s.asked.change;
        s.take_reminders(Asked { teams: vec!["afl:4".into()], ..Default::default() }, change, tx);
        assert!(!s.reminded("espn:nba:1") && s.asked.teams == ["afl:4"]);
        s.toggle_reminder(game("espn:nba:2"));
        s.toggle_team_reminder("afl:4".into());
        s.take_reminders(Asked::default(), change, tx);
        assert!(s.reminded("espn:nba:2") && s.asked.teams.is_empty(), "an answer from before the press changes nothing");
        s.toggle_reminder(game("espn:nba:2"));
        assert!(!s.reminded("espn:nba:2"));
    });
}

#[test]
fn another_profile_has_none_of_the_last_ones() {
    let mut rt = runtime(Default::default());
    rt.update(|s, tx| {
        let of = |on: &str| json!({ "profiles": [{ "id": "main", "name": "Jask", "active": on == "main" }, { "id": "sam", "name": "Sam", "active": on == "sam" }] });
        s.take_profiles(of("main"), tx);
        s.toggle_reminder(game("espn:nba:1"));
        let asked_as_main = s.asked.change;
        s.take_profiles(of("sam"), tx);
        assert!(!s.reminded("espn:nba:1"));
        // The answer to a question asked for the last one comes late.
        s.take_reminders(Asked { reminders: vec![game("espn:nba:1")], ..Default::default() }, asked_as_main, tx);
        assert!(!s.reminded("espn:nba:1"));
    });
}

#[test]
fn a_tapped_notification_opens_its_page_and_plays_nothing() {
    let mut rt = runtime(Default::default());
    rt.update(|s, tx| {
        assert!(!s.open_notice("https://jasktv.jask-aran.com/pair?c=1", tx));
        s.accept_open_url("jasktv://open/game/espn%3Anba%3A401", tx);
        assert!(s.dest == Dest::Live && s.live.on_page(&ui::live::View::Game("espn:nba:401".into())));
        s.accept_open_url("jasktv://open/channel/x%7C5/News%20on%20BBC%20One", tx);
        assert!(s.dest == Dest::Live && s.live.on_page(&ui::live::View::Tv) && s.play.is_none());
        s.accept_open_url("jasktv://open/show/1399/A%20Show", tx);
        let on = s.open.last().expect("its page");
        assert_eq!((on.card.tmdb, on.card.show, on.card.title.as_str()), (Some(1399), true, "A Show"));
        s.accept_open_url("jasktv://open/movie/27205/", tx);
        assert!(s.open.last().is_some_and(|o| !o.card.show && o.card.tmdb == Some(27205)));
        s.accept_open_url("jasktv://open/library", tx);
        assert!(s.dest == Dest::Library && s.open.is_empty() && s.play.is_none());
        s.accept_open_url("jasktv://open/downloads", tx);
        assert!(s.dest == Dest::Library && s.downloads_open && s.play.is_none());
        s.accept_open_url("jasktv://open/show/%zz", tx);
        assert!(s.open.is_empty());
    });
}

#[test]
fn a_phone_and_a_pc_have_a_notifications_page_and_the_bells_say_what_is_so() {
    let mut rt = runtime(Default::default());
    // Which layout it is, is known from the first picture on.
    rt.frame(0.0);
    rt.update(|s, tx| {
        assert_eq!(ui::settings::Page::has_notifications(), tells());
        assert_eq!(tells(), !ui::on_tv());
        if phone() {
            assert_eq!(told_where(s, false), "on this phone, even with jaskTV closed");
            s.set_notify(|n| n.games = false, tx);
            assert_eq!((told_where(s, false), told_where(s, true)), ("while jaskTV is open", "on this phone, even with jaskTV closed"));
        } else if tells() {
            assert_eq!(told_where(s, false), "here, even with jaskTV closed");
            s.account = Some(crate::Account { account: "signed_in".into(), ..Default::default() });
            assert_eq!(told_where(s, false), "here and on your phone, even with jaskTV closed");
            // Closed, it's over.
            s.prefs.stay = false;
            assert_eq!(told_where(s, false), "here while jaskTV is open, and on your phone");
            s.prefs.stay = true;
            s.set_notify(|n| n.programmes = false, tx);
            assert_eq!(told_where(s, true), "here while jaskTV is open, and on your phone");
        } else {
            assert_eq!(told_where(s, false), "while jaskTV is open", "without an account it goes nowhere else");
            s.account = Some(crate::Account { account: "signed_in".into(), ..Default::default() });
            assert_eq!(told_where(s, false), "here while jaskTV is open, and on your phone");
        }
    });
    assert!(!crate::prefs::Notify::default().episodes);
}
