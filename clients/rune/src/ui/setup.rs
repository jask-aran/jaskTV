//! The first screen, and adding something to watch from without leaving it: choose a source, fill it in, see what came of
//! it, start watching. The first time it's there until any way out of it is taken (`Prefs::welcomed`); later, Home's Add a
//! source opens it again.
use super::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Step {
    Choose,
    Playlist,
    Addon,
    Server(crate::model::ServerKind),
    /// What was added, by its step, and what has come of it.
    Added(Added),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Added { Playlist, Addon, Mdblist, Server(crate::model::ServerKind) }

struct Sizes { k: f32, phone: bool, short: bool, wide: f32, gap: f32 }

fn sizes(w: f32, h: f32) -> Sizes {
    let (tv, phone, short) = (on_tv(), !on_tv() && w < 560.0, h < 620.0);
    let k = if tv { 0.85 } else { 1.0 };
    Sizes { k, phone, short, wide: if phone { (w - 48.0).max(240.0) } else { (620.0 * k).min(w - 48.0) }, gap: if short { 16.0 } else { 26.0 } * k }
}

pub(super) fn page(s: &State, w: f32, h: f32) -> El {
    let z = sizes(w, h);
    let inside = match s.setup {
        None | Some(Step::Choose) => choose(s, &z),
        Some(Step::Playlist) => playlist(s, &z),
        Some(Step::Addon) => addon(s, &z),
        Some(Step::Server(kind)) => server(s, &z, kind),
        Some(Step::Added(what)) => added(s, &z, what),
    };
    let back = matches!(s.setup, Some(step) if !matches!(step, Step::Added(_))).then(|| glass_circle(&icons::BACK, &crate::ui::shortcuts::hint(crate::t!("Back"), crate::ui::shortcuts::Do::Close), if on_tv() { 39.0 } else { 46.0 }).key("setup-back")
        .absolute(if on_tv() { TV_INSET } else { 20.0 }, if on_tv() { TV_TOP_PAD } else { status_bar() + 20.0 }).tv().on_press(|s: &mut State, tx: &mut Tx| { s.setup_back(tx); }));
    el().key("welcome").w_full().h_full().fill(c(CANVAS))
        .child(col().key("welcome-scroll").w_full().h_full().scroll(ScrollSpec { stick_bottom: false })
            .child(match matches!(s.setup, Some(Step::Playlist | Step::Addon | Step::Server(_))).then(|| by_phone(s, &z)).flatten() {
                Some(phone) => row().w_full().min_h(h).py(24.0).items_center().justify_center().gap(40.0).child(col().items_center().gap(z.gap).children(inside)).child(phone),
                None => col().w_full().min_h(h).py(24.0).items_center().justify_center().gap(z.gap).children(inside),
            }))
        .children(back)
}

fn wide_button(key: &'static str, words: &str, z: &Sizes, press: fn(&mut State, &mut Tx)) -> El {
    row().key(key).w(if z.phone { z.wide } else { 300.0 * z.k }).h(54.0 * z.k).radius(27.0 * z.k).center().cursor(Cursor::Pointer).fill(white(0.96)).hover_fill(Color::WHITE).press_fill(white(0.82)).tv()
        .on_press(move |s: &mut State, tx: &mut Tx| press(s, tx)).child(label(words, 16.0 * z.k, 700.0, Color::BLACK)).feels(Feel::Press)
}

fn quiet_button(key: &'static str, words: &str, z: &Sizes, press: fn(&mut State, &mut Tx)) -> El {
    el().key(key).h(44.0 * z.k).px(22.0).radius(22.0 * z.k).center().cursor(Cursor::Pointer).hover_fill(white(0.08)).press_fill(white(0.14)).tv()
        .on_press(move |s: &mut State, tx: &mut Tx| press(s, tx)).child(label(words, 15.0 * z.k, 600.0, white(0.8)))
}

fn heading(words: &str, z: &Sizes) -> El { label(words, 24.0 * z.k, 700.0, c(INK)).wrap().align(Align::Center).max_w(z.wide) }

/// Log in (which signs up too), add one of the sources, or go in to what is free to watch.
fn choose(s: &State, z: &Sizes) -> Vec<El> {
    let k = z.k;
    let mark_w = if z.phone { 216.0 } else { 280.0 * k };
    let mark_h = mark_w * icons::WORDMARK_TALL;
    let mark = el().w(mark_w).h(mark_h).clip_corners([0.0; 4]).child(icon(&icons::WORDMARK, mark_w).color(c(0xF4F4F4)).pin(Some(0.0), Some((mark_h - mark_w) / 2.0), None, None));
    let log_in = wide_button("welcome-signin", crate::t!("Log in to zedTV"), z, |s, tx| { s.open_sign_in(); tx.focus_when_shown(if on_tv() { "signin-back" } else { "sign-in" }, true); });
    // Logged in already, or here to add something: only that is left to choose.
    let again = s.setup == Some(Step::Choose);
    let only_sources = again || s.wants_source() || s.in_account();
    let source = |key: &'static str, name: &'static str, face: &'static rune::Icon, press: fn(&mut State, &mut Tx)| {
        let gap = 12.0;
        let each = ((z.wide - if z.phone { gap } else { 3.0 * gap }) / if z.phone { 2.0 } else { 4.0 }).floor();
        glass(col().key(key).w(each).h(if z.short { 92.0 } else { 116.0 } * k).radius(20.0 * k).gap(12.0 * k).center().cursor(Cursor::Pointer).tv().on_press(move |s: &mut State, tx: &mut Tx| press(s, tx))
            .child(icon(face, 26.0 * k).color(Color::WHITE)).child(label(name, 14.0 * k, 600.0, Color::WHITE)), 24.0, 0.42)
    };
    let sources = [
        { let p = source("welcome-playlist", "IPTV", &icons::LIVE, |s, tx| s.set_up(Step::Playlist, tx)); if only_sources { p.tv_first() } else { p } },
        source("welcome-addon", "Stremio", &icons::PLUS, |s, tx| s.set_up(Step::Addon, tx)),
        source("welcome-jellyfin", "Jellyfin", &icons::LIBRARY, |s, tx| s.set_up(Step::Server(crate::model::ServerKind::Jellyfin), tx)),
        source("welcome-emby", "Emby", &icons::LIBRARY, |s, tx| s.set_up(Step::Server(crate::model::ServerKind::Emby), tx)),
        source("welcome-silo", "Silo", &icons::LIBRARY, |s, tx| s.set_up(Step::Server(crate::model::ServerKind::Silo), tx)),
        source("welcome-plex", "Plex", &icons::SERVER, |s, tx| s.set_up(Step::Server(crate::model::ServerKind::Plex), tx)),
        // On a computer, its own films and shows. Elsewhere those are on a server.
        if s.keeps_library() { source("welcome-files", crate::t!("Your files"), &icons::FOLDER, |s, tx| { s.set_up_done(); s.open_settings(settings::Page::Library, tx); }) }
        else { source("welcome-server", crate::t!("zedTV server"), &icons::SERVER, |s, tx| { s.set_up_done(); s.open_settings(settings::Page::Server, tx); }) },
    ];
    let mut out = vec![mark.mb(z.gap * 0.6)];
    if !only_sources { out.push(log_in.tv_first()); }
    out.push(if only_sources { label(crate::t!("Where do you watch from?"), 19.0 * k, 700.0, c(INK)) } else { label(crate::t!("or add a source"), 13.5 * k, 500.0, c(DIM)) });
    out.push(row().w(z.wide).gap(12.0).flex_wrap().children(sources));
    if !again {
        let free = s.free.as_ref().is_some_and(|f| !f.channels.is_empty() || !f.films.is_empty());
        out.push(quiet_button("welcome-skip", if free { crate::t!("Watch what’s free") } else { crate::t!("Enter zedTV") }, z, |s, tx| s.set_up_enter(tx)));
    }
    out
}

/// What a form was refused for, or that it's being checked.
fn said(note: Option<&String>, busy: bool, z: &Sizes) -> El {
    let words = if busy { crate::t!("Checking…") } else { note.map_or("", String::as_str) };
    let ink = if busy { c(DIM) } else { c(0xFF9A8A) };
    row().key("setup-said").w(z.wide.min(440.0)).min_h(20.0).gap(10.0).items_center().justify_center().children(busy.then(|| syncing::ring(16.0)))
        .child(label(words, 14.0 * z.k, 500.0, ink).wrap().align(Align::Center).shrink())
}

fn fields(z: &Sizes, all: Vec<El>) -> El { col().w(z.wide.min(440.0)).gap(10.0).children(all.into_iter().map(|f| row().w_full().child(f))) }

fn playlist(s: &State, z: &Sizes) -> Vec<El> {
    let kind = s.pl_kind;
    let mut all = vec![text_field(&s.pl_url, "pl-url", match kind { 1 => "https://example.com/list.m3u", 2 => "http://portal.example:8080", _ => "http://provider.example:8000" }, |s| &mut s.pl_url)];
    match kind {
        1 => {}
        2 => all.push(text_field(&s.pl_mac, "pl-mac", crate::t!("MAC address (AA:BB:CC:DD:EE:FF)"), |s| &mut s.pl_mac)),
        _ => {
            all.push(text_field(&s.pl_user, "pl-user", crate::t!("Xtream username"), |s| &mut s.pl_user));
            all.push(text_field(&s.pl_pass, "pl-pass", crate::t!("Xtream password"), |s| &mut s.pl_pass));
        }
    }
    let mut out = vec![heading(crate::t!("Add your IPTV provider"), z),
        segmented("pl-kind", &["Xtream", "M3U", "Stalker"], kind as usize, |s, i, tx| { s.pl_kind = i as u8; s.playlist_note = None; s.stir(tx); }), fields(z, all)];
    if kind == 0 { out.push(label(crate::t!("One long link with the login in it works too: paste it as the address."), 13.0 * z.k, 400.0, c(DIM)).wrap().align(Align::Center).max_w(z.wide.min(440.0))); }
    out.push(said(s.playlist_note.as_ref(), s.playlist_busy, z));
    out.push(wide_button("setup-add", crate::t!("Add"), z, |s, _| s.add_playlist()));
    out
}

fn addon(s: &State, z: &Sizes) -> Vec<El> {
    vec![heading(crate::t!("Add a Stremio add-on"), z), fields(z, vec![text_field(&s.addon_edit, "addon-address", "https://…/manifest.json", |s| &mut s.addon_edit)]),
        said(s.addon_note.as_ref(), s.addon_busy, z),
        wide_button("setup-add", crate::t!("Add"), z, |s, _| { let address = s.addon_edit.text.trim().to_string(); s.addon_action("add", serde_json::json!({ "address": address })); })]
}

fn server(s: &State, z: &Sizes, kind: crate::model::ServerKind) -> Vec<El> {
    if let Some((_, v)) = s.server_pending.as_ref().filter(|(k, _)| *k == kind) {
        let code = v["code"].as_str().unwrap_or("");
        let instructions = v["instructions"].as_str().filter(|t| !t.trim().is_empty()).map(str::to_string)
            .unwrap_or_else(|| crate::tf!("chrome.codeWhereSignedIn", "kind" => kind.label()));
        let mut out = vec![heading(crate::t!("Quick Connect"), z), label(code.to_string(), 40.0 * z.k, 700.0, c(INK)).key("server-code"),
            label(instructions, 14.0 * z.k, 400.0, c(DIM)).wrap().align(Align::Center).max_w(z.wide)];
        if let Some(url) = v["activate"].as_str().filter(|u| !u.trim().is_empty()) {
            out.push(label(url.to_string(), 13.0 * z.k, 400.0, c(DIM)).wrap().align(Align::Center).max_w(z.wide));
            if on_tv() {
                let qr = qr_rows_cached(url);
                if !qr.is_empty() { out.push(qr_block_sized(qr.as_slice(), 110.0)); }
            }
        }
        out.push(quiet_button("setup-cancel", crate::t!("Cancel"), z, |s, _| { let k = s.server_kind; s.server_action(k, "quick-cancel"); }).tv_first());
        return out;
    }
    let mut all = vec![text_field(&s.server_address, kind.address_key(), match kind {
        crate::model::ServerKind::Jellyfin | crate::model::ServerKind::Emby => "http://server:8096",
        crate::model::ServerKind::Silo => "https://silo.example",
        crate::model::ServerKind::Plex => "http://server:32400",
    }, |s| &mut s.server_address)];
    if kind.plex() {
        all.push(text_field(&s.server_token, "plex-token", crate::t!("Plex token"), |s| &mut s.server_token));
    } else {
        all.push(text_field(&s.server_user, kind.user_key(), if kind == crate::model::ServerKind::Silo { crate::t!("Username # profile") } else { crate::t!("Username") }, |s| &mut s.server_user));
        all.push(text_field(&s.server_password, kind.password_key(), if kind == crate::model::ServerKind::Silo { crate::t!("Password # PIN") } else { crate::t!("Password") }, |s| &mut s.server_password));
    }
    let mut out = vec![heading(&crate::tf!("chrome.connectKind", "kind" => kind.label()), z)];
    if kind == crate::model::ServerKind::Jellyfin {
        let found = s.server_found.iter().enumerate().filter_map(|(i, f)| {
            let address = f["address"].as_str()?.to_string();
            Some(button(format!("jellyfin-found-{i}"), f["name"].as_str().unwrap_or("Jellyfin"), move |s, _| s.server_address = rune::TextEdit::new(address.clone())))
        });
        out.push(row().w(z.wide.min(440.0)).gap(8.0).flex_wrap().justify_center().child(button("jellyfin-discover", crate::t!("Find servers here"), |s, _| s.discover_servers())).children(found));
    }
    out.push(fields(z, all));
    out.push(said(s.server_note.as_ref(), s.server_busy, z));
    if kind.plex() {
        out.push(wide_button("setup-add", crate::t!("Connect"), z, |s, _| s.server_action(crate::model::ServerKind::Plex, "connect")));
    } else {
        out.push(wide_button("setup-add", crate::t!("Sign in"), z, |s, _| { let k = s.server_kind; s.server_action(k, "password"); }));
        if kind.quick_connect() {
            let key = if kind == crate::model::ServerKind::Jellyfin { "jellyfin-quick" } else { "server-quick" };
            out.push(quiet_button(key, crate::t!("Use Quick Connect"), z, |s, _| { let k = s.server_kind; s.server_action(k, "quick-start"); }));
        }
    }
    out
}

/// "4,200"
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    digits.char_indices().fold(String::new(), |mut out, (i, d)| { if i > 0 && (digits.len() - i).is_multiple_of(3) { out.push(','); } out.push(d); out })
}

/// The playlist added last, as far as this device knows.
fn newest(s: &State) -> Option<&crate::model::PlaylistRow> {
    let all = s.playlists.as_ref()?;
    all.iter().find(|p| Some(&p.uid) == s.playlist_added.as_ref())
}

fn added(s: &State, z: &Sizes, what: Added) -> Vec<El> {
    // (what it is, how many, whether it's still coming)
    let line = |name: &str, n: Option<usize>| row().w(z.wide.min(360.0)).h(34.0).items_center()
        .child(label(name, 15.0 * z.k, 500.0, c(INK)).grow(1.0))
        .child(match n { Some(n) => label(thousands(n), 15.0 * z.k, 650.0, c(INK)), None => syncing::ring(18.0) });
    let mut out = Vec::new();
    let mut lines = col().key("setup-came");
    let mut problem = None;
    match what {
        Added::Playlist => {
            let p = newest(s);
            out.push(heading(&p.map_or(crate::t!("Added").to_string(), |p| crate::tf!("chrome.addedName", "name" => &p.name)), z));
            if let Some(p) = p {
                problem = p.problem.clone();
                let stuck = problem.is_some();
                if p.channels.is_some() || !stuck { lines = lines.child(line(crate::t!("Channels"), p.channels)); }
                if p.kind == "XTREAM" {
                    if p.films.is_some() || !stuck { lines = lines.child(line(crate::t!("Movies"), p.films)); }
                    if p.shows.is_some() || !stuck { lines = lines.child(line(crate::t!("Shows"), p.shows)); }
                }
            }
        }
        Added::Addon => out.push(heading(crate::t!("Your add-on is added"), z)),
        Added::Mdblist => out.push(heading(crate::t!("Your MDBList key is saved"), z)),
        Added::Server(kind) => out.push(heading(&crate::tf!("chrome.kindConnected", "kind" => kind.label()), z)),
    }
    out.push(lines);
    if let Some(why) = problem { out.push(label(crate::tf!("chrome.addedProblem", "why" => &why), 14.0 * z.k, 500.0, c(0xFF9A8A)).wrap().align(Align::Center).max_w(z.wide.min(440.0))); }
    out.push(wide_button("setup-start", crate::t!("Start watching"), z, |s, tx| s.set_up_enter(tx)).tv_first());
    let mut more = row().gap(6.0).flex_wrap().justify_center().child(quiet_button("setup-another", crate::t!("Add another"), z, |s, tx| s.set_up(Step::Choose, tx)));
    if what == Added::Playlist { more = more.child(quiet_button("setup-sports", crate::t!("Choose your sports"), z, |s, tx| { s.set_up_done(); s.select(Dest::Live, tx); live::sport::open_choose(s, tx); })); }
    if !s.in_account() { more = more.child(quiet_button("setup-signin", crate::t!("Log in to have it on every device"), z, |s, tx| { s.set_up_done(); s.open_sign_in(); tx.focus_when_shown(if on_tv() { "signin-back" } else { "sign-in" }, true); })); }
    out.push(more);
    out
}

/// Beside a TV's form: the same form on a phone, which is easier to type on.
fn by_phone(s: &State, z: &Sizes) -> Option<El> {
    if !on_tv() { return None; }
    let form = s.phone_form_name();
    let v = s.phone_form_now(form)?;
    let rows: Vec<String> = v["qr"].as_array()?.iter().filter_map(|r| r.as_str().map(str::to_owned)).collect();
    if rows.is_empty() { return None; }
    Some(col().key("setup-phone").items_center().gap(12.0).child(qr_block_sized(&rows, 150.0))
        .child(label(crate::t!("Or scan this to type on your phone"), 13.0 * z.k, 500.0, c(DIM)).wrap().align(Align::Center).max_w(190.0)))
}

impl State {
    /// Which phone page the open TV form needs, or "close" when there is none.
    pub(crate) fn phone_form_name(&self) -> &'static str {
        match self.setup {
            Some(Step::Playlist) => "xtream",
            Some(Step::Addon) => "addon",
            Some(Step::Server(kind)) => kind.origin(),
            None if self.dest == Dest::Settings && self.adding_playlist && self.settings_page == Some(settings::Page::Sources) => "xtream",
            None if self.dest == Dest::Settings => match self.settings_form {
                Some("mdblist") => "mdblist",
                Some("addon") => "addon",
                Some(form) => crate::model::ServerKind::parse(form).map_or("close", |kind| kind.origin()),
                None => "close",
            },
            _ => "close",
        }
    }

    /// The stored phone page while it is for `form` and the request core is answering now.
    pub(crate) fn phone_form_now(&self, form: &str) -> Option<&serde_json::Value> {
        let (tagged, generation) = self.phone_form_tag?;
        if tagged != form || generation != self.phone_form_gen || self.phone_form_name() != form { return None; }
        self.phone_form.as_ref()
    }

    /// True when the reply added nothing, or what was added came from the page for the form now requested.
    fn phone_form_added_matches(&self, v: &serde_json::Value) -> bool {
        let added = &v["added"];
        added.is_null() || added["form"].as_str() == Some(self.phone_form_name())
    }

    /// Keeps core's page for a phone open for as long as a TV's form is, and goes on when it was filled in there.
    pub(crate) fn follow_phone_form(&mut self, now: f64, tx: &mut Tx) {
        let form = self.phone_form_name();
        let form = if on_tv() && !self.show_sign_in { form } else { "close" };
        if form == "close" {
            let was_open = self.phone_form_asked.is_some_and(|f| f != "close");
            let had = self.phone_form.take().is_some() | self.phone_form_tag.take().is_some();
            if self.phone_form_asked != Some("close") || had {
                self.phone_form_asked = Some("close");
                self.phone_form_gen = self.phone_form_gen.wrapping_add(1);
            }
            if was_open || had { crate::net::post_then(&self.handle, "/api/phone-form/close", "{}".into(), |_: &mut State, _, _| {}); }
            return;
        }
        let fresh = self.phone_form_asked != Some(form);
        if fresh {
            self.phone_form_asked = Some(form);
            self.phone_form = None;
            self.phone_form_tag = None;
            self.phone_form_gen = self.phone_form_gen.wrapping_add(1);
        }
        tx.wake_after(std::time::Duration::from_secs(1));
        if !fresh && now - self.phone_form_at < 1.0 { return; }
        self.phone_form_at = now;
        let generation = self.phone_form_gen;
        crate::net::post_then_if(&self.handle, &format!("/api/phone-form/{form}"), "{}".into(), move |s: &mut State, r, tx| {
            s.phone_form_reply(form, generation, r, tx)
        });
    }

    /// Takes a phone-form answer only while it is for the form still on screen and the request is current.
    /// True when the page or the screen it leads to changed; a poll bringing the same page changes nothing.
    pub(crate) fn phone_form_reply(&mut self, form: &'static str, generation: u64, r: Result<serde_json::Value, String>, tx: &mut Tx) -> bool {
        let Ok(v) = r else { return false };
        if generation != self.phone_form_gen || self.phone_form_name() != form || !self.phone_form_added_matches(&v) { return false; }
        let changed = self.phone_form_tag != Some((form, generation)) || self.phone_form.as_ref() != Some(&v) || !v["added"].is_null();
        self.phone_form_tag = Some((form, generation));
        self.phone_form_came(v, tx);
        changed
    }

    fn phone_form_came(&mut self, v: serde_json::Value, tx: &mut Tx) {
        if !self.phone_form_added_matches(&v) { return; }
        let tag = (self.phone_form_name(), self.phone_form_gen);
        let added = v["added"]["what"].as_str();
        let in_setup = matches!(self.setup, Some(Step::Playlist | Step::Addon | Step::Server(_)));
        let from_settings = self.dest == Dest::Settings
            && ((self.adding_playlist && self.settings_page == Some(settings::Page::Sources))
                || self.settings_form.as_deref().is_some_and(|f| matches!(f, "mdblist" | "addon") || crate::model::ServerKind::parse(f).is_some()));
        if !in_setup && !from_settings && added != Some("mdblist") { return; }
        let what = match added {
            Some("playlist") => Added::Playlist,
            Some("addon") => Added::Addon,
            Some("mdblist") => Added::Mdblist,
            Some(name) => match crate::model::ServerKind::parse(name) { Some(kind) => Added::Server(kind), None => { self.phone_form = Some(v); self.phone_form_tag = Some(tag); return } },
            None => { self.phone_form = Some(v); self.phone_form_tag = Some(tag); return }
        };
        if what == Added::Playlist { self.playlist_added = v["added"]["uid"].as_str().map(str::to_owned); }
        self.phone_form = Some(v);
        self.phone_form_tag = Some(tag);
        // It may have been open on the field the phone filled in.
        if self.tv_keys { self.close_tv_keyboard(); }
        self.server_pending = None;
        // The page may have switched tabs, so every Settings form it could have been opened for is done.
        self.settings_form = None;
        self.adding_playlist = false;
        match what {
            Added::Playlist => {
                self.pl_name = rune::TextEdit::new("");
                self.pl_url = rune::TextEdit::new("");
                self.pl_user = rune::TextEdit::new("");
                self.pl_pass = rune::TextEdit::new("").secure();
                self.pl_mac = rune::TextEdit::new("");
                self.playlist_note = Some(crate::t!("Playlist added. Its lists are loading.").into());
                self.server_note = None;
            }
            Added::Addon => {
                self.addon_edit = rune::TextEdit::new("");
                self.addon_note = None;
                self.server_note = None;
            }
            Added::Server(kind) => {
                self.server_password = rune::TextEdit::new("").secure();
                self.server_token = rune::TextEdit::new("").secure();
                self.server_note = Some(crate::tf!("chrome.kindConnectedNote", "kind" => kind.label()));
            }
            Added::Mdblist => {
                self.mdblist_key_edit = rune::TextEdit::new("").secure();
                self.account_note = Some(crate::t!("MDBList key saved.").into());
                self.load_settings_keys();
                self.load_mdblist();
                self.server_note = None;
            }
            _ => self.server_note = None,
        }
        self.mark_welcomed();
        self.load_playlists();
        self.load_addons();
        self.load_servers();
        self.load_free();
        if in_setup { self.set_up(Step::Added(what), tx); } else { self.stir(tx); }
        self.load_owned(); self.load_library(); self.load_home(0, tx.clock()); self.load_home(1, tx.clock());
    }

    /// Opens a step of adding a source.
    pub(crate) fn set_up(&mut self, step: Step, tx: &mut Tx) {
        (self.playlist_note, self.addon_note, self.server_note) = (None, None, None);
        if let Step::Server(kind) = step { self.server_kind = kind; self.load_servers(); }
        self.setup = Some(step);
        self.stir(tx);
        tx.scroll_to_y("welcome-scroll", 0.0);
        let first = match step { Step::Choose => "welcome-playlist", Step::Playlist => "pl-url", Step::Addon => "addon-address", Step::Server(k) => k.address_key(), Step::Added(_) => "setup-start" };
        // A phone's keyboard would cover the form before it's read.
        if !phone_layout() { tx.focus_when_shown(first, on_tv()); }
    }

    /// Something was added: what came of it, when that was from here and not Settings.
    pub(crate) fn set_up_added(&mut self, what: Added, tx: &mut Tx) {
        haptics::say(Feel::Done);
        self.mark_welcomed();
        let from = match what { Added::Playlist => Some(Step::Playlist), Added::Addon => Some(Step::Addon), Added::Server(k) => Some(Step::Server(k)), Added::Mdblist => None };
        if from.is_some_and(|from| self.setup == Some(from)) { self.set_up(Step::Added(what), tx); }
    }

    pub(crate) fn set_up_done(&mut self) {
        self.setup = None;
        self.mark_welcomed();
    }

    /// Out of it, to where there is something to watch: Live TV when only channels were added.
    pub(crate) fn set_up_enter(&mut self, tx: &mut Tx) {
        let live = self.setup == Some(Step::Added(Added::Playlist)) && newest(self).is_some_and(|p| p.kind != "XTREAM");
        self.set_up_done();
        self.stir(tx);
        if live { self.select(Dest::Live, tx); }
        let key = format!("nav-{}", Dest::ALL.iter().position(|&x| x == self.dest).unwrap_or(0));
        tx.focus_when_shown(key, true);
    }

    /// Back: from a form to the choice, and from the choice out. False when it isn't open or can't be left.
    pub(crate) fn setup_back(&mut self, tx: &mut Tx) -> bool {
        match self.setup {
            None => return false,
            Some(Step::Choose) if self.prefs.welcomed => self.set_up_enter(tx),
            Some(Step::Added(_)) => self.set_up_enter(tx),
            Some(Step::Choose) => self.setup = None,
            // The very first time the choice is the welcome page, which has more on it.
            Some(_) if self.prefs.welcomed => self.set_up(Step::Choose, tx),
            Some(_) => { self.setup = None; self.stir(tx); tx.focus_when_shown(if self.in_account() { "welcome-playlist" } else { "welcome-signin" }, on_tv()); }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Free, FreeChannel, Home, PlaylistRow};
    use rune::{App, AppSpec, Key};

    type Rt = rune::Runtime<State>;

    fn runtime(welcomed: bool, fill: impl FnOnce(&mut State)) -> Rt {
        let size = if on_tv() { (960.0, 540.0) } else if phone_layout() { (412.0, 1400.0) } else { (1440.0, 900.0) };
        let app = App::new(AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed, ..Default::default() }, None, true, true);
        s.account = Some(crate::Account { account: "signing_in".into(), ..Default::default() });
        (s.playlists, s.library) = (Some(Vec::new()), Some(Default::default()));
        fill(&mut s);
        let mut rt = rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0));
        rt.hooks.on_key_capture = Some(crate::on_key);
        settle(&mut rt);
        rt
    }
    fn settle(rt: &mut Rt) { for _ in 0..30 { rt.frame(1.0 / 60.0); } }
    fn press(rt: &mut Rt, key: &str) {
        let r = rt.presented(key).unwrap_or_else(|| panic!("no {key}")).0;
        let (x, y) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    }
    fn there(rt: &Rt, keys: &[&str]) -> Vec<bool> { keys.iter().map(|k| rt.presented(k).is_some()).collect() }
    fn back(rt: &mut Rt) { rt.key(rune::KeyEvent { key: Key::Escape, mods: Default::default() }); settle(rt); }

    /// The first screen, a source filled in on it, and Back out again, all without Settings.
    #[test]
    fn a_source_is_added_on_the_first_screen() {
        let mut rt = runtime(false, |_| {});
        assert_eq!(there(&rt, &["welcome-signin", "welcome-playlist", "welcome-skip", "setup-back"]), [true, true, true, false]);
        for (open, field) in [("welcome-playlist", "pl-url"), ("welcome-addon", "addon-address"), ("welcome-jellyfin", "jellyfin-address")] {
            press(&mut rt, open);
            assert_eq!(there(&rt, &[field, "setup-add", "setup-back", "welcome-signin"]), [true, true, true, false], "{open}");
            assert!(rt.state.dest != Dest::Settings && !rt.state.prefs.welcomed);
            back(&mut rt);
            assert_eq!(there(&rt, &["welcome-signin", field]), [true, false], "{open}");
        }
        press(&mut rt, "welcome-skip");
        assert!(rt.state.prefs.welcomed && rt.presented("welcome").is_none());
    }

    /// What was refused is said on the form, which keeps what was typed; what was added is counted as it comes.
    #[test]
    fn it_says_what_came_of_it() {
        let mut rt = runtime(false, |s| {
            s.setup = Some(Step::Playlist);
            s.pl_url = rune::TextEdit::new("http://a.example");
            s.playlist_note = Some("The username or password isn’t right.".into());
        });
        assert_eq!(there(&rt, &["setup-said", "pl-url"]), [true, true]);
        assert_eq!(rt.state.pl_url.text, "http://a.example");
        let row = |channels, problem: Option<&str>| PlaylistRow { uid: "u".into(), name: "Mine".into(), kind: "M3U".into(), channels, problem: problem.map(Into::into), ..Default::default() };
        rt.update(|s, tx| { s.playlist_added = Some("u".into()); s.playlists = Some(vec![row(None, None)]); s.set_up_added(Added::Playlist, tx); });
        assert_eq!(haptics::said(), if phone_layout() { vec![Feel::Done] } else { vec![] });
        settle(&mut rt);
        assert_eq!(there(&rt, &["setup-came", "setup-start", "setup-signin", "pl-url"]), [true, true, true, false]);
        assert!(rt.state.prefs.welcomed && rt.state.setup == Some(Step::Added(Added::Playlist)));
        rt.update(|s, _| s.playlists = Some(vec![row(Some(4200), None)]));
        settle(&mut rt);
        // Only channels came: they are what it opens on.
        press(&mut rt, "setup-start");
        assert!(rt.state.setup.is_none() && rt.state.dest == Dest::Live && rt.presented("welcome").is_none());
        assert_eq!([thousands(7), thousands(999), thousands(4200), thousands(1234567)], ["7", "999", "4,200", "1,234,567"]);
    }

    /// A TV's form can be filled in on a phone: a code beside it, and on with what was added there.
    #[test]
    fn a_phone_fills_in_the_tvs_form() {
        let mut rt = runtime(false, |s| { s.setup = Some(Step::Playlist); s.phone_form_at = 1e9; });
        rt.update(|s, tx| s.phone_form_came(serde_json::json!({ "open": true, "qr": vec!["10".repeat(17); 33], "added": null }), tx));
        settle(&mut rt);
        // Only a TV asks for the page; elsewhere what came is let go.
        assert_eq!(there(&rt, &["setup-phone", "pl-url"]), [on_tv(), true]);
        if !on_tv() { return; }
        let (code, field) = (rt.presented("setup-phone").unwrap().0, rt.presented("pl-url").unwrap().0);
        assert!(code[0] > field[0] + field[2] && code[0] + code[2] < 960.0, "{code:?} {field:?}");
        rt.update(|s, _| s.open_tv_keyboard("pl-url"));
        settle(&mut rt);
        rt.update(|s, tx| s.phone_form_came(serde_json::json!({ "open": true, "qr": [], "added": { "what": "playlist", "uid": "u", "form": "xtream" } }), tx));
        settle(&mut rt);
        assert!(!rt.state.tv_keys, "the TV's keyboard doesn't stay over it");
        assert_eq!(there(&rt, &["setup-came", "setup-start", "setup-phone"]), [true, true, false]);
        rt.update(|s, tx| s.follow_phone_form(2e9, tx));
        assert!(rt.state.playlist_added.as_deref() == Some("u") && rt.state.phone_form.is_none());
    }

    /// Added from Settings, nothing of this opens.
    #[test]
    fn settings_keeps_its_own_way_of_adding() {
        let mut rt = runtime(true, |_| {});
        rt.update(|s, tx| s.set_up_added(Added::Playlist, tx));
        settle(&mut rt);
        assert!(rt.state.setup.is_none() && rt.presented("welcome").is_none());
    }

    /// With nothing of one's own, Home and Movies have what is free, and a way to a source; Shows has the way too.
    #[test]
    fn something_is_there_with_nothing_added() {
        let film = crate::model::Card { key: "movie:10378".into(), title: "Big Buck Bunny".into(), ..Default::default() };
        let one = FreeChannel { key: "live|free|a".into(), name: "A channel".into(), about: "News".into(), ..Default::default() };
        let shelf = crate::model::Shelf { id: "one".into(), title: "One".into(), style: "posters".into(), items: vec![film.clone()].into() };
        let free = Free { on: true, full: true, channels: vec![one], films: vec![film].into(), discovery: Home { shelves: vec![shelf], ..Default::default() }, ..Default::default() };
        let mut rt = runtime(true, |s| { s.free = Some(free); s.homes = [Some(Home::default()), Some(Home::default())]; });
        let look = |rt: &mut Rt, d: Dest| { rt.update(|s, tx| s.select(d, tx)); settle(rt); there(rt, &["free-live|free|a", "free-movie:10378", "home-add-source", "browse-add-source-0", "browse-add-source-1"]) };
        assert_eq!(look(&mut rt, Dest::Home), [true, true, true, false, false]);
        assert_eq!(look(&mut rt, Dest::Movies), [false, true, false, true, false]);
        assert_eq!(look(&mut rt, Dest::Shows), [false, false, false, false, true]);
        press(&mut rt, "browse-add-source-1");
        assert_eq!(there(&rt, &["welcome-playlist", "welcome-signin", "welcome-skip", "setup-back"]), [true, false, false, true]);
        back(&mut rt);
        assert!(rt.presented("welcome").is_none() && rt.state.dest == Dest::Shows);
        rt.update(|s, tx| { s.free = Some(Free::default()); s.select(Dest::Home, tx); });
        settle(&mut rt);
        assert_eq!(there(&rt, &["free-movie:10378", "home-add-source"]), [false, true]);
    }

    /// Leaving an account takes its PIN, hidden categories and keys out of the app, so the next one isn't given them.
    #[test]
    fn an_account_that_was_left_leaves_nothing_in_the_app() {
        let mut rt = runtime(true, |s| {
            (s.prefs.pin, s.prefs.hidden, s.prefs.tmdb_key, s.prefs.omdb_key) = ("x".into(), vec!["a".into()], "k".into(), "o".into());
            s.profiles = vec![Default::default()];
        });
        rt.update(|s, _| s.forget_account());
        let s = &rt.state;
        assert!(s.prefs.pin.is_empty() && s.prefs.hidden.is_empty() && s.prefs.tmdb_key.is_empty() && s.prefs.omdb_key.is_empty() && s.profiles.is_empty() && s.playlists.is_none());
    }

    /// Interface size and Picture quality are this device's: no account, profile or sign-out changes them, and a choice here is
    /// never sent.
    #[test]
    fn interface_size_and_picture_quality_stay_through_signing_in_profiles_and_signing_out() {
        let mut rt = runtime(true, |s| (s.prefs.size, s.prefs.source_height) = (115, 720));
        rt.update(|s, tx| {
            // Signed in, to an account that another device chose for before this.
            s.apply_enrolled(&serde_json::json!({ "desktop.uiScale": "1.5", "desktop.sourceHeight": 2160, "desktop.subtitles": 1 }));
            assert_eq!((s.prefs.size, s.prefs.source_height, s.prefs.subtitles), (115, 720, 1), "what is shared still comes");
            let of = |on: &str| serde_json::json!({ "profiles": [{ "id": "main", "name": "Jask", "active": on == "main" }, { "id": "sam", "name": "Sam", "active": on == "sam" }] });
            s.take_profiles(of("main"), tx);
            s.take_profiles(of("sam"), tx);
            assert_eq!((s.prefs.size, s.prefs.source_height), (115, 720));
            s.set_prefs(|p| p.size = 130, tx);
            s.set_source_height(1080, tx);
            assert!(s.enrolled_dirty.is_empty() && !s.enrolled_inflight, "nothing is to be sent");
            s.forget_account();
            assert_eq!((s.prefs.size, s.prefs.source_height), (130, 1080));
        });
    }

    /// Each media server has a tile and its own form: Jellyfin and Silo offer Quick Connect, Plex takes a token, and Emby a password.
    #[test]
    fn every_media_server_has_a_tile_and_its_form() {
        use crate::model::ServerKind;
        let mut rt = runtime(false, |_| {});
        for (tile, kind, field, quick) in [
            ("welcome-jellyfin", ServerKind::Jellyfin, "jellyfin-address", "jellyfin-quick"),
            ("welcome-emby", ServerKind::Emby, "server-address", ""),
            ("welcome-silo", ServerKind::Silo, "server-address", "server-quick"),
            ("welcome-plex", ServerKind::Plex, "server-address", ""),
        ] {
            press(&mut rt, tile);
            assert_eq!(rt.state.setup, Some(Step::Server(kind)), "{tile}");
            assert_eq!(there(&rt, &[field, "setup-add", "setup-back"]), [true, true, true], "{tile}");
            assert_eq!(there(&rt, &["server-quick", "jellyfin-quick"]), [!quick.is_empty() && kind != ServerKind::Jellyfin, quick == "jellyfin-quick"], "{tile}");
            if kind.plex() {
                assert_eq!(there(&rt, &["plex-token", "server-password"]), [true, false], "{tile}");
            } else {
                assert_eq!(there(&rt, &["plex-token", "server-password", "jellyfin-password"]), [false, kind != ServerKind::Jellyfin, kind == ServerKind::Jellyfin], "{tile}");
            }
            back(&mut rt);
        }
    }

    /// Quick Connect on the setup step wakes for its next check by itself, not only from Settings.
    #[test]
    fn quick_connect_on_the_setup_step_schedules_its_next_check() {
        use crate::model::ServerKind;
        let size = if on_tv() { (960.0, 540.0) } else if phone_layout() { (412.0, 1400.0) } else { (1440.0, 900.0) };
        let app = App::new(AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.dest = Dest::Home;
        s.setup = Some(Step::Server(ServerKind::Silo));
        s.server_kind = ServerKind::Silo;
        s.server_pending = Some((ServerKind::Silo, serde_json::json!({ "code": "482913", "instructions": "Open https://silo.test/activate" })));
        s.server_check_at = f64::MAX;
        s.account = Some(crate::Account { account: "standalone".into(), ..Default::default() });
        s.account_at = 1e9;
        s.syncing_at = 1e9;
        s.asked.at = 1e9;
        s.server_due = 1e9;
        let _ = crate::net::take_test_phone_posts();
        let mut tx = rune::Tx::default();
        crate::poll(&mut s, 10.0, &mut tx);
        assert!(tx.wakes.contains(&std::time::Duration::from_secs(4)), "the setup step wakes for the next Quick Connect check: {:?}", tx.wakes);
    }

    /// Silo's Quick Connect shows its six-digit code and where to enter it, and Cancel ends the wait.
    #[test]
    fn a_silo_quick_connect_code_is_shown_where_it_is_entered() {
        let mut rt = runtime(false, |s| {
            s.setup = Some(Step::Server(crate::model::ServerKind::Silo));
            s.server_kind = crate::model::ServerKind::Silo;
            s.server_pending = Some((crate::model::ServerKind::Silo, serde_json::json!({
                "code": "482913", "instructions": "Open https://silo.test/activate and enter the code.", "activate": "https://silo.test/activate"
            })));
        });
        assert_eq!(there(&rt, &["server-code", "setup-cancel"]), [true, true]);
        let has_qr = rt.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("qr-")));
        assert_eq!(has_qr, on_tv(), "a TV shows a QR for the address to open on a phone");
        if on_tv() {
            crate::ui::QR_BUILDS.with(|c| c.set(0));
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            assert_eq!(crate::ui::QR_BUILDS.with(|c| c.get()), 0, "the held Silo QR is built once");
        }
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t == "482913"), "{texts:?}");
        assert!(texts.iter().any(|t| t.contains("https://silo.test/activate")), "{texts:?}");
        press(&mut rt, "setup-cancel");
        assert_eq!(rt.state.server_pending.as_ref().map(|(_, v)| v["code"].as_str()), Some(Some("482913")), "Cancel asks core; core's answer clears it");
    }

    /// No server token or password is drawn in words: a field set as a secret is masked or hidden.
    #[test]
    fn a_server_secret_is_never_echoed() {
        let mut rt = runtime(false, |s| {
            s.setup = Some(Step::Server(crate::model::ServerKind::Plex));
            s.server_kind = crate::model::ServerKind::Plex;
            s.server_address = rune::TextEdit::new("http://plex.test:32400");
            s.server_token = rune::TextEdit::new("plex-secret-token-9").secure();
        });
        for e in rt.elements() {
            for text in [e.text.as_deref(), e.label.as_deref(), e.accessible_name.as_deref(), e.help.as_deref()].into_iter().flatten() {
                assert!(!text.contains("plex-secret-token-9"), "echoed in {text:?}");
            }
        }
    }

    /// The phone form covers every media server and the MDBList key, and what came back advances the right form.
    #[test]
    fn a_phone_fills_in_a_server_or_the_mdblist_key() {
        use crate::model::ServerKind;
        let mut rt = runtime(false, |s| {
            s.setup = Some(Step::Server(ServerKind::Silo));
            s.server_kind = ServerKind::Silo;
        });
        assert_eq!(rt.state.phone_form_name(), "silo");
        rt.update(|s, tx| s.phone_form_came(serde_json::json!({ "open": true, "qr": [], "added": { "what": "silo", "form": "silo" } }), tx));
        settle(&mut rt);
        assert_eq!(rt.state.setup, Some(Step::Added(Added::Server(ServerKind::Silo))));
        rt.update(|s, tx| {
            s.setup = None;
            s.dest = Dest::Settings;
            s.settings_form = Some("mdblist");
            s.phone_form_at = 1e9;
            assert_eq!(s.phone_form_name(), "mdblist");
            s.phone_form_came(serde_json::json!({ "open": true, "qr": [], "added": { "what": "mdblist", "form": "mdblist" } }), tx);
        });
        settle(&mut rt);
        assert_eq!(rt.state.settings_form, None, "the key form closes when the phone filled it in");
        assert_eq!(rt.state.account_note.as_deref(), Some("MDBList key saved."));
        rt.update(|s, tx| {
            s.setup = None;
            s.dest = Dest::Settings;
            s.settings_form = Some("emby");
            s.phone_form_at = 1e9;
            assert_eq!(s.phone_form_name(), "emby");
            s.phone_form_came(serde_json::json!({ "open": true, "qr": [], "added": { "what": "emby", "form": "emby" } }), tx);
        });
        settle(&mut rt);
        assert_eq!(rt.state.settings_form, None, "the server form closes when the phone filled it in");
        assert_eq!(rt.state.server_note.as_deref(), Some("Emby connected."));
        for kind in ServerKind::ALL {
            rt.update(|s, _| { s.setup = Some(Step::Server(kind)); s.server_kind = kind; });
            assert_eq!(rt.state.phone_form_name(), kind.origin());
        }
    }

    /// The first screen's words come from the catalogue: French shows French headings and buttons, and switching back restores English.
    #[test]
    fn the_setup_screen_speaks_the_chosen_language() {
        let _lock = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        let _restore = crate::i18n::install(crate::i18n::LanguagePref::En);
        crate::i18n::install(crate::i18n::LanguagePref::Fr);
        let rt = runtime(false, |s| s.setup = Some(Step::Playlist));
        let texts = |rt: &Rt| rt.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>();
        let words = texts(&rt);
        let (heading, add) = (crate::t!("Add your IPTV provider"), crate::t!("Add"));
        assert_ne!(heading, "Add your IPTV provider", "the heading has a French translation");
        assert_ne!(add, "Add", "the button has a French translation");
        assert!(words.iter().any(|w| w == heading), "{words:?}");
        assert!(words.iter().any(|w| w == add), "{words:?}");
        assert!(!words.iter().any(|w| w == "Add your IPTV provider"), "English was left in the table");
        crate::i18n::install(crate::i18n::LanguagePref::En);
        let rt = runtime(false, |s| s.setup = Some(Step::Playlist));
        assert!(texts(&rt).iter().any(|w| w == "Add your IPTV provider"));
    }

    /// Every kind the phone page offers leaves the TV's open form, including Emby, Silo, Plex and the MDBList key.
    #[test]
    fn every_phone_form_add_leaves_the_tvs_jellyfin_form() {
        use crate::model::ServerKind;
        fn reset(s: &mut State) { s.setup = Some(Step::Server(ServerKind::Jellyfin)); s.server_kind = ServerKind::Jellyfin; s.phone_form = None; }
        let mut rt = runtime(false, reset);
        for kind in [ServerKind::Emby, ServerKind::Silo, ServerKind::Plex] {
            rt.update(|s, _| reset(s));
            rt.update(|s, tx| s.phone_form_came(serde_json::json!({ "open": true, "qr": [], "added": { "what": kind.origin(), "form": "jellyfin" } }), tx));
            settle(&mut rt);
            assert_eq!(rt.state.setup, Some(Step::Added(Added::Server(kind))), "{} must leave the Jellyfin form", kind.origin());
        }
        rt.update(|s, _| reset(s));
        rt.update(|s, tx| s.phone_form_came(serde_json::json!({ "open": true, "qr": [], "added": { "what": "mdblist", "form": "jellyfin" } }), tx));
        settle(&mut rt);
        assert_eq!(rt.state.setup, Some(Step::Added(Added::Mdblist)), "the MDBList key must leave the Jellyfin form");
        assert!(rt.state.prefs.welcomed && rt.state.account_note.as_deref() == Some("MDBList key saved."));
        rt.update(|s, tx| s.follow_phone_form(2e9, tx));
        assert!(rt.state.phone_form.is_none(), "the phone page closes once the TV has moved on");
    }

    /// A phone saving an MDBList key from Settings clears the key typed on the TV, as saving it there does.
    #[test]
    fn a_phone_saves_an_mdblist_key_from_settings_and_clears_the_typed_one() {
        let mut rt = runtime(false, |s| {
            s.dest = Dest::Settings;
            s.settings_page = Some(crate::ui::settings::Page::Sources);
            s.settings_form = Some("mdblist");
            s.mdblist_key_edit = rune::TextEdit::new("secret").secure();
        });
        assert_eq!(rt.state.phone_form_name(), "mdblist");
        rt.update(|s, tx| s.phone_form_came(serde_json::json!({
            "open": true, "qr": [], "added": { "what": "mdblist", "form": "mdblist" } }), tx));
        assert_eq!(rt.state.settings_form, None, "the key form closes when the phone filled it in");
        assert!(rt.state.mdblist_key_edit.text.is_empty(), "the key typed on the TV is gone");
        assert_eq!(rt.state.account_note.as_deref(), Some(crate::t!("MDBList key saved.")));
    }

    /// A phone adding an add-on from Settings closes the TV's form and clears what was typed there, as adding it there does.
    #[test]
    fn a_phone_adds_an_addon_from_settings() {
        let mut rt = runtime(false, |s| {
            s.dest = Dest::Settings;
            s.settings_page = Some(crate::ui::settings::Page::Sources);
            s.settings_form = Some("addon");
            s.addon_edit = rune::TextEdit::new("https://addon.test/manifest.json");
            s.addon_note = Some("stale".into());
        });
        assert_eq!(rt.state.phone_form_name(), "addon");
        rt.update(|s, tx| s.phone_form_came(serde_json::json!({
            "open": true, "qr": [], "added": { "what": "addon", "form": "addon" } }), tx));
        assert_eq!(rt.state.settings_form, None, "the add-on form closes when the phone filled it in");
        assert!(rt.state.addon_edit.text.is_empty() && rt.state.addon_note.is_none(), "what was typed and its stale note are gone");
    }

    /// A phone adding a server from Settings closes the TV's form and clears the secrets typed there, as adding it there does.
    #[test]
    fn a_phone_adds_a_server_from_settings_and_clears_its_secrets() {
        let mut rt = runtime(false, |s| {
            s.dest = Dest::Settings;
            s.settings_page = Some(crate::ui::settings::Page::Sources);
            s.settings_form = Some("emby");
            s.server_password = rune::TextEdit::new("secret").secure();
            s.server_token = rune::TextEdit::new("token").secure();
            s.server_pending = Some((crate::model::ServerKind::Emby, serde_json::json!({ "code": "123456" })));
        });
        assert_eq!(rt.state.phone_form_name(), "emby");
        rt.update(|s, tx| s.phone_form_came(serde_json::json!({
            "open": true, "qr": [], "added": { "what": "emby", "form": "emby" } }), tx));
        assert_eq!(rt.state.settings_form, None, "the server form closes when the phone filled it in");
        assert!(rt.state.server_password.text.is_empty() && rt.state.server_token.text.is_empty(), "the secrets typed on the TV are gone");
        assert!(rt.state.server_pending.is_none());
        assert_eq!(rt.state.server_note.as_deref(), Some("Emby connected."));
    }

    /// A phone adding a playlist from Settings closes the TV's form and clears what was typed there, as adding it there does.
    #[test]
    fn a_phone_adds_a_playlist_from_settings() {
        let mut rt = runtime(false, |s| {
            s.dest = Dest::Settings;
            s.settings_page = Some(crate::ui::settings::Page::Sources);
            s.adding_playlist = true;
            s.pl_name = rune::TextEdit::new("Home");
            s.pl_url = rune::TextEdit::new("http://iptv.test");
            s.pl_user = rune::TextEdit::new("u");
            s.pl_pass = rune::TextEdit::new("secret").secure();
            s.pl_mac = rune::TextEdit::new("AA:BB:CC:DD:EE:FF");
            s.playlist_note = Some("stale".into());
        });
        assert_eq!(rt.state.phone_form_name(), "xtream");
        rt.update(|s, tx| s.phone_form_came(serde_json::json!({
            "open": true, "qr": [], "added": { "what": "playlist", "uid": "u-1", "form": "xtream" } }), tx));
        assert!(!rt.state.adding_playlist, "the playlist form closes when the phone filled it in");
        assert!(rt.state.pl_name.text.is_empty() && rt.state.pl_url.text.is_empty() && rt.state.pl_user.text.is_empty()
            && rt.state.pl_pass.text.is_empty() && rt.state.pl_mac.text.is_empty(), "what was typed is gone");
        assert_eq!(rt.state.playlist_added.as_deref(), Some("u-1"));
        assert_eq!(rt.state.playlist_note.as_deref(), Some(crate::t!("Playlist added. Its lists are loading.")), "the same note as adding it here");
    }

    /// A Settings playlist page that switches tabs and adds another kind closes every Settings form and drops the next poll.
    #[test]
    fn a_phone_adding_another_kind_closes_the_settings_playlist_form() {
        let mut rt = runtime(false, |s| {
            s.dest = Dest::Settings;
            s.settings_page = Some(crate::ui::settings::Page::Sources);
            s.adding_playlist = true;
            s.addon_edit = rune::TextEdit::new("https://old.test/manifest.json");
            s.addon_note = Some("old".into());
        });
        let answer = serde_json::json!({ "open": true, "qr": [], "added": { "what": "addon", "form": "xtream" } });
        assert!(rt.update_if(|s, tx| {
            let generation = s.phone_form_gen;
            s.phone_form_reply("xtream", generation, Ok(answer.clone()), tx)
        }), "the add-on from the playlist page is accepted");
        assert!(!rt.state.adding_playlist && rt.state.settings_form.is_none(), "the playlist form closes when the phone added another kind");
        assert_eq!(rt.state.phone_form_name(), "close");
        assert!(rt.state.addon_edit.text.is_empty() && rt.state.addon_note.is_none(), "the add-on form fields are cleared");
        assert!(!rt.update_if(|s, tx| {
            let generation = s.phone_form_gen;
            s.phone_form_reply("xtream", generation, Ok(answer.clone()), tx)
        }), "the same added reply is dropped once the form is closed");
    }

    /// A TV's phone page is only shown for the form it was asked for, and a late reply for an old form is dropped.
    #[test]
    fn phone_form_replies_match_the_tvs_open_form() {
        use crate::model::ServerKind;
        if !on_tv() { return; }
        let _ = crate::net::take_test_phone_posts();
        let mut rt = runtime(false, |s| {
            s.setup = Some(Step::Server(ServerKind::Jellyfin));
            s.server_kind = ServerKind::Jellyfin;
        });
        // The standalone test runtime has no poll: take the first frame's phone-form ask as the app's poll does.
        rt.update(|s, tx| { let now = tx.clock(); s.follow_phone_form(now, tx); });
        let mut jelly = crate::net::take_test_phone_posts();
        assert_eq!(jelly.len(), 1, "the Jellyfin page is asked for once");
        assert_eq!(jelly[0].0, "/api/phone-form/jellyfin");
        let jelly = jelly.remove(0).1;
        rt.update(|s, tx| { let _ = jelly(s, Ok(serde_json::json!({ "open": true, "qr": vec!["10".repeat(17); 33], "added": null })), tx); });
        settle(&mut rt);
        assert_eq!(rt.state.phone_form_tag.map(|(form, _)| form), Some("jellyfin"));
        assert!(rt.presented("setup-phone").is_some());
        let _ = crate::net::take_test_phone_posts();

        // A second Jellyfin ask stays in flight while the TV moves on.
        rt.update(|s, tx| { let now = tx.clock() + 2.0; s.follow_phone_form(now, tx); });
        let mut late = crate::net::take_test_phone_posts();
        assert_eq!(late.len(), 1, "the next Jellyfin poll is in flight");
        assert_eq!(late[0].0, "/api/phone-form/jellyfin");
        let late_jelly = late.remove(0).1;

        // Open Emby directly: the Jellyfin code goes at once, before the next reply.
        rt.update(|s, _| { s.setup = Some(Step::Server(ServerKind::Emby)); s.server_kind = ServerKind::Emby; });
        rt.update(|s, tx| { let now = tx.clock() + 3.0; s.follow_phone_form(now, tx); });
        assert!(rt.state.phone_form.is_none() && rt.state.phone_form_tag.is_none(), "the old form's code is cleared on a form change");
        let mut emby = crate::net::take_test_phone_posts();
        assert_eq!(emby.len(), 1, "the Emby page is asked for");
        assert_eq!(emby[0].0, "/api/phone-form/emby");
        let emby = emby.remove(0).1;
        rt.update(|s, tx| { let _ = emby(s, Ok(serde_json::json!({ "open": true, "qr": vec!["20".repeat(17); 33], "added": null })), tx); });
        settle(&mut rt);
        assert_eq!(rt.state.phone_form_tag.map(|(form, _)| form), Some("emby"));
        assert!(rt.presented("setup-phone").is_some());
        let _ = crate::net::take_test_phone_posts();

        // A late Jellyfin reply cannot put its code back or advance Emby.
        rt.update(|s, tx| { let _ = late_jelly(s, Ok(serde_json::json!({ "open": true, "qr": vec!["30".repeat(17); 33], "added": { "what": "jellyfin" } })), tx); });
        settle(&mut rt);
        assert_eq!(rt.state.phone_form_tag.map(|(form, _)| form), Some("emby"));
        assert_eq!(rt.state.setup, Some(Step::Server(ServerKind::Emby)), "the late reply neither closes nor advances Emby");
        assert!(rt.presented("setup-phone").is_some());
        let _ = crate::net::take_test_phone_posts();

        // Closing the form clears it and tells core; a reply still in flight is dropped too.
        rt.update(|s, tx| { let now = tx.clock() + 4.0; s.follow_phone_form(now, tx); });
        let mut late = crate::net::take_test_phone_posts();
        assert_eq!(late.len(), 1);
        assert_eq!(late[0].0, "/api/phone-form/emby");
        let late_emby = late.remove(0).1;
        rt.update(|s, _| s.setup = None);
        rt.update(|s, tx| { let now = tx.clock() + 5.0; s.follow_phone_form(now, tx); });
        assert!(rt.state.phone_form.is_none() && rt.state.phone_form_tag.is_none());
        let closed = crate::net::take_test_phone_posts();
        assert!(closed.iter().any(|(path, _)| path == "/api/phone-form/close"), "{:?}", closed.iter().map(|(path, _)| path).collect::<Vec<_>>());
        rt.update(|s, tx| { let _ = late_emby(s, Ok(serde_json::json!({ "open": true, "qr": vec!["40".repeat(17); 33], "added": null })), tx); });
        settle(&mut rt);
        assert!(rt.state.phone_form.is_none() && rt.state.phone_form_tag.is_none(), "a reply after close is dropped");
    }

    /// A reply carrying what an older page added cannot advance or overwrite the form now requested.
    #[test]
    fn phone_form_ignores_an_added_from_another_form() {
        use crate::model::ServerKind;
        if !on_tv() { return; }
        let _ = crate::net::take_test_phone_posts();
        let mut rt = runtime(false, |s| {
            s.setup = Some(Step::Server(ServerKind::Emby));
            s.server_kind = ServerKind::Emby;
        });
        rt.update(|s, tx| { let now = tx.clock(); s.follow_phone_form(now, tx); });
        let first = crate::net::take_test_phone_posts().remove(0).1;
        let page = serde_json::json!({ "open": true, "qr": vec!["10".repeat(17); 33], "added": null });
        rt.update(|s, tx| { let _ = first(s, Ok(page.clone()), tx); });
        settle(&mut rt);
        assert_eq!(rt.state.phone_form_tag.map(|(form, _)| form), Some("emby"));
        assert!(rt.presented("setup-phone").is_some());
        let _ = crate::net::take_test_phone_posts();

        rt.update(|s, tx| { let now = tx.clock() + 2.0; s.follow_phone_form(now, tx); });
        let poll = crate::net::take_test_phone_posts().remove(0).1;
        let stale = serde_json::json!({ "open": true, "qr": vec!["20".repeat(17); 33],
            "added": { "what": "jellyfin", "form": "jellyfin" } });
        assert!(!rt.update_if(|s, tx| poll(s, Ok(stale), tx)), "a Jellyfin page's submission changes nothing for Emby");
        settle(&mut rt);
        assert_eq!(rt.state.setup, Some(Step::Server(ServerKind::Emby)), "Emby stays open");
        assert_eq!(rt.state.phone_form_tag.map(|(form, _)| form), Some("emby"));
        let want = "10".repeat(17);
        let kept = rt.state.phone_form.as_ref().unwrap();
        assert!(kept["added"].is_null() && kept["qr"][0].as_str() == Some(want.as_str()), "the old page is not replaced by the stale reply");
        assert!(rt.presented("setup-phone").is_some());
        assert!(rt.state.server_note.is_none(), "nothing says Jellyfin was connected");
        let _ = crate::net::take_test_phone_posts();
    }

    /// A TV polls its open phone form every second; the same page back changes nothing, so the view stays as it is.
    #[test]
    fn an_unchanged_phone_form_poll_reply_does_not_change_the_view() {
        use crate::model::ServerKind;
        if !on_tv() { return; }
        let _ = crate::net::take_test_phone_posts();
        let mut rt = runtime(false, |s| {
            s.setup = Some(Step::Server(ServerKind::Jellyfin));
            s.server_kind = ServerKind::Jellyfin;
        });
        rt.update(|s, tx| { let now = tx.clock(); s.follow_phone_form(now, tx); });
        let first = crate::net::take_test_phone_posts().remove(0).1;
        let page = serde_json::json!({ "open": true, "qr": vec!["10".repeat(17); 33], "added": null });
        assert!(rt.update_if(|s, tx| first(s, Ok(page.clone()), tx)), "the first reply fills the page");
        settle(&mut rt);
        assert!(rt.presented("setup-phone").is_some());

        rt.update(|s, tx| { let now = tx.clock() + 2.0; s.follow_phone_form(now, tx); });
        let poll = crate::net::take_test_phone_posts().remove(0).1;
        let before = rt.state.phone_form.clone();
        assert!(!rt.update_if(|s, tx| poll(s, Ok(page.clone()), tx)), "an unchanged poll reply redrew the view");
        assert_eq!(rt.state.phone_form, before);

        rt.update(|s, tx| { let now = tx.clock() + 3.0; s.follow_phone_form(now, tx); });
        let poll = crate::net::take_test_phone_posts().remove(0).1;
        let changed = serde_json::json!({ "open": true, "qr": vec!["20".repeat(17); 33], "added": null });
        assert!(rt.update_if(|s, tx| poll(s, Ok(changed), tx)), "a changed page is drawn");
        let want = "20".repeat(17);
        assert_eq!(rt.state.phone_form.as_ref().unwrap()["qr"][0].as_str(), Some(want.as_str()));
        assert!(include_str!("../net.rs").contains("handle.update_if(move |s, tx| { s.enter(); apply(s, result, tx) })"), "the POST path uses update_if's answer");
        let _ = crate::net::take_test_phone_posts();
    }
}
