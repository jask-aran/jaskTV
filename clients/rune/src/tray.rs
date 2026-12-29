//! Windows: jaskTV goes on running when its window is closed, with its icon by the clock, so the TV and phone can still get
//! their lists from this PC and be let in by it. It can start with Windows too, without a window. Both are choices in
//! Settings → Server. While it's only in the tray there is no interface: no window, no graphics device, and nothing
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
        name.ends_with("-tooling") || name.ends_with("-profile") || name.ends_with("-heapprof") || std::env::vars_os().any(|(k, _)| k.to_string_lossy().starts_with("JASKTV_"))
    })
}

/// False when jaskTV is running already: that one shows its window, and this start is over.
pub fn first() -> bool {
    if visiting() { return true; }
    after_the_last();
    rune::single_instance(ID)
}

/// What a new start in the place of this one is given: this one's number, whose end it waits for.
const AFTER: &str = "--after";
/// There has been a window, so there's a graphics driver and all that came with it, which nothing gives back.
static HAD_WINDOW: AtomicBool = AtomicBool::new(false);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
    fn WaitForSingleObject(handle: *mut core::ffi::c_void, ms: u32) -> u32;
    fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
    fn GetCurrentProcess() -> *mut core::ffi::c_void;
    fn SetProcessWorkingSetSize(process: *mut core::ffi::c_void, min: usize, max: usize) -> i32;
}

fn after_the_last() {
    let mut args = std::env::args().skip_while(|a| a != AFTER).skip(1);
    let Some(pid) = args.next().and_then(|p| p.parse().ok()) else { return };
    const SYNCHRONIZE: u32 = 0x0010_0000;
    unsafe {
        let last = OpenProcess(SYNCHRONIZE, 0, pid);
        if !last.is_null() { WaitForSingleObject(last, 15_000); CloseHandle(last); }
    }
}

/// Only in the tray for a while, after a window: a new start without one takes over, at a third of the memory. Not while
/// something plays from here or the folders are looked through.
fn start_anew(handle: &AppHandle<State>, g: Option<&serde_json::Value>) -> bool {
    let quiet = g.is_some_and(|g| g["serving"] == 0 && g["looking"].is_null() && g["playing"].as_array().is_none_or(Vec::is_empty));
    if visiting() || !quiet || !HAD_WINDOW.load(Ordering::SeqCst) { return false; }
    let Ok(exe) = std::env::current_exe() else { return false };
    match std::process::Command::new(exe).args([QUIET, AFTER, &std::process::id().to_string()]).spawn() {
        Ok(_) => { eprintln!("jasktv: starting anew without a window"); handle.quit(); true }
        Err(e) => { eprintln!("jasktv: starting anew: {e}"); HAD_WINDOW.store(false, Ordering::SeqCst); false }
    }
}

pub fn attach(app: App<State>) -> App<State> {
    HAD_WINDOW.store(!std::env::args().any(|a| a == QUIET), Ordering::SeqCst);
    follow(app.handle());
    if visiting() { return app; }
    let _ = rune_notify::register(&rune_notify::Identity::new(ID, "jaskTV"));
    let (opener, clicked) = (app.handle(), app.handle());
    rune_notify::on_click(move |_| open(&clicked));
    // On the interface's thread, which the icon belongs to, once the state is there.
    app.handle().update(|s: &mut State, _| { chose(&s.prefs); show(&s.handle, s.prefs.stay); start_with_windows(s.prefs.with_windows, false); });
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
    s.set_small(false, tx);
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
    HAD_WINDOW.store(true, Ordering::SeqCst);
    NEWS.notify_all();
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

/// The menu: how things stand, then what can be done. The same words come out until something changes.
fn menu(g: Option<&serde_json::Value>) -> (Vec<TrayItem>, String) {
    let line = |t: String| TrayItem::Action { id: String::new(), label: t, enabled: false };
    let tick = |id: &str, label: &str, checked: bool| TrayItem::Check { id: id.into(), label: label.into(), enabled: true, checked };
    let choices = *CHOICES.lock().unwrap();
    let mut items = Vec::new();
    let mut tip = String::from("jaskTV");
    if let Some(g) = g {
        let names = |k: &str| g[k].as_array().into_iter().flatten().filter_map(|n| n.as_str()).collect::<Vec<_>>().join(", ");
        let devices = names("devices");
        let head = if g["account"] != true { "Not signed in".to_string() } else if g["shared"] != true { "Not shared with your other devices".into() }
            else if devices.is_empty() { "Ready for your TV and phone".into() } else { format!("Connected: {devices}") };
        tip = format!("jaskTV\n{head}");
        items.push(line(head));
        for p in g["playing"].as_array().into_iter().flatten() { items.push(line(format!("{} is playing {}", p["on"].as_str().unwrap_or("A device"), p["title"].as_str().unwrap_or("something")))); }
        items.push(line(match (g["looking"].as_str(), g["files"].as_i64().unwrap_or(0)) {
            (Some(l), _) if !l.is_empty() => l.to_string(),
            (_, 0) => "No movies or shows of your own".into(),
            (_, 1) => "1 file in your library".into(),
            (_, n) => format!("{n} files in your library"),
        }));
        if let Some(at) = g["fetched"].as_i64() { items.push(line(format!("Playlists updated {}{}", crate::ui::manage::since(at), if g["failed"] == true { ", but not all of them" } else { "" }))); }
        items.push(TrayItem::Separator);
    }
    items.extend([TrayItem::action("open", "Open jaskTV"), TrayItem::action("library", "Library folders"), TrayItem::action("server", "Server settings"), TrayItem::Separator,
        TrayItem::action("scan", "Look for new files"), TrayItem::action("refresh-lists", "Update playlists"), TrayItem::Separator,
        tick("share", "Share with your TV and phone", choices.0), tick("with-windows", "Start with Windows", choices.1),
        TrayItem::Submenu { label: "Files".into(), enabled: true, items: vec![TrayItem::action("log", "Open the log"), TrayItem::action("folder", "Open jaskTV’s folder")] },
        TrayItem::Separator, TrayItem::action("quit", "Quit")]);
    (items, tip)
}

/// Sharing and starting with Windows, as chosen: the menu is made where the settings can't be read.
static CHOICES: Mutex<(bool, bool)> = Mutex::new((true, true));

/// The settings changed: the menu says so at once.
pub fn chose(prefs: &crate::prefs::Prefs) {
    *CHOICES.lock().unwrap() = (prefs.share, prefs.with_windows);
    NEWS.notify_all();
}
static NEWS: std::sync::Condvar = std::sync::Condvar::new();

/// Keeps the menu, and the window's This PC, to what is so.
fn follow(handle: AppHandle<State>) {
    static ON: AtomicBool = AtomicBool::new(false);
    if ON.swap(true, Ordering::SeqCst) { return; }
    std::thread::spawn(move || {
        let (mut last, mut seen) = (String::new(), None);
        let (mut alone, mut trimmed): (Option<std::time::Instant>, bool) = (None, false);
        loop {
            let g = jasktv_core::glance();
            if asleep() {
                seen = None;
                let long = alone.get_or_insert_with(std::time::Instant::now).elapsed().as_secs();
                if long >= 20 && start_anew(&handle, g.as_ref()) { return; }
                // What starting took and nothing reads any more goes back to Windows.
                if long >= 30 && !trimmed { trimmed = true; unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX); } }
            } else {
                (alone, trimmed) = (None, false);
                if g.is_some() && seen != g { seen = g.clone(); let g = g.clone(); handle.update(move |s: &mut State, _| s.pc = g); }
            }
            let (items, tip) = menu(g.as_ref());
            let now = format!("{items:?}");
            let shown: Vec<String> = items.iter().filter_map(|i| match i { TrayItem::Action { label, enabled: false, .. } => Some(label.clone()), _ => None }).collect();
            if now != last {
                if let Some(t) = TRAY.lock().unwrap().as_ref() {
                    t.set_menu(items);
                    t.set_tooltip(&tip);
                    let says: Vec<&str> = g.iter().flat_map(|_| &shown).map(String::as_str).collect();
                    eprintln!("by the clock: {}", says.join(" | "));
                    last = now;
                }
            }
            let _ = NEWS.wait_timeout(CHOICES.lock().unwrap(), std::time::Duration::from_secs(5));
        }
    });
}

fn at(app: &AppHandle<State>, page: crate::ui::settings::Page) {
    open(app);
    app.update(move |s: &mut State, tx| s.open_settings(page, tx));
}

fn picked(app: &AppHandle<State>, id: &str) {
    use crate::ui::settings::Page;
    match id {
        "open" => open(app),
        "library" => at(app, Page::Library),
        "server" => at(app, Page::Server),
        "scan" | "refresh-lists" => jasktv_core::act(id),
        "share" => app.update(|s: &mut State, _| s.set_sharing(!s.prefs.share)),
        "with-windows" => app.update(|s: &mut State, _| s.set_with_windows(!s.prefs.with_windows)),
        "log" => show_file(log_file()),
        "folder" => show_file(log_file().and_then(|f| f.parent().map(|d| d.to_path_buf()))),
        "quit" => app.quit(),
        _ => {}
    }
}

fn show_file(what: Option<std::path::PathBuf>) {
    let Some(what) = what else { return };
    // Notepad for the log: nothing may be set to open one.
    let with = if what.is_dir() { "explorer.exe" } else { "notepad.exe" };
    if let Err(e) = std::process::Command::new(with).arg(what).spawn() { eprintln!("jasktv: {with}: {e}"); }
}

fn log_file() -> Option<std::path::PathBuf> { Some(std::path::PathBuf::from(std::env::var_os("APPDATA")?).join("jaskTV").join("jasktv.log")) }

/// A window's program has nowhere to write what it says. It goes to a file, that never gets big: the last one is kept
/// beside it.
pub fn keep_log() {
    use std::os::windows::io::IntoRawHandle;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> *mut core::ffi::c_void;
        fn SetStdHandle(which: u32, handle: *mut core::ffi::c_void) -> i32;
    }
    const ERRORS: u32 = -12i32 as u32;
    if visiting() { return; }
    // Someone who started it with its output sent elsewhere wants it there.
    let has = unsafe { GetStdHandle(ERRORS) };
    if !has.is_null() && has as isize != -1 { return; }
    let Some(path) = log_file() else { return };
    let _ = path.parent().map(std::fs::create_dir_all);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 4_000_000) { let _ = std::fs::rename(&path, path.with_extension("old.log")); }
    if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) { unsafe { SetStdHandle(ERRORS, f.into_raw_handle() as _); } }
}

pub fn show(handle: &AppHandle<State>, on: bool) {
    let mut tray = TRAY.lock().unwrap();
    if !on { *tray = None; return; }
    if tray.is_some() { return; }
    let picture = match TrayIcon::from_png(include_bytes!("../assets/tray.png")) { Ok(p) => p, Err(e) => { eprintln!("jasktv: tray picture: {e}"); return; } };
    let app = handle.clone();
    let spec = TraySpec::new(ID, "jaskTV", picture).tooltip("jaskTV")
        .menu(menu(jasktv_core::glance().as_ref()).0);
    match Tray::new(spec, move |event| match event {
        TrayEvent::Activate { .. } => open(&app),
        TrayEvent::Menu(id) => picked(&app, id.as_str()),
        _ => {}
    }) {
        Ok(t) => { *tray = Some(t); NEWS.notify_all(); }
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
