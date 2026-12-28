//! Settings' Library page: the folders your own films and shows are in, the files that weren't identified or were taken
//! for something else, and what the home server keeps and runs. It's this device's own core, or the home server through it
//! (core's api/manage.rs answers both).
use super::*;
use super::settings::{card, entry, inset, small};
use crate::enc;
use rune::{ScrollSpec, TextEdit};
use serde_json::{json, Value};

pub(crate) struct Manage {
    /// The home server's library is showing, not this device's.
    server: bool,
    /// What `/api/manage` said of this device, and of the server. `error` in it says why there's nothing.
    here: Option<Value>,
    there: Option<Value>,
    /// Counts the questions about the one showing: an answer about the other, or an older one, is dropped.
    asked: u32,
    due: f64,
    pub(crate) note: Option<String>,
    note_until: f64,
    busy: bool,
    /// The folder being looked in, while one is chosen.
    folder: Option<Value>,
    path: TextEdit,
    /// To be told what it is as soon as its files are there.
    wrong: bool,
    /// The film or show whose files are open, by its key in the library, and those files.
    open: Option<(String, crate::model::Card)>,
    files: Option<Value>,
    /// What's being told what it is, and what TMDB has by that name.
    fix: Option<Fix>,
    found: Option<Value>,
    pub(crate) name: TextEdit,
    /// What `/api/manage/server` said of this PC, for Settings' Server page.
    about: Option<Value>,
}

/// Files being told what they are: every part of what's open, or one.
struct Fix { ids: Vec<String>, show: bool, manual: bool }

impl Default for Manage {
    fn default() -> Self {
        Manage { server: false, here: None, there: None, asked: 0, due: 0.0, note: None, note_until: 0.0, busy: false, folder: None, path: TextEdit::new(""), 
            open: None, files: None, fix: None, found: None, name: TextEdit::new(""), about: None, wrong: false }
    }
}

impl Manage {
    /// The page is turned to: it's asked for anew.
    pub(crate) fn opened(&mut self) { *self = Manage { server: self.server, here: self.here.take(), there: self.there.take(), about: self.about.take(), asked: self.asked + 1, ..Default::default() }; }

    /// The Library tab is turned to: it shows this computer's.
    pub(crate) fn turned_to(&mut self) { self.server = false; self.opened(); }

    /// Back closes what's open on the page first.
    pub(crate) fn back(&mut self) -> bool { self.folder.take().is_some() }

    fn state(&self) -> Option<&Value> { if self.server { self.there.as_ref() } else { self.here.as_ref() } }

    fn path(&self, what: &str) -> String {
        let at = format!("/api/manage{what}");
        if !self.server { at } else if at.contains('?') { format!("{at}&server=1") } else { format!("{at}?server=1") }
    }
}

fn str_of<'a>(v: &'a Value, k: &str) -> &'a str { v[k].as_str().unwrap_or("") }

impl State {
    /// Keeps the page up to date while it's open: often while something moves on it.
    pub(crate) fn follow_library(&mut self, now: f64, tx: &mut Tx) {
        let moving = self.manage.state().is_some_and(|v| v["scanning"] == true
            || v["downloads"]["items"].as_array().is_some_and(|l| l.iter().any(|i| i["state"] == "running")));
        let every = if moving { 1.0 } else { 20.0 };
        if now >= self.manage.due {
            self.manage.due = now + every;
            self.load_manage();
        }
        tx.wake_after(std::time::Duration::from_secs_f64((self.manage.due - now).clamp(0.2, every)));
    }

    /// What was said goes after a while.
    pub(crate) fn said(&mut self, now: f64, tx: &mut Tx) {
        if self.manage.note.is_none() { self.manage.note_until = 0.0; return; }
        if self.manage.note_until == 0.0 { self.manage.note_until = now + 6.0; }
        if now >= self.manage.note_until { self.manage.note = None; } else { tx.wake_after(std::time::Duration::from_secs_f64(self.manage.note_until - now + 0.02)); }
    }

    fn load_files(&mut self) {
        let Some((key, _)) = self.manage.open.clone() else { return };
        let at = self.manage.path(&format!("/title?key={}", enc(&key)));
        net::get(&self.handle, &at, move |s: &mut State, r: Result<Value, String>, _| {
            if !s.manage.open.as_ref().is_some_and(|o| o.0 == key) { return; }
            s.manage.files = Some(r.ok().filter(|v| v["parts"].is_array()).unwrap_or_else(|| json!({ "parts": [] })));
            if std::mem::take(&mut s.manage.wrong) { s.fix_all(); }
        });
    }

    /// A library title's files, over whatever page it's on. `wrong`: to be told what it is at once.
    pub(crate) fn open_files(&mut self, card: &crate::model::Card, wrong: bool) {
        let key = match card.key.strip_prefix("own-") { Some(k) => k.to_string(), None => match card.tmdb { Some(t) => format!("{}:{t}", if card.show { "show" } else { "own" }), None => return } };
        self.manage.opened();
        self.manage.server = !self.keeps_library();
        self.manage.wrong = wrong;
        self.manage.open = Some((key, card.clone()));
        self.load_files();
    }

    pub(crate) fn close_files(&mut self) { let m = &mut self.manage; (m.open, m.files, m.fix, m.found) = (None, None, None, None); }

    pub(crate) fn files_open(&self) -> bool { self.manage.open.is_some() }

    /// The same for Settings' Server page.
    pub(crate) fn follow_server(&mut self, now: f64, tx: &mut Tx) {
        const EVERY: f64 = 10.0;
        if now >= self.manage.due {
            self.manage.due = now + EVERY;
            net::get(&self.handle, "/api/manage/server", |s: &mut State, r: Result<Value, String>, _| if let Ok(v) = r { if v["lists"].is_array() { s.manage.about = Some(v); } });
        }
        tx.wake_after(std::time::Duration::from_secs_f64((self.manage.due - now).clamp(0.2, EVERY)));
    }

    /// Films or shows from a folder: on this PC it's chosen in Windows' own window, on a server by looking through it.
    fn choose_folder(&mut self, kind: &'static str, _tx: &mut Tx) {
        #[cfg(windows)]
        if !self.manage.server {
            let mut o = rune::FileDialogOptions::new().add_to_recent(false).confirm_label("Use this folder");
            o.title = if kind == "shows" { "Which folder are your TV shows in?" } else { "Which folder are your films in?" }.into();
            return _tx.open_folder(o, move |s: &mut State, r, _| match r {
                Ok(Some(p)) => s.manage("folder", json!({ "path": p.display().to_string(), "kind": kind })),
                Ok(None) => {}
                // There's another way to choose one.
                Err(e) => { eprintln!("jasktv: choosing a folder: {e}"); s.open_folder(String::new()); }
            });
        }
        let _ = kind;
        self.open_folder(String::new());
    }

    fn load_manage(&mut self) {
        // This device's own answer also says whether there's a server.
        net::get(&self.handle, "/api/manage", |s: &mut State, r: Result<Value, String>, _| {
            let v = r.unwrap_or_else(|_| json!({ "error": "This server needs updating before its library can be managed here." }));
            // Nothing to manage on this device: the server's is the one to show.
            if v["app"] == true && v["folders_here"] != true && v["server"].is_string() && !s.manage.server { s.manage.here = Some(v); s.show_library_of(true); return; }
            // What's in it changed: the Library tab shows that at once.
            let stands = |v: &Value| (v["scanning"] == true, v["files"].as_i64(), v["matched"].as_i64(), v["folders"].as_array().map(Vec::len));
            let moved = s.manage.here.as_ref().is_some_and(|was| stands(was) != stands(&v));
            s.manage.here = Some(v);
            if moved { s.load_owned(); s.load_library(); }
        });
        let asked = self.manage.asked;
        if self.manage.server {
            net::get(&self.handle, "/api/manage?server=1", move |s: &mut State, r: Result<Value, String>, _| {
                if s.manage.asked == asked { s.manage.there = Some(r.unwrap_or_else(|_| json!({ "error": "The home server didn't answer." }))); }
            });
        }
    }

    fn show_library_of(&mut self, server: bool) {
        self.manage.opened();
        self.manage.server = server;
    }

    fn manage(&mut self, what: &str, body: Value) {
        if self.manage.busy { return; }
        self.manage.busy = true;
        self.manage.note = None;
        let (path, asked) = (self.manage.path(&format!("/{what}")), self.manage.asked);
        let path_is_folder = matches!(what, "folder" | "folder/remove" | "scan" | "pair-code");
        net::post_then(&self.handle, &path, body.to_string(), move |s: &mut State, r, tx| {
            s.manage.busy = false;
            if s.manage.asked != asked { return; }
            let v = r.unwrap_or_else(|_| json!({ "error": "That took too long to answer. It may still be done in a moment." }));
            // A folder that was added shows in the list, and that it's being looked through: nothing more to say.
            s.manage.note = v["error"].as_str().or(v["note"].as_str().filter(|n| !path_is_folder && !n.is_empty())).map(str::to_string);
            s.manage.note_until = 0.0;
            // What was open is something else now: it stays open.
            if let (Some(key), Some((_, card))) = (v["key"].as_str(), s.manage.open.take()) {
                s.manage.open = Some((key.to_string(), card));
                s.manage.files = None;
                s.load_files();
                // The page of what it was isn't its any more.
                if !s.open.is_empty() { let open = s.manage.open.take(); s.select(Dest::Library, tx); s.manage.open = open; }
            }
            if v["error"].is_null() { s.load_owned(); s.load_library(); }
            s.manage.due = 0.0;
            tx.wake_after(std::time::Duration::from_millis(50));
        });
    }

    fn open_folder(&mut self, path: String) {
        let (at, asked) = (self.manage.path(&format!("/folders?path={}", enc(&path))), self.manage.asked);
        if self.manage.folder.is_none() { self.manage.folder = Some(json!({})); }
        net::get(&self.handle, &at, move |s: &mut State, r: Result<Value, String>, _| {
            if s.manage.asked != asked || s.manage.folder.is_none() { return; }
            match r {
                Ok(v) if v["error"].is_string() => s.manage.note = v["error"].as_str().map(str::to_string),
                Ok(v) => { s.manage.note = None; s.manage.path = TextEdit::new(str_of(&v, "path")); s.manage.folder = Some(v); }
                Err(_) => s.manage.note = Some("That folder didn’t open.".into()),
            }
        });
    }

    /// Tells `parts` of what's open what they are: all of them, or one.
    fn start_fix(&mut self, only: Option<&str>) {
        let m = &mut self.manage;
        let Some(parts) = m.files.as_ref().and_then(|f| f["parts"].as_array()) else { return };
        let parts: Vec<&Value> = parts.iter().filter(|p| only.is_none_or(|id| p["id"] == id)).collect();
        let Some(first) = parts.first() else { return };
        let fix = Fix { ids: parts.iter().map(|p| str_of(p, "id").to_string()).collect(), show: m.open.as_ref().is_some_and(|(k, _)| k.starts_with("show:")), manual: parts.iter().any(|p| p["manual"] == true) };
        m.name = TextEdit::new(str_of(first, "guess"));
        m.fix = Some(fix);
        self.find_match();
    }

    fn fix_all(&mut self) { self.start_fix(None); }

    fn find_match(&mut self) {
        let Some(f) = &self.manage.fix else { return };
        let (ids, show, q) = (f.ids.clone(), f.show, self.manage.name.text.trim().to_string());
        if q.is_empty() { return; }
        self.manage.found = None;
        let at = self.manage.path(&format!("/find?show={}&q={}", u8::from(show), enc(&q)));
        net::get(&self.handle, &at, move |s: &mut State, r: Result<Value, String>, _| {
            if s.manage.fix.as_ref().is_some_and(|f| f.ids == ids) && s.manage.name.text.trim() == q {
                s.manage.found = Some(r.unwrap_or_else(|_| json!({ "error": "TMDB didn’t answer. Try again in a moment." })));
            }
        });
    }

    /// The files are chosen in Windows' own window.
    fn show_in_folder(&mut self, path: &str, open: bool) {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let what = if open { format!("\"{path}\"") } else { format!("/select,\"{path}\"") };
            if let Err(e) = std::process::Command::new("explorer.exe").raw_arg(what).spawn() { self.manage.note = Some(format!("Windows didn’t open it: {e}")); }
        }
        let _ = (path, open);
    }
}

/// What's said about something just done, over the page: nothing on it moves for that.
pub(super) fn notice(s: &State, w: f32) -> Option<El> {
    let note = s.manage.note.as_ref()?;
    let wide = (w - 48.0).min(440.0);
    Some(row().key("library-notice").pin(Some(((w + page_start() - wide) * 0.5).max(24.0)), None, None, Some(28.0 + foot())).w(wide).justify_center()
        .child(glass_menu(row().shrink().min_w(0.0).gap(12.0).items_center().radius(16.0).pl(16.0).pr(8.0).py(8.0), 24.0, 0.6)
            .child(label(note.clone(), 13.5, 500.0, c(INK)).wrap().shrink())
            .child(el().key("library-notice-close").size(32.0, 32.0).radius(16.0).center().cursor(Cursor::Pointer).hover_fill(white(0.12)).help("Dismiss").tv()
                .on_press(|s: &mut State| s.manage.note = None).child(icon(&icons::CLOSE, 13.0).color(white(0.8))))))
}

/// How the library stands, under the page's name in a phone's list.
pub(super) fn now_line(s: &State) -> Option<String> { s.manage.state().filter(|v| v["error"].is_null()).map(counted) }

fn counted(v: &Value) -> String {
    let (files, matched) = (v["files"].as_i64().unwrap_or(0), v["matched"].as_i64().unwrap_or(0));
    match files { 0 => "No films or shows yet".into(), 1 => "1 file".into(), _ if matched == files => format!("{files} files, all identified"), _ => format!("{files} files, {matched} identified") }
}

pub(super) fn page(s: &State) -> Vec<El> {
    let m = &s.manage;
    let Some(here) = &m.here else { return vec![card(vec![inset(small("Loading…"))])] };
    let mut out = Vec::new();
    let server = here["server"].as_str();
    // Whose library it is, where there's a choice.
    if let (Some(name), true) = (server, here["folders_here"] == true) {
        let choice = |key: &str, text: &str, on: bool, server: bool| el().key(key.to_string()).h(if compact() { 36.0 } else { 30.0 }).px(14.0).radius(15.0).center().shrink().cursor(Cursor::Pointer)
            .fill(if on { white(0.92) } else { white(0.0) }).hover_fill(if on { white(0.92) } else { white(0.1) })
            .on_press(move |s: &mut State| if s.manage.server != server { s.show_library_of(server) })
            .child(label(text, 13.0, 600.0, if on { c(0x111111) } else { c(0xD8D8D8) }).truncate());
        out.push(row().child(row().padding(3.0).gap(2.0).radius(18.0).fill(white(0.08)).border(1.0, white(0.08)).shrink()
            .child(choice("library-here", "This PC", !m.server, false)).child(choice("library-server", name, m.server, true))));
    }
    if here["app"] == true && here["folders_here"] != true && server.is_none() {
        out.push(card(vec![setting("Your own films and shows", Some("They live on a computer: open jaskTV there and add their folders, or connect a home server."),
            button("library-to-server", "Home server", |s, tx| s.show_settings_page(Some(settings::Page::Server), tx)))]));
        return out;
    }
    let Some(v) = m.state() else { out.push(card(vec![inset(small("Loading…"))])); return out };
    if let Some(e) = v["error"].as_str() { out.push(card(vec![setting(e, None, button("library-again", "Try again", |s, _| s.manage.due = 0.0))])); return out; }
    out.push(folders(s, v));
    if v["tmdb"] == false && (v["files"] == 0 || v["matched"].as_i64() < v["files"].as_i64()) { out.push(card(vec![needs_key()])); }
    if let Some(d) = downloads(s, v) { out.push(d); }
    if let Some(d) = services(v) { out.push(d); }
    out
}

/// Over the Library tab's films while they can't be named.
pub(super) fn nameless(s: &State) -> Option<El> { s.manage.here.as_ref().filter(|v| v["tmdb"] == false && v["matched"].as_i64() < v["files"].as_i64()).map(|_| el().w_full().max_w(640.0).child(card(vec![needs_key()]))) }

fn needs_key() -> El {
    setting("Films and shows can’t be identified yet", Some("That needs a TMDB key, which is free"), button("library-tmdb", "Add a key", |s, tx| s.open_settings(settings::Page::Sources, tx)))
}

/// What the look through the folders is at, while it goes on.
pub(super) fn looking(s: &State) -> Option<El> {
    let v = s.manage.here.as_ref().filter(|v| v["scanning"] == true)?;
    let says = match str_of(v, "progress") { "" => "Looking through the folders…", p => p };
    // "…: 12 of 48"
    let part = says.rsplit_once(": ").and_then(|(_, n)| { let (a, b) = n.split_once(" of ")?; Some(a.parse::<f32>().ok()? / b.parse::<f32>().ok()?.max(1.0)) });
    Some(col().key("library-looking").w_full().max_w(560.0).gap(8.0).child(label(says, 13.0, 500.0, c(DIM)).truncate())
        .child(row().w_full().h(4.0).radius(2.0).clip_rounded(2.0).fill(white(0.14))
            .children(part.map(|f| el().h_full().grow(f.clamp(0.01, 1.0)).fill(white(0.9)))).children(part.filter(|f| *f < 1.0).map(|f| el().h_full().grow(1.0 - f)))))
}

/// The Library tab of a computer with nothing in it: where the films and shows are.
pub(super) fn begin(s: &State) -> El {
    let m = &s.manage;
    let Some(v) = &m.here else { return small("Loading…") };
    let list = v["folders"].as_array().map(Vec::as_slice).unwrap_or_default();
    let place = |kind: &'static str, face: &'static rune::Icon, name: &str, key: &'static str| {
        let have: Vec<&str> = list.iter().filter(|f| (f["kind"] == "shows") == (kind == "shows")).map(|f| str_of(f, "path")).collect();
        row().w_full().min_h(68.0).px(18.0).py(12.0).gap(16.0).items_center().child(icon(face, 24.0).color(c(0xD8D8D8)))
            .child(col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(label(name, 15.0, 600.0, c(INK)))
                .child(label(if have.is_empty() { "No folder chosen".to_string() } else { have.join(", ") }, 12.5, 400.0, white(0.55)).truncate()))
            .child(main_or_plain(have.is_empty(), key, if have.is_empty() { "Choose folder" } else { "Add another" }, move |s, tx| s.choose_folder(kind, tx)))
    };
    let mut out = col().key("library-begin").w_full().max_w(640.0).pt(28.0).gap(18.0)
        .child(col().w_full().gap(6.0).child(label("Add your films and shows", 24.0, 700.0, c(INK)).wrap())
            .child(label("Choose the folders they’re in, and jaskTV works out what each one is.", 14.0, 400.0, c(DIM)).wrap()));
    if let Some(n) = &m.note { out = out.child(label(n.clone(), 13.0, 500.0, c(0xFF9A8A)).wrap()); }
    let mut rows = vec![place("movies", &icons::MOVIE, "Films", "begin-films"), place("shows", &icons::TV, "TV shows", "begin-shows")];
    if v["tmdb"] == false { rows.push(needs_key()); }
    if let Some(at) = &m.folder { rows.push(choosing(s, at)); }
    out = out.child(card(rows));
    match looking(s) {
        Some(e) => out.child(e),
        None if !list.is_empty() && v["files"].as_i64() == Some(0) && v["scanned"].as_i64().unwrap_or(0) > 0 => out.child(small(if list.len() == 1 { "There are no videos in that folder." } else { "There are no videos in those folders." })),
        None => out,
    }
}

fn thousands(n: i64) -> String {
    let s = n.to_string();
    s.chars().enumerate().flat_map(|(i, c)| (i > 0 && (s.len() - i) % 3 == 0).then_some(',').into_iter().chain([c])).collect()
}

pub(crate) fn since(ms: i64) -> String {
    match (net::wall_ms() - ms) / 60_000 { _ if ms <= 0 => "never".into(), ..=0 => "just now".into(), 1 => "a minute ago".into(), m @ 2..=59 => format!("{m} minutes ago"), 60..=119 => "an hour ago".into(), m @ 120..=2879 => format!("{} hours ago", m / 60), m => format!("{} days ago", m / 1440) }
}

/// Settings' Server page on a computer: what this one does for your devices.
pub(super) fn this_pc(s: &State) -> Vec<El> {
    let Some(v) = &s.manage.about else { return vec![section("This PC", vec![inset(small("Loading…"))])] };
    let value = |t: String| label(t, 13.0, 600.0, c(INK)).truncate();
    let mut out = Vec::new();
    // Its playlists: one line each, with what came of it.
    let lists = v["lists"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut rows: Vec<El> = Vec::new();
    for of in lists.chunk_by(|a, b| a["playlist"] == b["playlist"]) {
        let one = |what: &str| of.iter().find(|l| l["what"] == what);
        let parts: Vec<String> = ["channels", "films", "shows"].iter().filter_map(|w| Some(format!("{} {w}", thousands(one(w)?["items"].as_i64().filter(|n| *n > 0)?)))).collect();
        let last = of.iter().filter_map(|l| l["fetched"].as_i64()).max().unwrap_or(0);
        let mut says = if parts.is_empty() { "Nothing from it yet".to_string() } else { format!("{}. Updated {}.", parts.join(", "), since(last)) };
        if let Some(e) = of.iter().find_map(|l| l["error"].as_str()) { says = format!("{says} The last try didn’t work: {e}"); }
        rows.push(setting(str_of(&of[0], "playlist"), Some(&says), el()));
    }
    if !rows.is_empty() {
        rows.push(setting("Get them again now", Some("They’re kept up to date on their own"), button("lists-now", "Refresh", |s, _| s.manage("refresh-lists", json!({})))));
        out.push(section("Playlists", rows));
    }
    let known: Vec<El> = [("films", "Films"), ("shows", "TV shows")].iter().filter_map(|(k, name)| {
        let p = &v[*k];
        let (all, matched) = (p["checked"].as_i64().filter(|n| *n > 0)?, p["matched"].as_i64()?);
        Some(setting(name, Some(&if p["now"]["active"] == true { "Looking at new ones now".to_string() } else { format!("{} of {} are known to TMDB", thousands(matched), thousands(all)) }), value(format!("{}%", matched * 100 / all))))
    }).collect();
    if !known.is_empty() { out.push(section("Recognised", known)); }
    out.push(torrents(s, v));
    out.push(codes(s, v));
    let mut space: Vec<El> = v["space"].as_array().into_iter().flatten().filter_map(|x| {
        let name = match str_of(x, "what") { "pictures" => "Posters and pictures", "details" => "Details of films and shows", "lists" => "Playlists and guides", "torrents" => "Torrents", _ => return None };
        Some(setting(name, None, value(bytes_text(x["bytes"].as_f64()?))))
    }).collect();
    if let Some(free) = v["free"].as_f64() { space.push(setting("Free on this disk", None, value(bytes_text(free)))); }
    if !space.is_empty() { out.push(section("Space it uses", space)); }
    out
}

/// Torrents are played by jaskTV itself. To find them it runs Prowlarr, around a search only.
fn torrents(s: &State, v: &Value) -> El {
    let t = &v["torrents"];
    let (on, note, sites) = (t["on"] == true, str_of(t, "note"), t["sites"].as_u64().unwrap_or(0));
    let says = if !note.is_empty() { note.to_string() } else if !on { "Searches public torrent sites for the title you open, using Prowlarr".into() }
        else { format!("Searches {sites} site{}. Prowlarr only runs while you look for something.", if sites == 1 { "" } else { "s" }) };
    let mut rows = vec![setting("Find torrents", Some(&says), toggle("torrents", on, |s, _| {
        let on = s.manage.about.as_ref().is_some_and(|a| a["torrents"]["on"] == true);
        s.manage(if on { "torrents/off" } else { "torrents/on" }, json!({}));
    }))];
    if on && note.is_empty() { rows.push(setting("Try the starter sites again", Some("The ones that work from here are kept"), button("starter-sites", "Try", |s, _| s.manage("trackers", json!({}))))); }
    section("Torrents", rows)
}

/// Letting in a device that isn't on the account.
fn codes(s: &State, v: &Value) -> El {
    let mut rows = Vec::new();
    match v["code"]["code"].as_str() {
        Some(code) => rows.push(setting("Type this on the other device", Some("Settings, Home server, Connect. It works once, for five minutes."), label(code, 22.0, 700.0, c(INK)))),
        None => rows.push(setting("Let a device in without your account", Some("It can play from this PC, and change nothing here"), button("pair-code", "Show a code", |s, _| s.manage("pair-code", json!({}))))),
    }
    for d in v["paired"].as_array().into_iter().flatten() {
        let (id, name) = (str_of(d, "id").to_string(), str_of(d, "name").to_string());
        let asked = format!("paired:{id}");
        rows.push(if s.settings_remove.as_deref() == Some(asked.as_str()) {
            setting(&format!("Remove {name}?"), Some("Others let in with a code need a new one too"), row().gap(8.0).child(button(format!("paired-keep-{id}"), "Cancel", |s, _| s.settings_remove = None))
                .child(main_button(format!("paired-gone-{id}"), "Remove", move |s, _| { s.settings_remove = None; s.manage(&format!("devices/revoke/{id}"), json!({})); })))
        } else { setting(&name, Some(&format!("Let in {}", since(d["since"].as_i64().unwrap_or(0)))), button(format!("paired-keep-{id}"), "Remove", move |s, _| s.settings_remove = Some(asked.clone()))) });
    }
    section("Without an account", rows)
}

/// This PC's name and version, and who's connected to it.
pub(super) fn this_pc_line(s: &State) -> El {
    let v = s.manage.about.as_ref();
    let devices: Vec<&str> = v.and_then(|v| v["devices"].as_array()).into_iter().flatten().filter_map(Value::as_str).collect();
    let on = if devices.is_empty() { "No other device is connected right now".into() } else { format!("Connected now: {}", devices.join(", ")) };
    setting(&v.map_or("This PC".into(), |v| str_of(v, "name").to_string()), Some(&on), el())
}

fn folders(s: &State, v: &Value) -> El {
    let m = &s.manage;
    let list = v["folders"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut rows: Vec<El> = list.iter().map(|f| {
        let (path, kind) = (str_of(f, "path").to_string(), if f["kind"] == "shows" { "TV shows" } else { "Films" });
        let id = format!("folder:{path}");
        if s.settings_remove.as_deref() == Some(id.as_str()) {
            return setting(&format!("Stop using {path}?"), Some("Its files stay where they are"), row().gap(8.0)
                .child(button(format!("folder-keep-{path}"), "Cancel", |s, _| s.settings_remove = None))
                .child(main_button(format!("folder-gone-{path}"), "Stop using", move |s, _| { s.settings_remove = None; s.manage("folder/remove", json!({ "path": path })); })));
        }
        let n = f["files"].as_i64().unwrap_or(0);
        let sub = if f["away"] == true { format!("{kind}. This folder can’t be reached right now, so what was in it is kept as it was.") }
            else if n == 0 { kind.to_string() } else { format!("{kind}, {} {}, {}", n, if n == 1 { "file" } else { "files" }, bytes_text(f["size"].as_f64().unwrap_or(0.0))) };
        let mut end = row().gap(8.0);
        if cfg!(windows) && !m.server { let path = path.clone(); end = end.child(button(format!("folder-open-{path}"), "Open", move |s, _| s.show_in_folder(&path, true))); }
        setting(&path, Some(&sub), end.child(button(format!("folder-keep-{path}"), "Remove", move |s, _| s.settings_remove = Some(id.clone()))))
    }).collect();
    match &m.folder {
        Some(at) => rows.push(choosing(s, at)),
        None if cfg!(windows) && !m.server => rows.push(setting(if list.is_empty() { "No folders yet" } else { "Another folder" }, list.is_empty().then_some("Films and shows in it join the rest of jaskTV"), row().gap(8.0)
            .child(main_or_plain(list.is_empty(), "folder-add-films", "Add films", |s, tx| s.choose_folder("movies", tx)))
            .child(main_or_plain(list.is_empty(), "folder-add-shows", "Add TV shows", |s, tx| s.choose_folder("shows", tx))))),
        None => rows.push(setting(if list.is_empty() { "No folders yet" } else { "Another folder" }, list.is_empty().then_some("Films and shows in it join the rest of jaskTV"),
            main_or_plain(list.is_empty(), "folder-add", "Add a folder", |s, _| s.open_folder(String::new())))),
    }
    if !list.is_empty() {
        let scanned = v["scanned"].as_i64().unwrap_or(0);
        let (now, scanning) = (counted(v), v["scanning"] == true);
        let n = |k: &str| v[k].as_i64().unwrap_or(0);
        let sub = if scanning { match str_of(v, "progress") { "" => "Looking through the folders…", p => p }.to_string() } else {
            let skips = if n("files") == 0 { String::new() } else if v["skips_tools"] != true { " Skipping intros needs ffmpeg on that computer.".into() }
                else if n("skips_checked") < n("files") { format!(" Listening for intros and credits: {} of {} files.", n("skips_checked"), n("files")) }
                else { format!(" {} intros and {} credits can be skipped.", n("intros"), n("credits")) };
            format!("Looked {}.{skips}", since(scanned))
        };
        rows.push(setting(&if scanning { "Looking for new files".to_string() } else { now }, Some(&sub), if scanning { el() } else { button("library-scan", "Look for new files", |s, _| s.manage("scan", json!({}))) }));
    }
    let mut rows = section("Folders", rows);
    // Said once there's something it applies to.
    if v["app"] == true && !list.is_empty() && !s.prefs.share { rows = rows.child(small("Only this PC plays these. To play them on your TV and phone, turn on sharing under Server.").pl(4.0)); }
    rows
}

fn main_or_plain(main: bool, key: &'static str, text: &str, press: impl Fn(&mut State, &mut Tx) + 'static) -> El { if main { main_button(key, text, press) } else { button(key, text, press) } }

/// Looking for a folder on that machine: into one, back up, or straight to an address.
fn choosing(s: &State, at: &Value) -> El {
    let path = str_of(at, "path").to_string();
    let line = |key: String, face: &'static rune::Icon, name: &str, to: String| row().key(key).w_full().h(if compact() { 44.0 } else { 34.0 }).px(10.0).gap(10.0).radius(10.0).items_center().cursor(Cursor::Pointer).hover_fill(white(0.08))
        .on_press(move |s: &mut State| s.open_folder(to.clone())).child(icon(face, 17.0).color(white(0.65))).child(label(name, 13.5, 500.0, c(INK)).truncate().grow(1.0).shrink());
    let inside = at["folders"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut list = col().w_full().gap(1.0);
    if let (false, Some(up)) = (path.is_empty(), at["up"].as_str()) { list = list.child(line("folder-up".into(), &icons::BACK, "Up", up.to_string())); }
    for f in inside { list = list.child(line(format!("folder-in-{}", str_of(f, "path")), &icons::FOLDER, str_of(f, "name"), str_of(f, "path").to_string())); }
    if at["more"] == true { list = list.child(small("There are more. Type the rest of the address above.").px(10.0).py(6.0)); }
    let tall = (inside.len() as f32 + 1.0) * if compact() { 45.0 } else { 35.0 };
    let mut out = col().w_full().gap(10.0)
        .child(row().w_full().gap(10.0).items_center().child(text_field(&s.manage.path, "folder-path", if s.manage.server { "Folder on the server" } else { r"D:\Films or \\nas\films" }, |s| &mut s.manage.path))
            .child(button("folder-go", "Open", |s, _| { let p = s.manage.path.text.clone(); s.open_folder(p) })))
        .child(if tall > 260.0 { col().key("folder-list").w_full().h(260.0).scroll(ScrollSpec::default()).child(list) } else { list });
    let use_as = |key: &'static str, name: &str, kind: &'static str| { let path = path.clone();
        main_button(key, name, move |s, _| { s.manage.folder = None; s.manage.path = TextEdit::new(""); s.manage("folder", json!({ "path": path, "kind": kind })); }) };
    let mut end = row().w_full().flex_wrap().gap(8.0).items_center();
    if !path.is_empty() {
        let n = at["videos"].as_i64().unwrap_or(0);
        let name = path.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or(&path).to_string();
        out = out.child(small(match n { 0 => format!("What’s in {name}?"), 1 => format!("What’s in {name}? It has 1 video, not counting its folders."), n => format!("What’s in {name}? It has {n} videos, not counting its folders.") }));
        end = end.child(use_as("folder-films", "Films", "movies")).child(use_as("folder-shows", "TV shows", "shows"));
    }
    inset(out.child(end.child(button("folder-cancel", "Cancel", |s, _| { s.manage.folder = None; s.manage.note = None; }))))
}

/// A film's or show's files, over the page it was opened from: what they are, and putting that right.
pub(super) fn files_panel(s: &State, w: f32) -> Option<El> {
    let (key, card) = s.manage.open.as_ref()?;
    // As the library has it now: it may have been changed here.
    let card = s.library.as_ref().and_then(|l| l.owned.iter().find(|c| c.key.strip_prefix("own-") == Some(key.as_str()))).unwrap_or(card);
    let wide = (w - 32.0).min(660.0);
    let files: Vec<&Value> = s.manage.files.as_ref().and_then(|f| f["parts"].as_array()).into_iter().flatten().flat_map(|p| p["files"].as_array().into_iter().flatten()).collect();
    let size: f64 = files.iter().filter_map(|f| f["size"].as_f64()).sum();
    let what = match (card.show, files.len()) { (_, 0) => String::new(), (true, 1) => "1 episode".into(), (true, n) => format!("{n} episodes"), (_, 1) => "1 file".into(), (_, n) => format!("{n} copies") };
    let mut name = col().grow(1.0).shrink().min_w(0.0).gap(5.0).child(label(card.title.clone(), 20.0, 700.0, c(INK)).wrap().max_lines(2));
    if !what.is_empty() { name = name.child(label(format!("{what}, {}", bytes_text(size)), 13.0, 400.0, white(0.6))); }
    if card.tmdb.is_none() { name = name.child(label("Not identified yet", 13.0, 600.0, c(0xF2C265))); }
    let head = row().w_full().gap(16.0).items_center().child(art(s, card.poster.as_deref(), "w185", el().w(56.0).h(84.0).clip_rounded(8.0).fill(white(0.08)))).child(name)
        .child(el().key("files-close").size(36.0, 36.0).radius(18.0).center().cursor(Cursor::Pointer).fill(white(0.08)).hover_fill(white(0.16)).help("Close").tv().on_press(|s: &mut State| s.close_files())
            .child(icon(&icons::CLOSE, 14.0).color(Color::WHITE)));
    let body = col().key("files-panel").w(wide).padding(if compact() { 16.0 } else { 22.0 }).gap(18.0).radius(20.0).max_h_frac(0.86).min_h(0.0).shrink().scroll(ScrollSpec::default())
        .child(head).child(opened(s, card.show, card.tmdb.is_some(), wide - if compact() { 32.0 } else { 44.0 }));
    let panel = crate::components::glass_sheet(body, 32.0, 0.62).role("dialog").label("Files").modal(true, |s: &mut State| s.close_files()).directional_focus().on_background_press(|_: &mut State| {});
    Some(el().key("files-shade").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(black(0.55)).instant_entrances().on_press(|s: &mut State| s.close_files())
        .child(col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().child(panel)))
}

/// The files, and what can be done about them.
fn opened(s: &State, show: bool, known: bool, w: f32) -> El {
    let m = &s.manage;
    let mut out = col().key("title-open").w_full().gap(14.0);
    if let Some(f) = &m.fix { return out.child(fixing(s, f, w)); }
    let Some(parts) = m.files.as_ref().and_then(|f| f["parts"].as_array()) else { return out.child(small("Loading…")) };
    if parts.is_empty() { return out.child(small("None of its files are in jaskTV’s own folders.")); }
    let here = cfg!(windows) && !m.server;
    let first = parts.first().and_then(|p| p["files"][0]["path"].as_str()).unwrap_or("").to_string();
    let mut acts = row().w_full().flex_wrap().gap(8.0).child(button("title-fix", if !known { "Choose what it is" } else if show { "Not this show?" } else { "Not this film?" }, |s, _| s.fix_all()));
    if here { acts = acts.child(button("title-folder", "Show in folder", move |s, _| s.show_in_folder(&first, false))); }
    // Each copy of a film has its own, beside it.
    if show || parts.len() == 1 { out = out.child(acts); }
    // A show in several parts (names that say different things), or a film's copies: each can be something else.
    for p in parts {
        let mut lines = col().w_full().gap(if show { 1.0 } else { 0.0 });
        if show && parts.len() > 1 {
            let id = str_of(p, "id").to_string();
            lines = lines.child(row().w_full().gap(10.0).items_center().pb(4.0).child(label(format!("Named “{}”", str_of(p, "guess")), 12.5, 600.0, white(0.7)).truncate().grow(1.0).shrink())
                .child(button(format!("part-fix-{id}"), "Not this show?", move |s, _| s.start_fix(Some(&id)))));
        }
        for f in p["files"].as_array().into_iter().flatten() {
            let which = match (f["season"].as_i64(), f["episode"].as_i64()) { (Some(0), Some(e)) => format!("Special {e}"), (Some(a), Some(b)) => format!("S{a} E{b}"), (Some(0), None) => "Special".into(), _ => String::new() };
            let name = f["title"].as_str().unwrap_or_else(|| str_of(f, "name"));
            let mut line = row().w_full().min_h(26.0).gap(12.0).items_center();
            if show { line = line.child(label(which, 12.0, 600.0, white(0.6)).w(68.0).truncate()); }
            line = line.child(if show { label(name, 12.5, 400.0, c(0xD8D8D8)).truncate().grow(1.0).shrink() } else { label(name, 12.5, 400.0, c(0xD8D8D8)).wrap().grow(1.0).shrink() })
                .child(label(bytes_text(f["size"].as_f64().unwrap_or(0.0)), 12.0, 400.0, white(0.5)));
            if !show && parts.len() > 1 {
                let (id, path) = (str_of(p, "id").to_string(), str_of(f, "path").to_string());
                if here { line = line.child(button(format!("copy-folder-{id}"), "Show in folder", move |s, _| s.show_in_folder(&path, false))); }
                line = line.py(4.0).child(button(format!("copy-fix-{id}"), "Not this film?", move |s, _| s.start_fix(Some(&id))));
            }
            lines = lines.child(line);
        }
        out = out.child(lines);
    }
    out
}

/// Choosing what something is, from TMDB's films or shows by that name.
fn fixing(s: &State, fix: &Fix, w: f32) -> El {
    let mut top = row().w_full().gap(10.0).items_center().child(text_field(&s.manage.name, "fix-name", if fix.show { "Name of the show" } else { "Name of the film" }, |s| &mut s.manage.name))
        .child(button("fix-search", "Search", |s, _| s.find_match()));
    if w > 420.0 { top = top.child(button("fix-cancel", "Cancel", |s, _| s.manage.fix = None)); }
    let mut out = col().w_full().gap(14.0).child(label(if fix.show { "Which show is it?" } else { "Which film is it?" }, 14.0, 600.0, c(INK))).child(top);
    if fix.manual {
        let ids = fix.ids.clone();
        out = out.child(row().w_full().gap(12.0).items_center().child(small("You chose what it is now.").shrink()).child(button("fix-undo", "Let jaskTV choose", move |s, _| { s.manage.fix = None; s.manage("unmatch", json!({ "ids": ids })); })));
    }
    out.child(match &s.manage.found {
        None => small("Looking on TMDB…"),
        Some(f) if f["error"].is_string() => small(str_of(f, "error")),
        Some(f) => match f["found"].as_array().filter(|l| !l.is_empty()) {
            None => small("Nothing by that name on TMDB. Try fewer words."),
            Some(list) => {
                let gap = 12.0;
                let across = ((w + gap) / (104.0 + gap)).floor().max(2.0);
                let each = ((w - gap * (across - 1.0)) / across).floor();
                row().w_full().flex_wrap().gap(gap).children(list.iter().map(|f| {
                    let (ids, tmdb, kind) = (fix.ids.clone(), str_of(f, "tmdb").to_string(), if fix.show { "episode" } else { "movie" });
                    col().key(format!("fix-to-{tmdb}")).w(each).gap(6.0).radius(10.0).cursor(Cursor::Pointer).hover_brightness(1.15).tv()
                        .on_press(move |s: &mut State| { s.manage.fix = None; s.manage("match", json!({ "ids": ids, "kind": kind, "tmdb": tmdb })); })
                        .child(art(s, f["poster"].as_str(), "w342", el().w(each).h(each * 1.5).clip_rounded(10.0).fill(white(0.08))))
                        .child(label(str_of(f, "title"), 12.5, 600.0, c(INK)).truncate())
                        .children(f["year"].as_str().map(|y| label(y, 12.0, 400.0, white(0.55))))
                }))
            }
        },
    })
}

/// What the server saved for your devices. This device's own are on the Library tab.
fn downloads(s: &State, v: &Value) -> Option<El> {
    let list = v["downloads"]["items"].as_array().filter(|l| !l.is_empty())?;
    let mut rows: Vec<El> = list.iter().map(|i| {
        let id = str_of(i, "id").to_string();
        let title = match (i["season"].as_i64(), i["episode"].as_i64()) { (Some(a), Some(b)) => format!("{} · S{a} E{b}", str_of(i, "title")), _ => str_of(i, "title").to_string() };
        let (got, size) = (i["got"].as_f64().unwrap_or(0.0), i["size"].as_f64().unwrap_or(0.0));
        let state = match str_of(i, "state") {
            "done" => bytes_text(size),
            "running" if size > 0.0 => format!("{} of {}", bytes_text(got), bytes_text(size)),
            "running" => format!("{} so far", bytes_text(got)),
            "failed" => i["error"].as_str().unwrap_or("It didn’t finish").to_string(),
            _ => "Waiting its turn".into(),
        };
        let asked = format!("download:{id}");
        if s.settings_remove.as_deref() == Some(asked.as_str()) {
            return setting(&format!("Delete {title}?"), Some("Its file is deleted from the server"), row().gap(8.0)
                .child(button(format!("download-keep-{id}"), "Cancel", |s, _| s.settings_remove = None))
                .child(main_button(format!("download-gone-{id}"), "Delete", move |s, _| { s.settings_remove = None; s.manage("download/remove", json!({ "id": id })); })));
        }
        let mut end = row().gap(8.0);
        if i["state"] == "failed" { let id = id.clone(); end = end.child(button(format!("download-retry-{id}"), "Try again", move |s, _| s.manage("download/retry", json!({ "id": id })))); }
        setting(&title, Some(&state), end.child(button(format!("download-keep-{id}"), "Delete", move |s, _| s.settings_remove = Some(asked.clone()))))
    }).collect();
    if let Some(free) = v["downloads"]["free"].as_f64().filter(|f| *f > 0.0) { rows.push(inset(small(format!("{} free in {}", bytes_text(free), str_of(&v["downloads"], "dir"))))); }
    Some(section("Saved on the server", rows))
}

/// The programs a server runs to find and play torrents.
fn services(v: &Value) -> Option<El> {
    let all = v["services"].as_object().filter(|o| !o.is_empty())?;
    let mut rows: Vec<El> = all.iter().map(|(k, one)| {
        let (name, does) = match k.as_str() { "prowlarr" => ("Prowlarr", "finds torrents"), "torrserver" => ("TorrServer", "plays them"), other => (other, "") };
        let does = if one["running"] == true { format!("Running, {does}") } else { "Not running".into() };
        let k = k.clone();
        setting(name, Some(&does), button(format!("restart-{k}"), "Restart", move |s, _| s.manage(&format!("restart/{k}"), json!({}))))
    }).collect();
    if let Some(n) = v["sites"].as_u64() {
        rows.push(setting(&match n { 0 => "No torrent sites".to_string(), 1 => "1 torrent site".into(), n => format!("{n} torrent sites") }, Some("The starter sites are tried, and those that work are kept"),
            button("starter-sites", "Add starter sites", |s, _| s.manage("trackers", json!({})))));
    }
    Some(section("Torrents", rows))
}

/// How this PC stands, in a line: under its name in the sidebar.
pub(super) fn pc_line(s: &State) -> String {
    let Some(p) = &s.pc else { return String::new() };
    let playing = p["playing"].as_array().map(Vec::as_slice).unwrap_or_default();
    let devices = p["devices"].as_array().map_or(0, Vec::len);
    if let Some(l) = p["looking"].as_str().filter(|l| !l.is_empty()) { return l.to_string(); }
    match (playing, devices) {
        ([one], _) => format!("{} is watching", str_of(one, "on")),
        ([_, ..], _) => format!("{} devices are watching", playing.len()),
        _ if p["account"] != true => "Not signed in".into(),
        _ if p["shared"] != true => "Only for this PC".into(),
        (_, 0) => "Ready for your TV and phone".into(),
        (_, 1) => "1 device connected".into(),
        (_, n) => format!("{n} devices connected"),
    }
}

/// What the sidebar's This PC opens: who uses it, what's in it, and the few things done from here.
pub(super) fn pc_panel(s: &State) -> El {
    let none = Value::Null;
    let p = s.pc.as_ref().unwrap_or(&none);
    let playing = p["playing"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut who = col().w_full().gap(10.0);
    let devices: Vec<&str> = p["devices"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    for d in &devices {
        let what = playing.iter().find(|x| x["on"] == *d).map_or("Connected".to_string(), |x| format!("Watching {}", str_of(x, "title")));
        who = who.child(row().w_full().gap(10.0).items_center().child(el().size(8.0, 8.0).radius(4.0).fill(c(0x7BD88F)))
            .child(col().grow(1.0).shrink().min_w(0.0).gap(1.0).child(label(*d, 13.5, 600.0, c(INK)).truncate()).child(label(what, 12.0, 400.0, c(DIM)).truncate())));
    }
    if devices.is_empty() {
        who = who.child(label(if p["account"] != true { "Sign in, and your TV and phone can play what’s on this PC." } else if p["shared"] != true { "Your TV and phone can’t use this PC: sharing is off." }
            else { "Open jaskTV on your TV or phone, and it finds this PC." }, 13.0, 400.0, c(DIM)).wrap());
    }
    let (films, shows) = (p["titles"]["films"].as_i64().unwrap_or(0), p["titles"]["shows"].as_i64().unwrap_or(0));
    let has = match (films, shows) { (0, 0) => "No films or shows of your own yet".into(), _ => format!("{films} film{} and {shows} show{}", if films == 1 { "" } else { "s" }, if shows == 1 { "" } else { "s" }) };
    let act = |key: &'static str, face: &'static rune::Icon, name: &str, go: fn(&mut State, &mut Tx)| row().key(key).w_full().h(38.0).radius(10.0).px(10.0).gap(12.0).items_center().cursor(Cursor::Pointer).hover_fill(white(0.09)).focusable(true).press_on_return().focus_fill(white(0.12))
        .on_press(move |s: &mut State, tx: &mut Tx| { s.pc_open = false; go(s, tx) }).child(icon(face, 17.0).color(c(0xC8C8C8))).child(label(name, 13.5, 500.0, c(INK)).truncate());
    glass_menu(col().key("pc-panel").anchored_fit("server", Side::Right, Align::End, 18.0).anchored_margin(12.0).w(300.0).padding(10.0).gap(8.0).radius(18.0), 32.0, 0.55)
        .role("dialog").label("This PC").modal(true, |s: &mut State| s.pc_open = false).on_background_press(|_: &mut State| {})
        .child(col().w_full().px(10.0).pt(8.0).pb(6.0).gap(14.0).child(label("This PC", 16.0, 700.0, Color::WHITE)).child(who))
        .child(el().mx(10.0).h(1.0).fill(white(0.09)))
        .child(col().w_full().px(10.0).pt(4.0).gap(8.0).child(label(p["looking"].as_str().filter(|l| !l.is_empty()).map_or(has, str::to_string), 13.0, 400.0, c(DIM)).truncate()))
        .child(col().w_full().child(act("pc-scan", &icons::SEARCH, "Look for new files", |s, _| s.manage("scan", json!({}))))
            .child(act("pc-library", &icons::SERVER, "Your library", |s, tx| s.select(Dest::Library, tx)))
            .child(act("pc-server", &icons::GEAR, "Server settings", |s, tx| s.open_settings(settings::Page::Server, tx))))
}
