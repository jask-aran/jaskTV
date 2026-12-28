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
    note: Option<String>,
    busy: bool,
    /// The folder being looked in, while one is chosen.
    folder: Option<Value>,
    path: TextEdit,
    /// What wasn't identified, and what was looked for.
    unknown: Option<Value>,
    titles: Option<Value>,
    look: TextEdit,
    /// The title whose match is being chosen, and what TMDB has by that name.
    fix: Option<Value>,
    found: Option<Value>,
    name: TextEdit,
}

impl Default for Manage {
    fn default() -> Self {
        Manage { server: false, here: None, there: None, asked: 0, due: 0.0, note: None, busy: false, folder: None, path: TextEdit::new(""),
            unknown: None, titles: None, look: TextEdit::new(""), fix: None, found: None, name: TextEdit::new("") }
    }
}

impl Manage {
    /// The page is turned to: it's asked for anew.
    pub(crate) fn opened(&mut self) { *self = Manage { server: self.server, here: self.here.take(), there: self.there.take(), asked: self.asked + 1, ..Default::default() }; }

    /// Back closes what's open on the page first.
    pub(crate) fn back(&mut self) -> bool { self.fix.take().is_some() | self.folder.take().is_some() }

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
        let every = if moving { 2.0 } else { 20.0 };
        if now >= self.manage.due {
            self.manage.due = now + every;
            self.load_manage();
        }
        tx.wake_after(std::time::Duration::from_secs_f64((self.manage.due - now).clamp(0.2, every)));
    }

    fn load_manage(&mut self) {
        // This device's own answer also says whether there's a server.
        net::get(&self.handle, "/api/manage", |s: &mut State, r: Result<Value, String>, _| {
            let v = r.unwrap_or_else(|_| json!({ "error": "This server needs updating before its library can be managed here." }));
            // Nothing to manage on this device: the server's is the one to show.
            if v["app"] == true && v["folders_here"] != true && v["server"].is_string() && !s.manage.server { s.manage.here = Some(v); s.show_library_of(true); return; }
            s.manage.here = Some(v);
        });
        let asked = self.manage.asked;
        if self.manage.server {
            net::get(&self.handle, "/api/manage?server=1", move |s: &mut State, r: Result<Value, String>, _| {
                if s.manage.asked == asked { s.manage.there = Some(r.unwrap_or_else(|_| json!({ "error": "The home server didn't answer." }))); }
            });
        }
        let path = self.manage.path("/titles");
        net::get(&self.handle, &path, move |s: &mut State, r: Result<Value, String>, _| {
            if let (true, Ok(v)) = (s.manage.asked == asked, r) { if v["titles"].is_array() { s.manage.unknown = Some(v); } }
        });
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
        net::post_then(&self.handle, &path, body.to_string(), move |s: &mut State, r, tx| {
            s.manage.busy = false;
            if s.manage.asked != asked { return; }
            let v = r.unwrap_or_else(|_| json!({ "error": "That took too long to answer. It may still be done in a moment." }));
            s.manage.note = v["error"].as_str().or(v["note"].as_str()).map(str::to_string);
            s.manage.due = 0.0;
            tx.wake_after(std::time::Duration::from_millis(50));
            if !s.manage.look.text.trim().is_empty() { s.look_in_library(); }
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

    fn look_in_library(&mut self) {
        let q = self.manage.look.text.trim().to_string();
        if q.is_empty() { self.manage.titles = None; return; }
        let (at, asked) = (self.manage.path(&format!("/titles?q={}", enc(&q))), self.manage.asked);
        net::get(&self.handle, &at, move |s: &mut State, r: Result<Value, String>, _| {
            if s.manage.asked == asked && s.manage.look.text.trim() == q { s.manage.titles = r.ok().filter(|v| v["titles"].is_array()); }
        });
    }

    fn start_fix(&mut self, title: Value) {
        self.manage.name = TextEdit::new(str_of(&title, "guess"));
        self.manage.fix = Some(title);
        self.find_match();
    }

    fn find_match(&mut self) {
        let Some(t) = &self.manage.fix else { return };
        let (id, show, q) = (str_of(t, "id").to_string(), t["show"] == true, self.manage.name.text.trim().to_string());
        if q.is_empty() { return; }
        self.manage.found = None;
        let at = self.manage.path(&format!("/find?show={}&q={}", u8::from(show), enc(&q)));
        net::get(&self.handle, &at, move |s: &mut State, r: Result<Value, String>, _| {
            if s.manage.fix.as_ref().is_some_and(|t| str_of(t, "id") == id) && s.manage.name.text.trim() == q {
                s.manage.found = Some(r.unwrap_or_else(|_| json!({ "error": "TMDB didn’t answer. Try again in a moment." })));
            }
        });
    }
}

/// How the library stands, under the page's name in a phone's list.
pub(super) fn now_line(s: &State) -> Option<String> { s.manage.state().filter(|v| v["error"].is_null()).map(counted) }

fn counted(v: &Value) -> String {
    let (files, matched) = (v["files"].as_i64().unwrap_or(0), v["matched"].as_i64().unwrap_or(0));
    match files { 0 => "No films or shows yet".into(), 1 => "1 file".into(), _ if matched == files => format!("{files} files, all identified"), _ => format!("{files} files, {matched} identified") }
}

pub(super) fn page(s: &State, w: f32) -> Vec<El> {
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
    if let Some(n) = &m.note {
        out.push(row().key("library-note").w_full().radius(12.0).px(14.0).py(10.0).gap(10.0).items_center().fill(white(0.08))
            .child(icon(&icons::INFO, 17.0).color(white(0.7))).child(label(n.clone(), 13.0, 500.0, c(INK)).wrap().grow(1.0).shrink()));
    }
    let Some(v) = m.state() else { out.push(card(vec![inset(small("Loading…"))])); return out };
    if let Some(e) = v["error"].as_str() { out.push(card(vec![setting(e, None, button("library-again", "Try again", |s, _| s.manage.due = 0.0))])); return out; }
    if let Some(t) = &m.fix { out.push(fixing(s, t, w)); return out; }
    out.push(folders(s, v));
    if v["tmdb"] == false {
        out.push(card(vec![setting("Films and shows can’t be identified yet", Some("That needs a TMDB key, which is free"),
            button("library-tmdb", "Add a key", |s, tx| s.show_settings_page(Some(settings::Page::Sources), tx)))]));
    }
    if v["files"].as_i64().unwrap_or(0) > 0 { out.extend(matches(s)); }
    if let Some(d) = downloads(s, v) { out.push(d); }
    if let Some(d) = services(v) { out.push(d); }
    out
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
        setting(&path, Some(kind), button(format!("folder-keep-{path}"), "Remove", move |s, _| s.settings_remove = Some(id.clone())))
    }).collect();
    match &m.folder {
        Some(at) => rows.push(choosing(s, at)),
        None => rows.push(setting(if list.is_empty() { "No folders yet" } else { "Another folder" }, list.is_empty().then_some("Films and shows in it join the rest of jaskTV"),
            main_or_plain(list.is_empty(), "folder-add", "Add a folder", |s, _| s.open_folder(String::new())))),
    }
    if !list.is_empty() {
        let scanned = v["scanned"].as_i64().unwrap_or(0);
        let (now, scanning) = (counted(v), v["scanning"] == true);
        let sub = if scanning { Some(match str_of(v, "progress") { "" => "Looking through the folders…", p => p }.to_string()) }
            else { ago(scanned / 1000).map(|t| format!("Last looked {t}. It looks again every half hour.")) };
        rows.push(setting(&now, sub.as_deref(), if scanning { el() } else { button("library-scan", "Look now", |s, _| s.manage("scan", json!({}))) }));
    }
    let mut rows = section("Folders", rows);
    // Said once there's something it applies to.
    if v["app"] == true && !list.is_empty() { rows = rows.child(small("These play in jaskTV on this PC. For your TV and phone, add them to your home server.").pl(4.0)); }
    rows
}

fn main_or_plain(main: bool, key: &'static str, text: &str, press: fn(&mut State, &mut Tx)) -> El { if main { main_button(key, text, press) } else { button(key, text, press) } }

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

/// A film or show of the library, with its match to change.
fn title_row(t: &Value) -> El {
    let (known, show, files) = (t["known"] == true, t["show"] == true, t["files"].as_i64().unwrap_or(1));
    let path = str_of(t, "path");
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
    let name = match t["year"].as_i64() { Some(y) => format!("{} ({y})", str_of(t, "title")), None => str_of(t, "title").to_string() };
    let sub = if show { format!("{files} episode{}", if files == 1 { "" } else { "s" }) } else { file.to_string() };
    let key = format!("fix-{}", str_of(t, "id"));
    let t = t.clone();
    setting(&name, Some(&sub), button(key, if known { "Change" } else { "Choose" }, move |s, _| s.start_fix(t.clone())))
}

fn matches(s: &State) -> Vec<El> {
    let m = &s.manage;
    let mut out = Vec::new();
    if let Some(u) = m.unknown.as_ref().filter(|u| u["titles"].as_array().is_some_and(|l| !l.is_empty())) {
        let list = u["titles"].as_array().unwrap();
        let all = u["all"].as_u64().unwrap_or(0) as usize;
        let mut rows: Vec<El> = list.iter().map(title_row).collect();
        if all > list.len() { rows.push(inset(small(format!("And {} more, as these are done.", all - list.len())))); }
        out.push(section("Not identified", rows));
    }
    let mut rows = vec![entry(text_field(&m.look, "library-look", "A title or file name", |s| &mut s.manage.look), button("library-find", "Find", |s, _| s.look_in_library()))];
    if let Some(list) = m.titles.as_ref().and_then(|t| t["titles"].as_array()) {
        if list.is_empty() { rows.push(inset(small("Nothing by that name in this library."))); }
        rows.extend(list.iter().map(title_row));
    }
    out.push(section("Shown as the wrong film or show?", rows));
    out
}

/// Choosing what a film or show is, from TMDB's by that name.
fn fixing(s: &State, t: &Value, w: f32) -> El {
    let (show, id) = (t["show"] == true, str_of(t, "id").to_string());
    let path = str_of(t, "path");
    let mut rows = vec![setting(&format!("What is “{}”?", str_of(t, "guess")), Some(path), button("fix-cancel", "Cancel", |s, _| s.manage.fix = None)),
        entry(text_field(&s.manage.name, "fix-name", if show { "Name of the show" } else { "Name of the film" }, |s| &mut s.manage.name), button("fix-search", "Search", |s, _| s.find_match()))];
    if t["manual"] == true {
        let id = id.clone();
        rows.push(setting("You chose this one yourself", None, button("fix-undo", "Let jaskTV choose", move |s, _| { s.manage.fix = None; s.manage("unmatch", json!({ "id": id })); })));
    }
    rows.push(inset(match &s.manage.found {
        None => small("Looking on TMDB…"),
        Some(f) if f["error"].is_string() => small(str_of(f, "error")),
        Some(f) => match f["found"].as_array().filter(|l| !l.is_empty()) {
            None => small("Nothing by that name on TMDB. Try fewer words."),
            Some(list) => {
                let (gap, inner) = (12.0, w - 32.0);
                let across = ((inner + gap) / (112.0 + gap)).floor().max(2.0);
                let each = ((inner - gap * (across - 1.0)) / across).floor();
                row().w_full().flex_wrap().gap(gap).children(list.iter().map(|f| {
                    let (id, tmdb, kind) = (id.clone(), str_of(f, "tmdb").to_string(), if show { "episode" } else { "movie" });
                    col().key(format!("fix-to-{tmdb}")).w(each).gap(6.0).cursor(Cursor::Pointer).hover_brightness(1.15)
                        .on_press(move |s: &mut State| { s.manage.fix = None; s.manage("match", json!({ "id": id, "kind": kind, "tmdb": tmdb })); })
                        .child(art(s, f["poster"].as_str(), "w342", el().w(each).h(each * 1.5).clip_rounded(10.0).fill(white(0.08))))
                        .child(label(str_of(f, "title"), 12.5, 600.0, c(INK)).truncate())
                        .children(f["year"].as_str().map(|y| label(y, 12.0, 400.0, white(0.55))))
                }))
            }
        },
    }));
    card(rows)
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
