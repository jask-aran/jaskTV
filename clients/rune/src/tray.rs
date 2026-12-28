//! Windows: jaskTV goes on running when its window is closed, with its icon by the clock, so the TV and phone can still get
//! their lists from this PC and be let in by it. It can start with Windows too, without a window. Both are choices in
//! Settings → Home server. While it's only in the tray there is no interface: no window, no graphics device, and nothing
//! the pages had loaded. What runs is core, and the next window starts as the first one did.
use crate::State;
use rune::{App, AppHandle, LoginItemOptions, LoginItemStatus, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec, Tx};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

const ID: &str = "app.jasktv.desktop";
/// What Windows starts it with.
const QUIET: &str = "--tray";
static TRAY: Mutex<Option<Tray>> = Mutex::new(None);

static ASLEEP: AtomicBool = AtomicBool::new(false);

/// Only in the tray: there's no window, and nothing is kept for one.
pub fn asleep() -> bool { ASLEEP.load(Ordering::SeqCst) }

fn sleep(on: bool) {
    ASLEEP.store(on, Ordering::SeqCst);
    jasktv_core::set_window(!on);
}

/// A copy started to look at something (every such start has a JASKTV_ variable) or one of the measuring builds: it isn't
/// the app that lives here, so it leaves that one alone and ends with its window.
fn visiting() -> bool {
    static IS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *IS.get_or_init(|| {
        let name = std::env::current_exe().ok().and_then(|p| p.file_stem().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
        name.ends_with("-tooling") || name.ends_with("-profile") || std::env::vars_os().any(|(k, _)| k.to_string_lossy().starts_with("JASKTV_"))
    })
}

/// False when jaskTV is running already: that one shows its window, and this start is over.
pub fn first() -> bool { visiting() || rune::single_instance(ID) }

pub fn attach(app: App<State>) -> App<State> {
    if visiting() { return app; }
    let _ = rune_notify::register(&rune_notify::Identity::new(ID, "jaskTV"));
    let (opener, clicked) = (app.handle(), app.handle());
    rune_notify::on_click(move |_| open(&clicked));
    // On the interface's thread, which the icon belongs to, once the state is there.
    app.handle().update(|s: &mut State, _| { show(&s.handle, s.prefs.stay); start_with_windows(s.prefs.with_windows, false); });
    let app = app.keep_running().release_gpu_when_closed().on_close(closed)
        .on_open_args(move |_, launch, _| if !launch.args.iter().any(|a| a == QUIET) { open(&opener) });
    if std::env::args().any(|a| a == QUIET) {
        sleep(true);
        // Its core is what it runs for, and mustn't wait for a window.
        crate::net::start();
        app.windowless()
    } else { app }
}

fn closed(s: &mut State, tx: &mut Tx) {
    if s.play.is_some() { s.stop(tx); }
    crate::smtc::window_gone();
    if !s.prefs.stay { return tx.quit(); }
    s.flush_volume();
    crate::film::keep_all();
    jasktv_core::set_presence(serde_json::Value::Null);
    // Everything the pages had goes with the window.
    let prefs = s.prefs.clone();
    let (anime, nsfw) = (prefs.anime_default, prefs.nsfw_default);
    let mut empty = crate::first_state(s.handle.clone(), prefs, None, anime, nsfw);
    (empty.waker, empty.account, empty.fit_zoom, empty.zoom) = (s.waker.take(), s.account.take(), s.fit_zoom, s.zoom);
    *s = empty;
    sleep(true);
}

/// Shows the window, with its pages loaded anew if it was only in the tray.
fn open(app: &AppHandle<State>) {
    app.update(|s, _| wake(s));
    app.open();
}

/// Loads what a window shows, and opens it.
pub fn wake(s: &mut State) {
    if !asleep() { return; }
    sleep(false);
    crate::fill(s);
    s.handle.open();
}

/// Someone is signing in to the account elsewhere, and there's no window to ask in.
pub fn tell_of_asks(s: &State) {
    if !asleep() { return; }
    let Some(ask) = s.asks.first() else { rune_notify::remove(&["ask"]); return };
    let note = rune_notify::Notification::new("ask", format!("Is this you signing in on {}?", ask.name)).body("Open jaskTV to answer");
    std::thread::spawn(move || rune_notify::post(&note));
}

pub fn show(handle: &AppHandle<State>, on: bool) {
    let mut tray = TRAY.lock().unwrap();
    if !on { *tray = None; return; }
    if tray.is_some() { return; }
    let picture = match TrayIcon::from_png(include_bytes!("../assets/tray.png")) { Ok(p) => p, Err(e) => { eprintln!("jasktv: tray picture: {e}"); return; } };
    let app = handle.clone();
    let spec = TraySpec::new(ID, "jaskTV", picture).tooltip("jaskTV")
        .menu(vec![TrayItem::action("open", "Open jaskTV"), TrayItem::Separator, TrayItem::action("quit", "Quit")]);
    match Tray::new(spec, move |event| match event {
        TrayEvent::Activate { .. } => open(&app),
        TrayEvent::Menu(id) if id.as_str() == "open" => open(&app),
        TrayEvent::Menu(id) if id.as_str() == "quit" => app.quit(),
        _ => {}
    }) {
        Ok(t) => *tray = Some(t),
        Err(e) => eprintln!("jasktv: no icon by the clock: {e}"),
    }
}

/// `asked`: someone just turned it on. Otherwise one that was turned off in Windows' own settings stays off.
pub fn start_with_windows(on: bool, asked: bool) {
    if visiting() { return; }
    std::thread::spawn(move || {
        let item = LoginItemOptions::new().app_id(ID).display_name("jaskTV").arg(QUIET);
        let now = rune::login_item::status_with(&item);
        let done = match (on, now) {
            (true, LoginItemStatus::RequiresApproval) if !asked => return,
            // Again even where it's on: the app may have moved.
            (true, _) => rune::login_item::enable_with(&item).map(|_| ()),
            (false, LoginItemStatus::Disabled) => return,
            (false, _) => rune::login_item::disable_with(&item).map(|_| ()),
        };
        if let Err(e) = done { eprintln!("jasktv: starting with Windows: {e}"); }
    });
}
