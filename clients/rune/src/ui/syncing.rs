//! What the app is doing in the background: a turning ring in the header while anything is, which opens a list of what, where it comes from and how far along it is; and Home's word for it while a device that just signed in gets its library.
use super::*;
use crate::{SyncJob, State};

/// A ring with a third of it bright, turning by itself.
pub(super) fn ring(size: f32) -> El {
    el().size(size, size)
        .child(icon(&icons::RING, size).absolute(0.0, 0.0).color(white(0.2)))
        .child(icon(&icons::RING_PART, size).absolute(0.0, 0.0).color(c(0xF4F1ED)).looping(rune::LoopSpec::rotation(0.9)))
}

/// The header's button, on every device: there while something goes on, while its list is open, and while a remote is on
/// it, which would lose its place.
pub(super) fn button(s: &State, size: f32) -> Option<El> {
    let busy = s.syncing.busy();
    if !busy && !s.syncing_open && !(on_tv() && s.last_focus_key.as_deref() == Some("nav-syncing")) { return None; }
    let face = if busy { ring(size * 0.46) } else { icon(&icons::CHECK, size * 0.42).color(c(0xF4F1ED)) };
    Some(crate::components::glass_circle_around(face.live_opacity(&s.desktop_header_opacity), "", size, true).label(if busy { crate::t!("Syncing") } else { crate::t!("Up to date") }).key("nav-syncing")
        .on_press(|s: &mut State, tx: &mut Tx| { s.syncing_open = !s.syncing_open; tx.instant(); }))
}

/// "from DESKTOP · 41 MB · 52% · 8s"
fn about(j: &SyncJob) -> String {
    let time = if j.seconds < 60 { crate::tf!("manage.timeSeconds", "seconds" => j.seconds) } else { crate::tf!("manage.timeMinutes", "minutes" => j.seconds / 60, "seconds" => j.seconds % 60) };
    let from = (!j.from.is_empty()).then(|| crate::tf!("manage.from", "from" => &j.from));
    from.into_iter().chain((!j.detail.is_empty()).then(|| j.detail.clone())).chain(j.progress.map(|p| format!("{:.0}%", p * 100.0))).chain([time]).collect::<Vec<_>>().join(" · ")
}

pub(super) fn panel(s: &State) -> El {
    let title = if s.syncing.busy() { crate::t!("Syncing") } else { crate::t!("Up to date") };
    let rows = s.syncing.jobs.iter().map(|j| {
        let bar = j.progress.map(|p| el().w_full().h(3.0).radius(1.5).clip_rounded(1.5).fill(white(0.16)).child(el().w(280.0 * p as f32).h(3.0).fill(white(0.85))));
        col().w_full().gap(5.0).child(label(j.title.clone(), 14.0, 600.0, c(INK)).wrap().min_w(0.0)).child(label(about(j), 12.0, 400.0, c(DIM)).wrap().min_w(0.0)).children(bar)
    });
    let rest = match (s.syncing.jobs.is_empty(), s.syncing.settling) {
        (true, true) => Some(if s.syncing.late { crate::t!("Getting what’s new since this device was last on.") } else { crate::t!("Putting your library together.") }),
        (true, false) => Some(crate::t!("This device has everything in your account.")),
        _ => None,
    };
    // A remote needs something in it to be on.
    let done = on_tv().then(|| el().key("syncing-close").h(36.0).radius(18.0).center().fill(white(0.12)).tv().autofocus().on_press(|s: &mut State, tx: &mut Tx| { s.syncing_open = false; tx.instant(); }).child(label(crate::t!("Close"), 13.0, 600.0, c(INK))));
    glass_menu(col().key("syncing-panel").anchored_fit("nav-syncing", Side::Bottom, Align::End, 10.0).anchored_margin(12.0).w(320.0).padding(20.0).gap(16.0).radius(18.0), 32.0, 0.55)
        .role("dialog").label(crate::t!("Syncing")).modal(true, |s: &mut State| s.syncing_open = false).on_background_press(|_: &mut State| {})
        .child(label(title, 16.0, 700.0, Color::WHITE)).children(rows).children(rest.map(|t| label(t, 13.0, 400.0, c(DIM)).wrap())).children(done)
}

/// On Home while this device gets its library.
pub(super) fn settling(s: &State) -> Option<El> {
    if !s.syncing.settling || s.syncing.late { return None; }
    let now = s.syncing.jobs.last().map_or(crate::t!("Your watchlist and what you’re watching are on their way.").to_string(), |j| crate::tf!("manage.settlingJob", "title" => &j.title, "about" => about(j)));
    Some(row().key("settling").gap(14.0).px(18.0).py(14.0).radius(16.0).items_center().fill(white(0.06)).child(ring(22.0))
        .child(col().shrink().min_w(0.0).gap(3.0).child(label(crate::t!("Setting up this device"), 14.5, 650.0, c(INK)).wrap().min_w(0.0)).child(label(now, 12.5, 400.0, c(DIM)).wrap().min_w(0.0))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Account, Syncing};
    use rune::{App, AppSpec};

    fn runtime(fill: impl FnOnce(&mut State)) -> rune::Runtime<State> {
        let size = (1440.0, 900.0);
        let app = App::new(AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.account = Some(Account { account: "signed_in".into(), ..Default::default() });
        fill(&mut s);
        let mut rt = rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        rt
    }

    /// The ring is there while something goes on, opens a list of it, and Home says a new device is being set up.
    #[test]
    fn a_new_device_says_what_it_is_getting() {
        let _locale = crate::i18n::lock_locale();
        let films = SyncJob { title: "Movies".into(), from: "DESKTOP".into(), detail: "41 MB".into(), progress: Some(0.52), seconds: 65 };
        assert_eq!(about(&films), "from DESKTOP · 41 MB · 52% · 1m 5s");
        let mut rt = runtime(|s| s.syncing = Syncing { jobs: vec![films], settling: true, ..Default::default() });
        assert!(rt.state.syncing.busy() && rt.presented("settling").is_some() && rt.presented("syncing-panel").is_none());
        let r = rt.presented("nav-syncing").unwrap().0;
        let (x, y) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("syncing-panel").is_some());
        rt.update(|s, tx| { (s.syncing, s.syncing_open) = (Default::default(), false); tx.instant(); });
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("syncing-panel").is_none() && rt.presented("settling").is_none());
    }

    /// Logging in to an account with nothing to watch from leads to the sources; one that has any goes straight in.
    #[test]
    fn a_new_account_is_asked_for_a_source() {
        let shows = |bare: Option<bool>, joined: bool| {
            let rt = runtime(|s| {
                s.account = Some(Account { account: "signed_in".into(), ..Default::default() });
                (s.just_joined, s.syncing.bare) = (joined, bare);
            });
            ["welcome-playlist", "welcome-skip", "welcome-signin"].map(|k| rt.presented(k).is_some())
        };
        assert_eq!(shows(Some(true), true), [true, true, false]);
        assert_eq!([shows(None, true), shows(Some(false), true), shows(Some(true), false)], [[false; 3]; 3]);
    }

    /// Premium's mark: from the start by what was last known, gone when signed out or ended.
    #[test]
    fn premium_shows_while_the_account_has_it() {
        let shows = |premium: bool, account: Option<&str>| runtime(|s| {
            s.prefs.premium = premium;
            s.account = account.map(|a| Account { account: a.into(), ..Default::default() });
        }).state.premium();
        assert_eq!([shows(true, None), shows(true, Some("signed_in")), shows(true, Some("standalone")), shows(false, Some("signed_in"))], [true, true, false, false]);
        let rt = runtime(|s| (s.prefs.premium, s.account_open) = (true, true));
        assert!(rt.presented("premium-pill").is_some());
    }

    /// Who watches here, in the account menu, and one of them being named.
    #[test]
    fn the_account_menu_has_the_profiles() {
        let of = |id: &str, name: &str, active: bool| crate::model::Profile { id: id.into(), name: name.into(), colour: 1, active, subtitles: None, language: "auto".into() };
        let mut rt = runtime(|s| { s.account_open = true; s.profiles = vec![of("main", "", false), of("ab", "Sam", true)]; });
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert!(["profile-0", "profile-1", "profile-edit-1", "profile-new", "account-page"].iter().all(|k| rt.presented(k).is_some()));
        // Where there is no sidebar, Settings is in it too.
        assert_eq!(rt.presented("account-settings").is_some(), !desktop_layout());
        rt.update(|s, _| s.profile_edit = Some(crate::ProfileEdit::new(s.profiles.get(1), 0)));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert!(["profile-name", "profile-colour-7", "profile-save", "profile-delete"].iter().all(|k| rt.presented(k).is_some()) && rt.presented("profile-new").is_none());
        // The first one can be named but not deleted.
        rt.update(|s, _| s.profile_edit = Some(crate::ProfileEdit::new(s.profiles.first(), 0)));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("profile-save").is_some() && rt.presented("profile-delete").is_none());
    }

    /// Someone signs in elsewhere: whoever is here gets three numbers, and any answer closes it. Never over a film.
    #[test]
    fn someone_signing_in_elsewhere_is_asked_about_here() {
        let ask = |until: f64| crate::Ask { code: "ABCD2345".into(), name: "Chrome on Windows".into(), choices: vec!["482913".into(), "105577".into(), "930264".into()], until };
        let later = crate::net::wall_ms() as f64 + 60_000.0;
        let mut rt = runtime(|_| {});
        rt.update(|s, tx| s.show_asks(vec![ask(later)], tx));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        // A stray OK mustn't pick a number.
        let mut on = None;
        rt.update(|_, tx| on = tx.focused().map(str::to_string));
        assert_eq!(on.as_deref(), Some("ask-no"));
        let card = rt.presented("ask-card").expect("it's asked").0;
        for n in 0..3 { let r = rt.presented(&format!("ask-{n}")).expect("a number").0; assert!(r[0] >= card[0] && r[0] + r[2] <= card[0] + card[2] && r[2] >= 80.0, "{r:?} in {card:?}"); }
        let r = rt.presented("ask-1").unwrap().0;
        rt.pointer_move(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0); rt.pointer_down(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0); rt.pointer_up(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert!(rt.state.asks.is_empty(), "answered");
        assert!(runtime(|s| s.ask_note = Some("Chrome on Windows is signed in".into())).presented("ask-done").is_some());
        assert!(runtime(|_| {}).presented("ask-card").is_none());
    }

    /// On a computer every full-window page has the strip that moves the window.
    #[test]
    fn a_page_without_the_sidebar_moves_the_window() {
        if !crate::ui::on_computer() { return; }
        let page = |fill: fn(&mut State)| runtime(fill).presented("drag").is_some_and(|r| r.0[3] > 20.0);
        assert!(page(|s| { s.prefs.welcomed = false; s.account = Some(Account { account: "standalone".into(), ..Default::default() }); s.playlists = Some(vec![]); }), "welcome");
        assert!(page(|s| s.show_sign_in = true), "sign in");
    }
}

#[cfg(test)]
mod i18n_tests {
    use super::*;
    use crate::ui::downloads::testkit;

    fn sync_view(s: &State, _: &mut rune::Cx<State>) -> El {
        el().w_full().h_full().fill(c(CANVAS))
            .child(col().w_full().padding(16.0).gap(12.0)
                .child(row().h(60.0).child(super::button(s, 44.0).unwrap_or_else(el)))
                .children(super::settling(s)))
            .child(super::panel(s))
    }

    /// The syncing panel and the settling banner use the chosen language, with named controls and no overflow.
    #[test]
    fn the_syncing_screens_follow_each_language_and_fit() {
        let from = ["from DESKTOP", "desde DESKTOP", "depuis DESKTOP", "von DESKTOP", "de DESKTOP"];
        testkit::each_locale(|pref| {
            let rt = testkit::view(|s| {
                s.syncing_open = true;
                s.syncing = crate::Syncing { jobs: vec![crate::SyncJob { title: "Movies".into(), from: "DESKTOP".into(), detail: "41 MB".into(), progress: Some(0.52), seconds: 65 }],
                    settling: true, late: false, bare: None };
            }, sync_view);
            assert_eq!(testkit::unnamed(&rt), Vec::<String>::new(), "{pref:?}: unnamed controls");
            assert_eq!(testkit::overflow(&rt), Vec::<String>::new(), "{pref:?}: overflow");
            let word = testkit::in_language(pref, &from);
            assert!(testkit::says(&rt, word), "{pref:?}: no {word:?}");
            assert!(testkit::says(&rt, testkit::in_language(pref, &["Syncing", "Sincronizando", "Synchronisation", "Wird synchronisiert", "Sincronizando"])), "{pref:?}: no title");
        });
    }
}
