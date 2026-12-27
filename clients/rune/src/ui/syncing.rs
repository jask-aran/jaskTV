//! What the app is doing in the background: a turning ring in the header while anything is, which opens a list of what,
//! where it comes from and how far along it is; and Home's word for it while a device that just signed in gets its library.
use super::*;
use crate::{SyncJob, State};

/// A ring with a third of it bright, turning by itself.
fn ring(size: f32) -> El {
    el().size(size, size)
        .child(icon(&icons::RING, size).absolute(0.0, 0.0).color(white(0.2)))
        .child(icon(&icons::RING_PART, size).absolute(0.0, 0.0).color(c(0xF4F1ED)).looping(rune::LoopSpec::rotation(0.9)))
}

/// Shown while something goes on, and while its list is open: that would lose what it hangs from.
pub(super) fn button(s: &State, size: f32) -> Option<El> {
    let busy = s.syncing.busy();
    if !busy && !s.syncing_open { return None; }
    let face = if busy { ring(size * 0.46) } else { icon(&icons::CHECK, size * 0.42).color(c(0xF4F1ED)) };
    Some(glass_circle_holding(face, if busy { "Syncing" } else { "Up to date" }, size).key("nav-syncing")
        .focusable(true).press_on_return().on_press(|s: &mut State, tx: &mut Tx| { s.syncing_open = !s.syncing_open; tx.instant(); }))
}

/// "from DESKTOP · 41 MB · 52% · 8s"
fn about(j: &SyncJob) -> String {
    let time = if j.seconds < 60 { format!("{}s", j.seconds) } else { format!("{}m {}s", j.seconds / 60, j.seconds % 60) };
    let from = (!j.from.is_empty()).then(|| format!("from {}", j.from));
    from.into_iter().chain((!j.detail.is_empty()).then(|| j.detail.clone())).chain(j.progress.map(|p| format!("{:.0}%", p * 100.0))).chain([time]).collect::<Vec<_>>().join(" · ")
}

pub(super) fn panel(s: &State) -> El {
    let title = if s.syncing.busy() { "Syncing" } else { "Up to date" };
    let rows = s.syncing.jobs.iter().map(|j| {
        let bar = j.progress.map(|p| el().w_full().h(3.0).radius(1.5).clip_rounded(1.5).fill(white(0.16)).child(el().w(280.0 * p as f32).h(3.0).fill(white(0.85))));
        col().w_full().gap(5.0).child(label(j.title.clone(), 14.0, 600.0, c(INK)).truncate()).child(label(about(j), 12.0, 400.0, c(DIM)).truncate()).children(bar)
    });
    let rest = match (s.syncing.jobs.is_empty(), s.syncing.settling) {
        (true, true) => Some("Putting your library together."),
        (true, false) => Some("This device has everything in your account."),
        _ => None,
    };
    glass_menu(col().key("syncing-panel").anchored_fit("nav-syncing", Side::Bottom, Align::End, 10.0).anchored_margin(12.0).w(320.0).padding(20.0).gap(16.0).radius(18.0), 32.0, 0.55)
        .role("dialog").label("Syncing").modal(true, |s: &mut State| s.syncing_open = false).on_background_press(|_: &mut State| {})
        .child(label(title, 16.0, 700.0, Color::WHITE)).children(rows).children(rest.map(|t| label(t, 13.0, 400.0, c(DIM)).wrap()))
}

/// On Home while this device gets its library.
pub(super) fn settling(s: &State) -> Option<El> {
    if !s.syncing.settling { return None; }
    let now = s.syncing.jobs.last().map_or("Your watchlist and what you’re watching are on their way.".to_string(), |j| format!("{}, {}", j.title, about(j)));
    Some(row().key("settling").gap(14.0).px(18.0).py(14.0).radius(16.0).items_center().fill(white(0.06)).child(ring(22.0))
        .child(col().shrink().min_w(0.0).gap(3.0).child(label("Setting up this device", 14.5, 650.0, c(INK))).child(label(now, 12.5, 400.0, c(DIM)).wrap())))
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
        let films = SyncJob { title: "Films".into(), from: "DESKTOP".into(), detail: "41 MB".into(), progress: Some(0.52), seconds: 65 };
        assert_eq!(about(&films), "from DESKTOP · 41 MB · 52% · 1m 5s");
        let mut rt = runtime(|s| s.syncing = Syncing { jobs: vec![films], settling: true });
        assert!(rt.presented("nav-syncing").is_some() && rt.presented("settling").is_some() && rt.presented("syncing-panel").is_none());
        let r = rt.presented("nav-syncing").unwrap().0;
        let (x, y) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("syncing-panel").is_some());
        rt.update(|s, tx| { (s.syncing, s.syncing_open) = (Default::default(), false); tx.instant(); });
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("nav-syncing").is_none() && rt.presented("settling").is_none());
    }

    /// Every full-window page has the strip that moves the window.
    #[test]
    fn a_page_without_the_sidebar_moves_the_window() {
        let page = |fill: fn(&mut State)| runtime(fill).presented("drag").is_some_and(|r| r.0[3] > 20.0);
        assert!(page(|s| { s.prefs.welcomed = false; s.account = Some(Account { account: "standalone".into(), ..Default::default() }); s.playlists = Some(vec![]); }), "welcome");
        assert!(page(|s| s.show_sign_in = true), "sign in");
        assert!(page(|s| s.recovery = Some("AAAA-BBBB".into())), "recovery code");
    }
}
