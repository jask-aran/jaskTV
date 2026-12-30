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
        assert!(!s.open_notice("https://zedtv.jask-aran.com/pair?c=1", tx));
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
            assert_eq!(told_where(s, false), "on this phone, even with zedTV closed");
            s.set_notify(|n| n.games = false, tx);
            assert_eq!((told_where(s, false), told_where(s, true)), ("while zedTV is open", "on this phone, even with zedTV closed"));
        } else if tells() {
            assert_eq!(told_where(s, false), "here, even with zedTV closed");
            s.account = Some(crate::Account { account: "signed_in".into(), ..Default::default() });
            assert_eq!(told_where(s, false), "here and on your phone, even with zedTV closed");
            // Closed, it's over.
            s.prefs.stay = false;
            assert_eq!(told_where(s, false), "here while zedTV is open, and on your phone");
            s.prefs.stay = true;
            s.set_notify(|n| n.programmes = false, tx);
            assert_eq!(told_where(s, true), "here while zedTV is open, and on your phone");
        } else {
            assert_eq!(told_where(s, false), "while zedTV is open", "without an account it goes nowhere else");
            s.account = Some(crate::Account { account: "signed_in".into(), ..Default::default() });
            assert_eq!(told_where(s, false), "here while zedTV is open, and on your phone");
        }
    });
    assert!(!crate::prefs::Notify::default().episodes);
}

// Android's own files can't run here; these keep the recording service's wake contract from drifting back.
const RECORD_SERVICE: &str = include_str!("../android/src/RecordService.kt");

fn between<'a>(text: &'a str, from: &str, to: &str) -> &'a str {
    let start = text.find(from).unwrap_or_else(|| panic!("missing {from}"));
    let rest = &text[start + from.len()..];
    let end = rest.find(to).unwrap_or_else(|| panic!("missing {to}"));
    &rest[..end]
}

#[test]
fn a_recording_runs_each_job_on_its_own_thread_and_never_twice() {
    assert!(!RECORD_SERVICE.contains("waiting.add") && !RECORD_SERVICE.contains("ArrayDeque<Task>"));
    assert!(RECORD_SERVICE.contains("private val going = HashMap<String, Thread>()"));
    let start = between(RECORD_SERVICE, "override fun onStartCommand", "// specialUse");
    assert!(start.contains("if (!going.containsKey(task.id)) begin(task)"), "the same job runs once");
    let begin = between(RECORD_SERVICE, "private fun begin(task: Task)", "private fun later");
    assert!(begin.contains("going[task.id] = thread") && begin.contains("thread.start()"), "a job has its own thread");
    assert!(begin.contains("going.remove(task.id)") && begin.contains("if (going.isEmpty()) stop(s)"), "only the last job ends the service");
}

#[test]
fn a_restarted_recording_service_picks_up_every_job_it_had_running() {
    assert!(RECORD_SERVICE.contains("private const val ACTIVE"));
    let mark = between(RECORD_SERVICE, "private fun mark(task: Task)", "private fun show");
    assert!(mark.contains("putString(activeKey(task.id, task.at, task.end), task.title)"), "an accepted job is marked active with the foreground mark");
    let start = between(RECORD_SERVICE, "override fun onStartCommand", "// specialUse");
    let marked = start.find("mark(task)").expect("the redelivered job is marked");
    let restored = start.find("restore()").expect("the other active jobs are restored");
    assert!(marked < restored, "restore runs once the service is in the foreground");
    let restore = between(RECORD_SERVICE, "private fun restore()", "companion object");
    assert!(restore.contains("key.startsWith(ACTIVE)") && restore.contains("activeTask(key,"), "it reads every active job");
    assert!(restore.contains("task.end <= now"), "a finished job is not started again");
    assert!(restore.contains("!going.containsKey(task.id)") && restore.contains("begin(task)"), "a live job without its thread is started");
    assert!(restore.contains("edit.remove(key)"), "stale active marks are cleared");
    let begin = between(RECORD_SERVICE, "private fun begin(task: Task)", "private fun later");
    assert!(begin.contains("kept(app).edit().remove(activeKey(task.id, task.at, task.end))"), "an active mark is cleared when its thread returns");
    let forget = between(RECORD_SERVICE, "fun forget(context: Context)", "class RecordReceiver");
    assert!(forget.contains("key.startsWith(ACTIVE)"), "a restart or update forgets stale active marks");
}

#[test]
fn a_job_is_marked_only_in_the_foreground_and_its_failure_retries() {
    let wake = between(RECORD_SERVICE, "fun wake(context: Context)", "/** A restart");
    assert!(!wake.contains("putLong(firedKey"), "wake() must not mark a job before the service is up");
    assert!(wake.contains("retryLater(app, next)") && wake.contains("if (!started) arm(app)"));
    let start = between(RECORD_SERVICE, "override fun onStartCommand", "// specialUse");
    let shown = start.find("val shows = show").unwrap();
    let refused = start.find("return START_NOT_STICKY").unwrap();
    let marked = start.find("mark(task)").unwrap();
    assert!(shown < refused && refused < marked, "the mark waits for the foreground");
    assert!(start.contains("START_REDELIVER_INTENT"), "a killed process gets its job back");
    let retry = between(RECORD_SERVICE, "private fun retryLater(context: Context, id: String", "private fun retryLater(context: Context, j: PlanJob)");
    assert!(retry.contains(".remove(firedKey(id, at, end))") && retry.contains(".putLong(retryKey(id, at, end), System.currentTimeMillis() + RETRY_AFTER)"));
    let begin = between(RECORD_SERVICE, "private fun begin(task: Task)", "private fun later");
    assert!(begin.contains("if (!ok) retryLater(app, task)"), "a core that couldn't start is tried again");
    let arm = between(RECORD_SERVICE, "fun arm(context: Context)", "fun wake(context: Context)");
    assert!(arm.contains("prefs.getLong(retryKey(j), 0L)"), "arm() schedules a job at its retry time");
    assert!(wake.contains("prefs.getLong(retryKey(it), 0L) <= now"), "wake() waits for the retry time before starting it");
}

#[test]
fn a_recording_loads_the_library_without_the_multicast_lock() {
    let begin = between(RECORD_SERVICE, "private fun begin(task: Task)", "private fun later");
    let env = begin.find("Os.setenv(\"JASKTV_JOB\", \"1\", false)").expect("the job flag before the library loads");
    let load = begin.find("System.loadLibrary(\"jasktv_rune\")").expect("the library");
    let call = begin.find("recordWake(").expect("the wake call");
    assert!(env < load && load < call, "JASKTV_JOB is set before loadLibrary");
}
