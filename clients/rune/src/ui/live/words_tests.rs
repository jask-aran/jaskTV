//! Live TV's words, names and wrapping, in every language and at PC, phone and TV widths.

use super::*;
use crate::i18n::{install, lock_locale, LanguagePref};
use rune::{A11yAuditRule, App, AppSpec, Runtime};

struct English;
impl English {
    fn new() -> Self { install(LanguagePref::En); Self }
}
impl Drop for English {
    fn drop(&mut self) { install(LanguagePref::En); }
}

fn runtime_at(dest: Dest, view: View, (w, h): (f32, f32), fill: impl FnOnce(&mut State)) -> Runtime<State> {
    let app = App::new(AppSpec::without_init("t", (w, h), crate::ui::view));
    let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
    s.dest = dest;
    s.live.now = now();
    if dest == Dest::Live { fill(&mut s); }
    s.live.view = view;
    (s.live.sport_at, s.live.tv_at, s.live.browse_at, s.live.refresh) = (f64::MAX, f64::MAX, f64::MAX, f64::MAX);
    s.live.now_at = f64::MAX;
    s.asked.at = f64::MAX;
    s.server_due = f64::MAX;
    let mut rt = Runtime::new(s, crate::ui::view, (w, h), rune::Env::new(true, 1.0));
    for _ in 0..10 { rt.frame(1.0 / 60.0); }
    rt
}

fn runtime(view: View, size: (f32, f32), fill: impl FnOnce(&mut State)) -> Runtime<State> { runtime_at(Dest::Live, view, size, fill) }

fn unnamed(rt: &Runtime<State>) -> Vec<String> {
    rt.a11y_audit().into_iter().filter(|i| i.rule == A11yAuditRule::UnnamedControl).map(|i| format!("{:?} {}", i.key, i.detail)).collect()
}

fn named(rt: &Runtime<State>, key: &str) -> String {
    rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.label.clone().or(e.accessible_name.clone()).unwrap_or_default()).unwrap_or_default()
}

fn says(rt: &Runtime<State>, words: &str) -> bool {
    rt.elements().iter().any(|e| e.text.as_deref() == Some(words) || e.label.as_deref() == Some(words) || e.accessible_name.as_deref() == Some(words))
}

fn with_event(s: &mut State) {
    let g = &mut s.live;
    let side = |n: &str| Club { id: format!("nba:{n}"), name: n.into(), short: n.into(), score: Some("50".into()), ..Default::default() };
    g.sport = SportFeed {
        loaded: true, followed: vec!["nba".into()],
        sports: vec![SportInfo { key: "nba".into(), label: "NBA".into(), teams: true, ..Default::default() }],
        events: vec![Event {
            id: "a".into(), sport: "nba".into(), title: "One at Two".into(), start: g.now - 5 * MIN, days: 1, live: true,
            sides: vec![side("One"), side("Two")], ways: vec![Way { title: "Channel".into(), keys: vec!["p|1".into()], count: 1, ..Default::default() }],
            ..Default::default()
        }],
        ..Default::default()
    };
    g.details.insert("a".into(), (f64::MAX, None));
    g.tables.insert("nba".into(), (f64::MAX, None));
    g.months.insert(month_first(g.today(), 0), (f64::MAX, None));
}

fn with_tv(s: &mut State) {
    let g = &mut s.live;
    let card = Card { key: "GB:one".into(), name: "One".into(), keys: vec!["p|1".into()], on: vec![(g.now - 10 * MIN, g.now + 50 * MIN, "A programme".into())], ..Default::default() };
    g.tv = TvFeed { regions: vec!["GB".into()], mine: true, cards: vec![card], lead: vec![0], ..Default::default() };
    g.tv.loaded = true;
}

fn with_guide(s: &mut State) {
    let g = &mut s.live;
    let t = g.now;
    g.data.channels = vec![Channel { key: "p|1".into(), name: "One".into(), category: "News".into(), logo: None, favourite: false, schedule: Some(0), saved_order: None, group: Some(0), header: false }];
    g.data.schedules = vec![vec![(t - 10 * MIN, t + 20 * MIN, "A programme".into())]];
    g.data.groups = vec![("GB".into(), Genre::News)];
    g.data.from = t - HOUR;
    g.data.until = t + 6 * HOUR;
    g.origin = t - t.rem_euclid(30 * MIN);
    g.loaded = true;
    g.set_groups();
    g.filter();
}

fn with_browse(s: &mut State) {
    let g = &mut s.live;
    let mark = Mark { key: "GB:one".into(), name: "One".into(), logo: None };
    g.browse = Browse {
        region: "GB".into(), homes: 1, countries: vec![Country { code: "GB".into(), name: "United Kingdom".into() }],
        cards: vec![Listed { mark: mark.clone(), genre: "entertainment".into(), main: true, streams: 2, now: Some((g.now, g.now + 30 * MIN, "A programme".into())), ..Default::default() }],
        mine: vec![mark.clone()], ..Default::default()
    };
    g.browse.sort();
    g.browse.loaded = true;
    g.order = Some(vec![mark]);
}

fn with_choose(s: &mut State) {
    let g = &mut s.live;
    g.sport = SportFeed {
        loaded: true, followed: vec!["nba".into()],
        sports: vec![SportInfo { key: "nba".into(), label: "NBA".into(), teams: true, ..Default::default() }],
        countries: vec!["GB".into()], ..Default::default()
    };
    g.draft = Some(Draft { sports: vec!["nba".into()], teams: vec![], regions: vec![] });
    g.teams.insert("nba".into(), Some(vec![Club { id: "nba:1".into(), name: "One".into(), short: "One".into(), ..Default::default() }]));
}

#[test]
fn live_pages_are_translated_and_named_in_every_language() {
    let _locale = lock_locale();
    let _rune = rune::labels::test_lock();
    let _restore = English::new();
    let cases = [
        (LanguagePref::En, "en", "Everything", "Done"),
        (LanguagePref::Es, "es", "Todo", "Listo"),
        (LanguagePref::Fr, "fr", "Tout", "Terminé"),
        (LanguagePref::De, "de", "Alles", "Fertig"),
        (LanguagePref::PtBr, "pt-BR", "Tudo", "Concluir"),
    ];
    let sizes = [(1440.0, 900.0), (412.0, 900.0), (960.0, 540.0)];
    for (pref, tag, everything, done) in cases {
        install(pref);
        assert_eq!(crate::i18n::tag(), tag);
        assert_eq!(crate::t!("Everything"), everything, "the catalogue is live in {tag}");
        for size in sizes {
            // Chrome outside Live TV is other jobs': only what Live TV adds is checked here.
            let base = unnamed(&runtime_at(Dest::Home, View::Sport, size, |_| {}));
            let fresh = |rt: &Runtime<State>| unnamed(rt).into_iter().filter(|i| !base.contains(i)).collect::<Vec<_>>();
            let rt = runtime(View::Sport, size, |s| with_event(s));
            assert!(fresh(&rt).is_empty(), "{tag} Sport at {size:?}: {:?}", fresh(&rt));
            assert_eq!(named(&rt, "sport-span-Season"), crate::t!("Season"), "{tag} Sport at {size:?}");
            assert!(says(&rt, crate::t!("On now")), "{tag} Sport at {size:?}: the on-now heading");

            let rt = runtime(View::Game("a".into()), size, |s| with_event(s));
            assert!(fresh(&rt).is_empty(), "{tag} Game at {size:?}: {:?}", fresh(&rt));
            assert!(says(&rt, "One at Two"), "{tag} Game at {size:?}: a title is never translated");

            let rt = runtime(View::Tv, size, |s| with_tv(s));
            assert!(fresh(&rt).is_empty(), "{tag} TV at {size:?}: {:?}", fresh(&rt));
            assert_eq!(named(&rt, "tv-kind-0"), everything, "{tag} TV at {size:?}");

            let rt = runtime(View::Guide, size, |s| with_guide(s));
            assert!(fresh(&rt).is_empty(), "{tag} Guide at {size:?}: {:?}", fresh(&rt));
            assert_eq!(named(&rt, "guide-group"), crate::t!("All channels"), "{tag} Guide at {size:?}");

            let rt = runtime(View::Channels, size, |s| with_browse(s));
            assert!(fresh(&rt).is_empty(), "{tag} Channels at {size:?}: {:?}", fresh(&rt));
            assert_eq!(named(&rt, "kind-all"), everything, "{tag} Channels at {size:?}");

            let rt = runtime(View::Picker, size, |s| with_browse(s));
            assert!(fresh(&rt).is_empty(), "{tag} Picker at {size:?}: {:?}", fresh(&rt));
            assert_eq!(named(&rt, "picker-done"), done, "{tag} Picker at {size:?}");

            let rt = runtime(View::Choose, size, |s| with_choose(s));
            assert!(fresh(&rt).is_empty(), "{tag} Choose at {size:?}: {:?}", fresh(&rt));
            assert_eq!(named(&rt, "choose-done"), done, "{tag} Choose at {size:?}");
        }
    }
}

#[test]
fn long_team_and_programme_labels_wrap_instead_of_clipping() {
    let _locale = lock_locale();
    let _rune = rune::labels::test_lock();
    let _restore = English::new();
    install(LanguagePref::De);
    let programme = "Ein sehr langes Programm, das den ganzen Abend über läuft und nicht abgeschnitten werden darf";
    let rt = runtime(View::Tv, (960.0, 540.0), |s| {
        with_tv(s);
        if let Some(card) = s.live.tv.cards.first_mut() { card.on = vec![(s.live.now - 10 * MIN, s.live.now + 50 * MIN, programme.into())]; }
    });
    let title = rt.elements().into_iter().find(|e| e.text.as_deref() == Some(programme)).expect("the long programme title is drawn");
    assert!(!title.truncate && !title.text_cut, "a long programme title wraps instead of truncating: {title:?}");
    assert!(title.rect[0] >= 0.0 && title.rect[0] + title.rect[2] <= 960.0 + 1.0, "the title stays on screen: {:?}", title.rect);

    let home = "Ein außergewöhnlich langer Mannschaftsname aus der Heimat";
    let away = "Ein ebenso langer Mannschaftsname aus der Ferne";
    let out = runtime(View::Sport, (412.0, 900.0), |s| {
        with_event(s);
        let e = &mut s.live.sport.events[0];
        e.live = false;
        e.start = s.live.now + DAY;
        e.sides = vec![
            Club { id: "nba:1".into(), name: home.into(), short: home.into(), ..Default::default() },
            Club { id: "nba:2".into(), name: away.into(), short: away.into(), ..Default::default() },
        ];
    });
    let team = out.elements().into_iter().find(|e| e.text.as_deref() == Some(home)).expect("the long team name is drawn");
    assert!(!team.truncate && !team.text_cut, "a long team name wraps instead of truncating: {team:?}");
    assert!(team.rect[0] >= 0.0 && team.rect[0] + team.rect[2] <= 412.0 + 1.0, "the team stays on screen: {:?}", team.rect);
}

fn unlabelled_sport_button(_: &State, _: &mut rune::Cx<State>) -> El {
    super::parts::quiet_pick("sport-unlabelled".into(), false, 36.0, 0.0, vec![rune::icon(&crate::icons::PLUS, 18.0).color(rune::Color::WHITE)])
        .on_press(|_: &mut State| {})
}

#[test]
fn an_unlabelled_icon_only_sport_button_is_caught() {
    let size = (400.0, 120.0);
    let app = App::new(AppSpec::without_init("t", size, unlabelled_sport_button));
    let s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
    let mut rt = Runtime::new(s, unlabelled_sport_button, size, rune::Env::new(true, 1.0));
    for _ in 0..5 { rt.frame(1.0 / 60.0); }
    let bad: Vec<_> = rt.a11y_audit().into_iter().filter(|i| i.rule == A11yAuditRule::UnnamedControl && i.key.as_deref() == Some("sport-unlabelled")).collect();
    assert!(!bad.is_empty(), "an icon-only sport button with no name is an UnnamedControl");
}

/// Rune's busy label keeps meta's words, and a stream checked as working says so under its own key.
#[test]
fn the_stream_verdict_leaves_runes_working_label_to_meta() {
    let _locale = lock_locale();
    let _rune = rune::labels::test_lock();
    let _restore = English::new();
    let cases = [
        (LanguagePref::En, "Working", "Working"),
        (LanguagePref::Es, "Trabajando", "Funciona"),
        (LanguagePref::Fr, "En cours", "Fonctionne"),
        (LanguagePref::De, "Arbeitet", "Funktioniert"),
        (LanguagePref::PtBr, "Trabalhando", "Funcionando"),
    ];
    for (pref, busy, verdict) in cases {
        install(pref);
        assert_eq!(rune::labels::label(rune::Label::Working), busy, "{pref:?}: Rune's busy label is meta's");
        assert_eq!(crate::i18n::rune_label(rune::Label::Working).as_deref(), Some(busy), "{pref:?}: the app names Rune's busy label from meta");
        let working = Way { title: "Channel".into(), keys: vec!["p|1".into()], count: 1, checked: Some(true), ..Default::default() };
        assert_eq!(sport::way_note(&working).as_deref(), Some(verdict), "{pref:?}: a checked stream says it works");
    }
}

/// Reordering channels in Live TV doesn't rename Rune's own Move Up and Move Down labels.
#[test]
fn the_channel_order_controls_leave_runes_move_labels_to_meta() {
    let _locale = lock_locale();
    let _rune = rune::labels::test_lock();
    let _restore = English::new();
    let cases = [
        (LanguagePref::En, "Move up", "Move down"),
        (LanguagePref::Es, "Subir", "Bajar"),
        (LanguagePref::Fr, "Monter", "Descendre"),
        (LanguagePref::De, "Nach oben", "Nach unten"),
        (LanguagePref::PtBr, "Mover para cima", "Mover para baixo"),
    ];
    for (pref, up, down) in cases {
        install(pref);
        assert_eq!(rune::labels::label(rune::Label::MoveUp), up, "{pref:?}: Rune's move-up label is meta's");
        assert_eq!(rune::labels::label(rune::Label::MoveDown), down, "{pref:?}: Rune's move-down label is meta's");
    }
}
