//! Settings: a short list of pages, each about one thing. A TV and a desktop keep the list beside the page; a phone
//! opens a page from the list and goes back to it. Letting a device in, and being let in, are both on Account & devices.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[path = "language.rs"]
mod language;

thread_local! { static WEBSITE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
/// Whether this build is a browser build (or a native test pretending to be one).
pub(crate) fn website() -> bool { cfg!(target_arch = "wasm32") || WEBSITE.with(|w| w.get()) }
/// Whether this build is the website's preview, which has no core (or a native test pretending to be it).
pub(crate) fn preview() -> bool { cfg!(feature = "demo") || WEBSITE.with(|w| w.get()) }
#[cfg(test)]
pub(crate) fn as_website<R>(f: impl FnOnce() -> R) -> R {
    struct Reset(bool);
    impl Drop for Reset { fn drop(&mut self) { WEBSITE.with(|w| w.set(self.0)); } }
    let _reset = Reset(WEBSITE.with(|w| w.replace(true)));
    f()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page { Account, Sources, Library, Recordings, Playback, Look, Language, Server, Parental, About, Notifications }

impl Page {
    const EVERY: [Page; 11] = [Page::Account, Page::Sources, Page::Library, Page::Recordings, Page::Playback, Page::Look, Page::Language, Page::Server, Page::Parental, Page::About, Page::Notifications];

    /// The ones this app has, in the list's order. Choosing folders isn't for a remote, and the website's preview has none;
    /// only a phone and a Windows PC tell people things. (That one is the last of `EVERY`, whose places JASKTV_START goes by.)
    pub(crate) fn all() -> impl Iterator<Item = Page> {
        let tells = crate::notices::tells().then_some(Page::Notifications);
        let preview = preview();
        Page::EVERY.into_iter()
            .filter(move |p| *p != Page::Notifications && (*p != Page::Library || !(on_tv() || preview))
                && (*p != Page::Recordings || crate::recordings::enabled()))
            .flat_map(move |p| [Some(p), tells.filter(|_| p == Page::Playback)]).flatten()
    }

    fn name(self, keeps_library: bool) -> &'static str {
        match self {
            Page::Account => crate::t!("Account & devices"),
            Page::Sources => crate::t!("Playlists & services"),
            Page::Library => crate::t!("Library"),
            Page::Recordings => crate::t!("Recordings"),
            Page::Playback => crate::t!("Playback"),
            Page::Look => crate::t!("Appearance"),
            Page::Language => crate::t!("Language"),
            // A computer that keeps a library is the server itself.
            Page::Server => if keeps_library { crate::t!("Server") } else { crate::t!("Home server") },
            Page::Parental => crate::t!("Parental controls"),
            Page::About => crate::t!("About"),
            Page::Notifications => crate::t!("Notifications"),
        }
    }

    fn icon(self) -> &'static rune::Icon {
        match self {
            Page::Account => &PERSON,
            Page::Sources => &icons::LAYERS,
            Page::Library => &icons::FOLDER,
            Page::Recordings => &icons::CALENDAR,
            Page::Playback => &icons::PLAY,
            Page::Look => &icons::CONTRAST,
            Page::Language => &icons::CAPTIONS,
            Page::Server => &icons::SERVER,
            Page::Parental => &icons::LOCK,
            Page::About => &icons::INFO,
            Page::Notifications => &icons::BELL,
        }
    }

    #[cfg(test)]
    pub(crate) fn has_notifications() -> bool { Page::all().any(|p| p == Page::Notifications) }

    pub(crate) fn nth(n: usize) -> Option<Page> { Page::EVERY.get(n).copied() }

    /// Its key in the list, where Back on a TV returns.
    pub(crate) fn key(self) -> String { format!("settings-to-{}", Page::EVERY.iter().position(|p| *p == self).unwrap_or(0)) }
}

static BESIDE: AtomicBool = AtomicBool::new(true);
/// Whether the list stands beside the open page, as last laid out.
pub(crate) fn beside() -> bool { BESIDE.load(Ordering::Relaxed) }
/// Decides it for this layout: `w` is the window's width.
pub(crate) fn lay_out(w: f32) { BESIDE.store(!compact() && w - page_start() >= 620.0, Ordering::Relaxed); }

fn list_w() -> f32 { if on_tv() { tv_metrics::SETTINGS_LIST_W } else { 220.0 } }
/// Left of the list, and between it and the page.
fn list_x() -> f32 { page_start() + if on_tv() { content_inset() } else { 28.0 } }
fn between() -> f32 { if on_tv() { 24.0 } else { 32.0 } }

/// The page showing: the first one until another is chosen.
fn shown(s: &State) -> Page { s.settings_page.unwrap_or(Page::Account) }

/// The list beside the page.
pub(super) fn list(s: &State, header: f32, under_header: bool) -> El {
    let (open, tv) = (shown(s), on_tv());
    let mut list = col().key("settings-list").w(list_w()).gap(2.0).directional_focus()
        .chain_on_focus_within_change(|s: &mut State, within, tx: &mut Tx| { if !within { s.settings_in_list = false; } tx.live_only(); });
    for p in Page::all() {
        let on = p == open;
        let mut line = row().key(p.key()).role("button").label(p.name(s.keeps_library())).w_full().min_h(if tv { 38.0 } else { 36.0 }).py(4.0).radius(11.0).px(if tv { 11.0 } else { 10.0 }).gap(10.0).items_center().cursor(Cursor::Pointer)
            .fill(white(if on { 0.16 } else { 0.0 })).hover_fill(white(if on { 0.16 } else { 0.08 }))
            .tv().on_press(move |s: &mut State, tx: &mut Tx| {
                s.show_settings_page(Some(p), tx);
                if on_tv() && p == Page::Language { tx.focus_when_shown("language-en", true); }
            })
            .child(icon(p.icon(), if tv { 17.0 } else { 19.0 }).color(if on { Color::WHITE } else { c(0xB0B0B0) }))
            .child(label(p.name(s.keeps_library()), if tv { tv_metrics::CONTROL_LABEL } else { 14.0 }, if on { 600.0 } else { 500.0 },
                if on { Color::WHITE } else { c(0xC8C8C8) }).wrap().grow(1.0).shrink().min_w(0.0));
        // A remote turns the pages by moving along the list; Right goes in. Coming back, the arrow lands on whichever
        // line is nearest, so it's put on the page that's open instead of turning to another.
        if tv {
            line = line.chain_on_focus_change(move |s: &mut State, on, tx: &mut Tx| {
                if !on { return tx.live_only(); }
                let came_in = !std::mem::replace(&mut s.settings_in_list, true);
                if shown(s) == p { tx.live_only() } else if came_in { tx.focus(shown(s).key(), true) } else { s.show_settings_page(Some(p), tx) }
            });
        }
        if on && !(tv && p == Page::Language) { line = line.autofocus(); }
        if p == Page::Account && s.approve_pending.is_some() { line = line.child(el().size(8.0, 8.0).radius(4.0).fill(c(0x7BD88F))); }
        if p == Page::About && s.updates.newer().is_some() { line = line.child(update_dot()); }
        list = list.child(line);
    }
    col().h_full().w(list_x() + list_w() + between()).pl(list_x()).pt(if under_header { header } else { 0.0 } + page_header() + 16.0)
        .scroll(ScrollSpec::default()).child(list)
}

pub(super) fn page(s: &State, w: f32) -> El {
    if beside() {
        let avail = w - list_x() - list_w() - between() - if on_tv() { right_pad() } else { 32.0 };
        let width = avail.clamp(240.0, if on_tv() { tv_metrics::SETTINGS_PAGE_MAX_W } else { 680.0 });
        return col().key(format!("settings-{:?}", shown(s))).pt(page_header() + 16.0).pb(48.0).gap(if on_tv() { 14.0 } else { 20.0 }).w(width).children(cards(s, shown(s), width));
    }
    // A phone, or a narrow window.
    let (pad, width) = if compact() { (16.0, w - 32.0) } else { (page_start() + 16.0, (w - page_start() - 32.0).max(240.0)) };
    let body = col().key("settings").pl(pad).pt(page_header() + 12.0).pb(48.0).gap(18.0).w(pad + width);
    match s.settings_page {
        Some(p) => body.child(row().w_full().gap(12.0).items_center()
                .child(glass_circle_in_page(&icons::BACK, crate::t!("Settings"), 40.0).role("button").label(crate::t!("Settings")).key("settings-back").on_press(|s: &mut State, tx: &mut Tx| s.show_settings_page(None, tx)))
                .child(label(p.name(s.keeps_library()), 22.0, 700.0, c(INK)).wrap().shrink().min_w(0.0)))
            .children(cards(s, p, width)),
        None => {
            let rows = Page::all().map(|p| {
                let mut words = col().grow(1.0).shrink().min_w(0.0).gap(1.0).child(label(p.name(s.keeps_library()), 15.0, 600.0, c(INK)).wrap());
                if let Some(now) = now_line(s, p) { words = words.child(label(now, 12.0, 400.0, white(0.55)).wrap()); }
                row().key(p.key()).role("button").label(p.name(s.keeps_library())).w_full().min_h(58.0).py(10.0).px(16.0).gap(14.0).items_center().cursor(Cursor::Pointer).hover_fill(white(0.06)).tv()
                    .on_press(move |s: &mut State, tx: &mut Tx| s.show_settings_page(Some(p), tx))
                    .child(icon(p.icon(), 21.0).color(c(0xC8C8C8))).child(words)
                    .child(icon(&icons::CHEVRON_RIGHT, 16.0).color(white(0.4)))
            }).collect();
            body.child(dest_heading(&icons::GEAR, crate::t!("Settings"))).child(card(rows))
        }
    }
}

/// How a page stands, under its name in a phone's list.
fn now_line(s: &State, p: Page) -> Option<String> {
    Some(match p {
        Page::Account => if s.in_account() { email(s).unwrap_or(crate::t!("Signed in")).to_string() } else { crate::t!("Not signed in").into() },
        Page::Sources => match s.playlists.as_ref()?.len() {
            0 => crate::t!("No playlists yet").into(),
            n => crate::tp!("settings.playlists", n as u64),
        },
        Page::Library => return manage::now_line(s),
        Page::Recordings => if !s.rec.now.is_empty() { crate::tp!("settings.recordings", s.rec.now.len() as u64) } else if !s.rec.upcoming.is_empty() { crate::tp!("settings.scheduled", s.rec.upcoming.len() as u64) } else { crate::t!("Nothing scheduled").into() },
        Page::Playback if website() => return None,
        Page::Playback => match s.prefs.subtitles.min(2) {
            0 => crate::t!("Subtitles off").into(),
            1 => crate::t!("Subtitles in English").into(),
            _ => crate::t!("Subtitles when it isn’t in English").into(),
        },
        Page::Look | Page::Language => return None,
        Page::Server => server_labels(s).0.to_string(),
        Page::Parental => (if s.prefs.pin.is_empty() { crate::t!("No PIN") } else { crate::t!("PIN set") }).to_string(),
        Page::About => match s.updates.newer() {
            Some(n) => crate::tf!("settings.versionHere", "version" => n.version),
            None => crate::tf!("settings.versionOnly", "version" => env!("CARGO_PKG_VERSION")),
        },
        Page::Notifications => return Some(if crate::notices::allowed() { for_whom(s) } else { crate::tf!("settings.notAllowedBy", "system" => system()) }),
    })
}

fn cards(s: &State, p: Page, w: f32) -> Vec<El> {
    let mut out = Vec::new();
    if let Some(note) = &s.prefs_note { out.push(label(note.clone(), 13.0, 500.0, c(0xFF9A8A)).wrap()); }
    if let Some(note) = s.account_note.as_ref().filter(|_| matches!(p, Page::Account | Page::Sources | Page::Server)) {
        out.push(row().key("settings-note").w_full().radius(12.0).px(14.0).py(10.0).gap(10.0).items_center().fill(white(0.08))
            .child(icon(&icons::INFO, 17.0).color(white(0.7))).child(label(note.clone(), 13.0, 500.0, c(INK)).wrap().grow(1.0).shrink()));
    }
    out.extend(match p {
        Page::Account => account(s, w),
        Page::Sources => sources(s),
        Page::Library => manage::page(s),
        Page::Recordings if crate::recordings::enabled() => super::recordings::settings(s, w),
        Page::Recordings => Vec::new(),
        Page::Playback => playback(s),
        Page::Look => look(s),
        Page::Language => language::page(s, w),
        Page::Server => server(s),
        Page::Parental => vec![card(parental_rows(s))],
        Page::About => about(s),
        Page::Notifications => notifications(s),
    });
    out
}

// ---- parts -------------------------------------------------------------------------------------------------------

/// A card without a name over it, for a page whose own name says it.
pub(super) fn card(rows: Vec<El>) -> El {
    let n = rows.len();
    let mut card = glass_flat(col().w_full().radius(if on_tv() { 15.0 } else { 18.0 }).clip_rounded(if on_tv() { 15.0 } else { 18.0 }));
    for (i, r) in rows.into_iter().enumerate() {
        card = card.child(r);
        if i + 1 < n { card = card.child(el().key(format!("card-rule-{i}")).mx(if on_tv() { 14.0 } else { 16.0 }).h(1.0).fill(white(0.07))); }
    }
    card
}

pub(super) fn inset(e: El) -> El { el().w_full().px(if on_tv() { 14.0 } else { 16.0 }).py(if on_tv() { 8.0 } else { 10.0 }).child(e) }
pub(super) fn small(t: impl Into<String>) -> El { label(t, if on_tv() { tv_metrics::SETTINGS_SUB } else { 12.5 }, 400.0, white(0.6)).wrap() }

/// The words of a choice list in the active language. `segmented` wants a slice that outlives the view; there are only
/// five languages and a handful of lists, so each translated list is kept and handed out again.
fn choice_words(name: &'static str, keys: &[&str]) -> &'static [&'static str] {
    static KEPT: std::sync::OnceLock<std::sync::Mutex<Vec<(&'static str, &'static str, &'static [&'static str])>>> = std::sync::OnceLock::new();
    let tag = crate::i18n::tag();
    let kept = KEPT.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    let mut all = kept.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, _, words)) = all.iter().find(|(n, t, _)| *n == name && *t == tag) { return words; }
    let words: &'static [&'static str] = Box::leak(keys.iter().copied().map(|k| crate::i18n::text(crate::i18n::Key::named(crate::i18n::KEYS, k))).collect::<Vec<_>>().into_boxed_slice());
    all.push((name, tag, words));
    words
}
/// A field with its button beside it.
pub(super) fn entry(field: El, go: El) -> El { inset(row().w_full().gap(10.0).items_center().child(field).child(go)) }

/// Opens a form under its row, and closes it again. One is open at a time.
pub(super) fn opener(form: &'static str, s: &State, name: &str) -> El {
    let open = s.settings_form == Some(form);
    button(format!("open-{form}"), if open { crate::t!("Cancel") } else { name }, move |s, _| {
        if s.settings_form == Some(form) {
            s.settings_form = None;
        } else {
            s.adding_playlist = false;
            s.settings_form = Some(form);
        }
    })
}

/// The phone page's QR while `form` is the open Settings form on a TV.
fn phone_qr(s: &State, form: &str) -> Option<El> {
    if !on_tv() || s.dest != Dest::Settings { return None; }
    let qr: Vec<String> = s.phone_form_now(form)?.get("qr")?.as_array()?.iter().filter_map(|r| r.as_str().map(str::to_owned)).collect();
    (!qr.is_empty()).then(|| inset(row().w_full().justify_center().child(qr_block_sized(&qr, 140.0))))
}

// ---- Account & devices -------------------------------------------------------------------------------------------

pub(super) fn email(s: &State) -> Option<&str> { s.account_devices.as_ref()?["email"].as_str() }

/// The account's plan and whether it has it, where the account server says.
fn plan(s: &State) -> Option<(&str, bool)> { let p = &s.account_devices.as_ref()?["plan"]; Some((p["name"].as_str()?, p["active"] == true)) }

fn account(s: &State, w: f32) -> Vec<El> {
    if s.account.is_none() { return vec![card(vec![inset(small(crate::t!("Checking your account…")))])]; }
    if !s.in_account() { return vec![signed_out()]; }
    let same = crate::t!("Playlists, settings and watch history are the same on all your devices");
    let who = if s.settings_form == Some("sign-out") {
        setting(crate::t!("Sign out of this device?"), Some(crate::t!("Your playlists, history and profiles leave this device, and stay in your account. Or keep a copy here.")), row().gap(8.0).flex_wrap()
            .child(button("sign-out-no", crate::t!("Cancel"), |s, _| s.settings_form = None))
            .child(button("sign-out-keep", crate::t!("Keep a copy"), |s, _| { s.settings_form = None; s.sign_out(true); }))
            .child(main_button("sign-out", crate::t!("Sign out"), |s, _| { s.settings_form = None; s.sign_out(false); })))
    } else {
        setting(email(s).unwrap_or(crate::t!("Signed in")), plan(s).is_none().then_some(same), button("open-sign-out", crate::t!("Sign out"), |s, _| s.settings_form = Some("sign-out")))
    };
    let premium = plan(s).map(|(name, has)| if has { setting(&crate::tf!("settings.premiumPlan", "name" => name), Some(same), premium_pill(if on_tv() { 11.0 } else { 12.0 })) }
        else { setting(&crate::tf!("settings.premiumEnded", "name" => name), Some(crate::t!("Everything here still works. New changes stay on this device.")), el()) });
    let mut out = vec![card(std::iter::once(who).chain(premium).collect())];
    out.push(let_in(s, w));
    if let Some(d) = devices(s) { out.push(d); }
    out
}

fn signed_out() -> El {
    card(vec![setting(crate::t!("Not signed in"), Some(crate::t!("With zedTV Premium your playlists, settings and watch history are on every device. Everything here works without it.")),
        main_button("open-sign-in", crate::t!("Log in or sign up"), |s, tx| { s.open_sign_in(); if on_tv() { tx.focus_when_shown("signin-back", true); } }))])
}

/// A code to scan, with what to do beside it, or over it where it's narrow.
fn code_and_steps(qr: &[String], title: &str, steps: &str, extra: Option<El>, w: f32) -> El {
    let narrow = w < 430.0;
    let mut words = col().gap(8.0).child(label(title, if on_tv() { tv_metrics::SETTINGS_TITLE } else { 14.0 }, 600.0, c(INK)).wrap())
        .child(small(steps));
    if let Some(e) = extra { words = words.child(e); }
    let block = if qr.is_empty() { el() } else { qr_block_sized(qr, if on_tv() { 120.0 } else { 140.0 }) };
    inset(if narrow { col().w_full().gap(14.0).child(words.w_full()).child(row().w_full().justify_center().child(block)) }
        else { row().w_full().gap(20.0).items_center().child(block).child(words.grow(1.0).shrink().min_w(0.0)) })
}

/// Signed in: letting another device in, with its code or by giving it one.
fn let_in(s: &State, w: f32) -> El {
    let rows = if let Some((code, name, check)) = &s.approve_pending {
        let scanned = !s.scanned_key(code).is_empty();
        let who = if name.is_empty() { crate::t!("this device") } else { name.as_str() };
        let words = col().w_full().gap(6.0)
            .child(label(crate::tf!("settings.letInQuestion", "name" => who), if on_tv() { 15.0 } else { 17.0 }, 700.0, Color::WHITE).wrap())
            .child(small(if scanned { crate::t!("Only if it’s yours. It will get your playlists and everything else in your account.") }
                else { crate::t!("Only if it’s yours, and it’s showing this same number. It will get your playlists and everything else in your account.") }))
            // One that was scanned gave its own key, which says more than a number. An older account server doesn’t give one.
            .children((!scanned).then(|| label(if check.trim().is_empty() { pair_code_text(code) } else { check.trim().to_string() }, if on_tv() { 23.0 } else { 26.0 }, 700.0, Color::WHITE)));
        vec![inset(words.child(row().gap(10.0).pt(4.0)
            // Focus rests on the answer that lets nobody in.
            .child(button("approve-cancel", crate::t!("Don’t let it in"), |s, _| { s.cancel_join(); s.approve_pending = None; s.approve_code_edit = rune::TextEdit::new(""); s.account_note = None; }).autofocus())
            .child(main_button("approve-confirm", crate::t!("Let it in"), |s, _| s.approve_pair_confirm()))))]
    } else if let Some((_, qr, _)) = &s.join_showing {
        vec![code_and_steps(qr, crate::t!("Scan this on the other device"), crate::t!("On its login screen, choose Scan its code instead. You’ll be asked here before it’s let in."),
            Some(row().child(button("join-cancel", crate::t!("Cancel"), |s, _| { s.cancel_join(); s.account_note = None; }))), w)]
    } else {
        let mut rows = Vec::new();
        if cfg!(target_os = "android") && !on_tv() {
            rows.push(setting(crate::t!("Scan the code it’s showing"), None, main_button("approve-scan", crate::t!("Scan"), |s, _| s.start_qr_scan(false))));
        }
        rows.push(entry(text_field(&s.approve_code_edit, "approve-code", crate::t!("Type its code"), |s| &mut s.approve_code_edit), button("approve-check", crate::t!("Continue"), |s, _| s.approve_pair_check())));
        rows.push(setting(crate::t!("Or show a code here"), Some(crate::t!("For the other device to scan")), button("join-show", crate::t!("Show code"), |s, _| s.show_join_qr())));
        rows
    };
    section(crate::t!("Sign in another device"), rows)
}

/// The devices in the account, this one first. None while they aren't known, as with a server from before it told.
fn devices(s: &State) -> Option<El> {
    let list = s.account_devices.as_ref()?["devices"].as_array().filter(|l| !l.is_empty())?;
    let mut list: Vec<&serde_json::Value> = list.iter().collect();
    list.sort_by_key(|d| (d["this"] != true, -d["lastSeen"].as_i64().unwrap_or(0)));
    let rows = list.into_iter().filter_map(|d| {
        let id = d["id"].as_str()?.to_string();
        let (name, kind, this) = (d["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(crate::t!("A device")), d["kind"].as_str().unwrap_or(""), d["this"] == true);
        let seen = if this { crate::t!("This device").to_string() } else {
            ago(d["lastSeen"].as_i64().unwrap_or(0) / 1000).map_or_else(|| crate::t!("Signed in").to_string(), |t| crate::tf!("settings.lastUsed", "when" => t))
        };
        let asked = s.settings_remove.as_deref() == Some(id.as_str());
        let glyph = match kind { "phone" => &icons::PHONE, "tablet" => &icons::TABLET, "core" | "server" => &icons::SERVER, "desktop" => &icons::COMPUTER, "tv" => &icons::TV, _ => &icons::PHONE };
        let words = col().grow(1.0).shrink().min_w(0.0).gap(1.0)
            .child(label(name, if on_tv() { tv_metrics::SETTINGS_TITLE } else { 14.0 }, 600.0, c(INK)).wrap())
            .child(label(if asked { crate::t!("Sign it out of your account?").to_string() } else { seen }, if on_tv() { tv_metrics::SETTINGS_SUB } else { 12.0 }, 400.0, white(0.55)).wrap());
        let mut line = row().w_full().min_h(if on_tv() { tv_metrics::SETTINGS_ROW_MIN_H } else { 50.0 }).px(if on_tv() { 14.0 } else { 16.0 }).py(7.0).gap(12.0).items_center()
            .child(icon(glyph, 20.0).color(white(0.7))).child(words);
        if asked {
            line = line.child(button(format!("device-keep-{id}"), crate::t!("Cancel"), |s, _| s.settings_remove = None))
                .child(main_button(format!("device-out-{id}"), crate::t!("Sign out"), move |s, _| s.remove_account_device(id.clone())));
        } else if !this {
            // The same key as Cancel, so a remote stays where it is when the question comes.
            line = line.child(button(format!("device-keep-{id}"), crate::t!("Sign out"), move |s, _| s.settings_remove = Some(id.clone())));
        }
        Some(line)
    }).collect();
    Some(section(crate::t!("Your devices"), rows))
}

// ---- Playlists & services ----------------------------------------------------------------------------------------

fn sources(s: &State) -> Vec<El> {
    vec![section(crate::t!("Playlists"), playlists(s)), section(crate::t!("Media servers"), servers(s)), section(crate::t!("Watch history"), watch_history(s)),
        section(crate::t!("Stremio add-ons"), addons(s)), section(crate::t!("Debrid"), super::addons::debrid(s)), section(crate::t!("Movie and show details"), keys(s)),
        section(crate::t!("Bring things over"), super::addons::bring_over(s))]
}

fn playlists(s: &State) -> Vec<El> {
    let mut rows: Vec<El> = match &s.playlists {
        None => vec![inset(small(crate::t!("Loading…")))],
        Some(list) => list.iter().map(|p| playlist(s, p)).collect(),
    };
    if let Some(n) = &s.playlist_note { rows.push(inset(small(n.clone()))); }
    if s.adding_playlist { rows.extend(add_playlist(s)); } else {
        let none = s.playlists.as_ref().is_some_and(|l| l.is_empty());
        if let Some(f) = s.free.as_ref().filter(|f| f.on || f.chosen || !none) {
            rows.push(setting(crate::t!("Free to watch"), Some(if f.full || none { crate::t!("Free movies and channels") } else { crate::t!("A row of free movies on Home") }), toggle("free", crate::t!("Free to watch"), f.on, |s, _| { let on = !s.free.as_ref().is_some_and(|f| f.on); s.set_free("on", on); })));
            if f.on && !f.full && !none {
                rows.push(setting(crate::t!("Free channels"), Some(crate::t!("In Live TV, beside your own")), toggle("free-channels", crate::t!("Free channels"), f.channels_on, |s, _| { let on = !s.free.as_ref().is_some_and(|f| f.channels_on); s.set_free("channels", on); })));
            }
        }
        rows.push(setting(if none { crate::t!("No playlists yet") } else { crate::t!("Another playlist") }, Some(crate::t!("Xtream, M3U or Stalker")), button("add-playlist-open", crate::t!("Add"), |s, _| {
            s.settings_form = None;
            s.adding_playlist = true;
        })));
    }
    rows
}

fn playlist(s: &State, p: &crate::PlaylistRow) -> El {
    let kind = match p.kind.as_str() { "XTREAM" => "Xtream", "M3U" => "M3U", "STALKER" => "Stalker", other => other };
    let host = p.url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or(&p.url);
    let name = if p.name.is_empty() { host } else { &p.name };
    let (uid, on) = (p.uid.clone(), p.enabled);
    if s.settings_remove.as_deref() == Some(uid.as_str()) {
        return setting(&crate::tf!("settings.removeName", "name" => name), s.in_account().then_some(crate::t!("From all your devices")), row().gap(8.0)
            .child(button(format!("pl-remove-{uid}"), crate::t!("Cancel"), |s, _| s.settings_remove = None))
            .child(main_button(format!("pl-gone-{uid}"), crate::t!("Remove"), move |s, _| { s.settings_remove = None; s.remove_playlist(uid.clone()); })));
    }
    let (flip, gone) = (uid.clone(), uid.clone());
    let sub = if on { crate::tf!("settings.playlistMeta", "kind" => kind, "host" => host) } else { crate::tf!("settings.playlistMetaOff", "kind" => kind, "host" => host) };
    setting(name, Some(&sub), row().gap(8.0).items_center()
        .child(button(format!("pl-remove-{uid}"), crate::t!("Remove"), move |s, _| s.settings_remove = Some(gone.clone())))
        .child(button(format!("pl-toggle-{uid}"), if on { crate::t!("Turn off") } else { crate::t!("Turn on") }, move |s, _| s.set_playlist_enabled(flip.clone(), !on))))
}

fn add_playlist(s: &State) -> Vec<El> {
    let hint = match s.pl_kind { 1 => "https://example.com/list.m3u", 2 => "http://portal.example:8080", _ => "http://provider.example:8000" };
    let line = |f: El| row().w_full().child(f);
    let mut fields = col().w_full().gap(8.0)
        .child(line(text_field(&s.pl_name, "pl-name", crate::t!("Name (optional)"), |s| &mut s.pl_name)))
        .child(line(text_field(&s.pl_url, "pl-url", hint, |s| &mut s.pl_url)));
    fields = match s.pl_kind {
        2 => fields.child(line(text_field(&s.pl_mac, "pl-mac", crate::t!("MAC address (AA:BB:CC:DD:EE:FF)"), |s| &mut s.pl_mac))),
        1 => fields,
        _ => fields.child(line(text_field(&s.pl_user, "pl-user", crate::t!("Xtream username"), |s| &mut s.pl_user)))
            .child(line(text_field(&s.pl_pass, "pl-pass", crate::t!("Xtream password"), |s| &mut s.pl_pass))),
    };
    let mut out = vec![
        setting_choice(crate::t!("Kind"), None, segmented("pl-kind", &["Xtream", "M3U", "Stalker"], s.pl_kind as usize, |s, i, tx| { s.pl_kind = i as u8; s.stir(tx); })),
        inset(fields),
        inset(row().gap(10.0).child(main_button("add-playlist", crate::t!("Add playlist"), |s, _| s.add_playlist())).child(button("cancel-playlist", crate::t!("Cancel"), |s, _| s.adding_playlist = false))),
    ];
    if let Some(qr) = phone_qr(s, "xtream") { out.push(qr.key("playlist-qr")); }
    out
}

fn addons(s: &State) -> Vec<El> {
    let known = s.addons.as_ref().map_or(&[][..], |a| &a.addons[..]);
    let mut rows: Vec<El> = known.iter().map(|a| {
        let (ask, gone) = (a.id.clone(), a.id.clone());
        if s.settings_remove.as_deref() == Some(a.id.as_str()) {
            return setting(&crate::tf!("settings.removeName", "name" => a.name), s.in_account().then_some(crate::t!("From all your devices")), row().gap(8.0)
                .child(button(format!("addon-remove-{}", a.id), crate::t!("Cancel"), |s, _| s.settings_remove = None))
                .child(main_button(format!("addon-gone-{}", a.id), crate::t!("Remove"), move |s, _| { s.settings_remove = None; s.addon_action("remove", serde_json::json!({ "id": gone })); })));
        }
        setting(&a.name, Some(&a.host), button(format!("addon-remove-{}", a.id), crate::t!("Remove"), move |s, _| s.settings_remove = Some(ask.clone())))
    }).collect();
    if !known.is_empty() {
        const SIZES: [u64; 5] = [0, 5, 15, 30, 60];
        let largest = s.addons.as_ref().map_or(0, |a| a.largest_gb);
        let options = choice_words("addon-largest", &["Any", "5 GB", "15 GB", "30 GB", "60 GB"]);
        rows.push(setting_choice(crate::t!("Largest movie"), Some(crate::t!("What Play picks by itself. Episodes: half of it")), segmented("addon-largest", options,
            SIZES.iter().rposition(|n| *n <= largest).unwrap_or(0), |s, i, _| s.addon_action("limit", serde_json::json!({ "gb": SIZES[i] })))));
    }
    rows.push(setting(if known.is_empty() { crate::t!("No add-ons yet") } else { crate::t!("Another add-on") }, Some(crate::t!("Its streams are offered on each movie and episode")), opener("addon", s, crate::t!("Add"))));
    if s.settings_form == Some("addon") {
        rows.push(inset(col().w_full().gap(8.0)
            .child(row().w_full().child(text_field(&s.addon_edit, "addon-address", "https://…/manifest.json", |s| &mut s.addon_edit)))
            .child(row().pt(2.0).child(main_button("addon-add", if s.addon_busy { crate::t!("Adding…") } else { crate::t!("Add add-on") }, |s, _| {
                let address = s.addon_edit.text.trim().to_string();
                s.addon_action("add", serde_json::json!({ "address": address }));
            })))));
        if let Some(qr) = phone_qr(s, "addon") { rows.push(qr.key("addon-qr")); }
    }
    rows.extend(super::addons::catalog_rows(s));
    if let Some(note) = &s.addon_note { rows.push(inset(small(note.clone()))); }
    rows
}

fn servers(s: &State) -> Vec<El> {
    let mut rows = Vec::new();
    let known = s.servers.as_ref().and_then(|v| v["servers"].as_array()).map_or(&[][..], |l| l.as_slice());
    for server in known {
        let Some(key) = server["key"].as_str().map(str::to_string) else { continue };
        let kind = server["kind"].as_str().and_then(crate::model::ServerKind::parse).unwrap_or(crate::model::ServerKind::Jellyfin);
        let state = server["catalogError"].as_str().map_or_else(|| if server["refreshed"].is_null() { crate::t!("Loading its library…").to_string() }
            else { crate::tp!("settings.files", server["count"].as_u64().unwrap_or(0)) }, str::to_string);
        let name = server["name"].as_str().filter(|n| !n.trim().is_empty()).unwrap_or(kind.label());
        let row_key = format!("server-{key}");
        rows.push(setting(name, Some(&format!("{} · {state}", kind.label())),
            button(format!("disconnect-{key}"), crate::t!("Disconnect"), move |s, _| s.server_action_for(kind, "disconnect", Some(key.clone())))).key(row_key));
    }
    if let Some((kind, v)) = &s.server_pending {
        if let Some(code) = v["code"].as_str() {
            let sub = v["instructions"].as_str().filter(|t| !t.trim().is_empty()).map(str::to_string)
                .unwrap_or_else(|| crate::tf!("settings.enterInServer", "server" => kind.label()));
            let kind = *kind;
            let origin = kind.origin();
            rows.push(setting(&crate::tf!("settings.quickConnectCode", "kind" => kind.label(), "code" => code), Some(&sub),
                button(format!("{origin}-cancel"), crate::t!("Cancel"), move |s, _| s.server_action(kind, "quick-cancel"))).key(format!("{origin}-quick-row")));
            if let Some(url) = v["activate"].as_str().filter(|u| !u.trim().is_empty()) {
                rows.push(inset(small(crate::tf!("settings.openAndEnterCode", "url" => url))).key(format!("{origin}-quick-note")));
                if on_tv() {
                    let qr = qr_rows_cached(url);
                    if !qr.is_empty() { rows.push(inset(row().w_full().justify_center().child(qr_block_sized(qr.as_slice(), 120.0))).key(format!("{origin}-quick-qr"))); }
                }
            }
        }
    }
    for kind in crate::model::ServerKind::ALL {
        let origin = kind.origin();
        let count = known.iter().filter(|x| x["kind"].as_str() == Some(origin)).count();
        let open = s.settings_form == Some(origin);
        let mut add = row().gap(8.0);
        if count > 0 && !open {
            add = add.child(button(format!("{origin}-refresh"), crate::t!("Refresh"), move |s, _| s.server_action(kind, "refresh")));
        }
        let title = if count == 0 { crate::tf!("settings.yourServer", "kind" => kind.label()) } else { crate::tf!("settings.anotherServer", "kind" => kind.label()) };
        rows.push(setting(&title, Some(crate::t!("Its movies and shows join your library")), add.child(opener(origin, s, crate::t!("Connect")))).key(format!("server-kind-{origin}")));
        if open { rows.extend(server_form(s, kind)); }
    }
    if let Some(note) = &s.server_note { rows.push(inset(small(note.clone())).key("server-note")); }
    rows
}

fn server_form(s: &State, kind: crate::model::ServerKind) -> Vec<El> {
    let origin = kind.origin();
    let mut rows = Vec::new();
    if kind == crate::model::ServerKind::Jellyfin {
        rows.push(setting(crate::t!("Look on this network"), None, button("jellyfin-discover", crate::t!("Find servers"), |s, _| s.discover_servers())).key("jellyfin-discover-row"));
        for (i, found) in s.server_found.iter().enumerate() {
            let address = found["address"].as_str().unwrap_or("").to_string();
            let pick = address.clone();
            rows.push(setting(found["name"].as_str().unwrap_or("Jellyfin"), Some(&address),
                button(format!("jellyfin-found-{i}"), crate::t!("Choose"), move |s, _| s.server_address = rune::TextEdit::new(pick.clone()))).key(format!("jellyfin-found-{i}")));
        }
    }
    let line = |f: El| row().w_full().child(f);
    let hint = match kind {
        crate::model::ServerKind::Jellyfin | crate::model::ServerKind::Emby => "http://server:8096",
        crate::model::ServerKind::Silo => "https://silo.example",
        crate::model::ServerKind::Plex => "http://server:32400",
    };
    let mut fields = col().w_full().gap(8.0).child(line(text_field(&s.server_address, kind.address_key(), hint, |s| &mut s.server_address)));
    if kind.plex() {
        fields = fields.child(line(text_field(&s.server_token, "plex-token", crate::t!("Plex token"), |s| &mut s.server_token)));
    } else {
        fields = fields
            .child(line(text_field(&s.server_user, kind.user_key(), if kind == crate::model::ServerKind::Silo { crate::t!("Username # profile") } else { crate::t!("Username") }, |s| &mut s.server_user)))
            .child(line(text_field(&s.server_password, kind.password_key(), if kind == crate::model::ServerKind::Silo { crate::t!("Password # PIN") } else { crate::t!("Password") }, |s| &mut s.server_password)));
    }
    let mut go = row().gap(10.0).pt(2.0);
    if kind.plex() {
        go = go.child(main_button(format!("{origin}-password-signin"), crate::t!("Connect"), move |s, _| s.server_action(crate::model::ServerKind::Plex, "connect")));
    } else {
        go = go.child(main_button(format!("{origin}-password-signin"), crate::t!("Sign in"), move |s, _| s.server_action(kind, "password")));
        if kind.quick_connect() {
            go = go.child(button(format!("{origin}-quick"), crate::t!("Quick Connect"), move |s, _| s.server_action(kind, "quick-start")));
        }
    }
    rows.push(inset(fields.child(go)).key(format!("{origin}-form")));
    if let Some(qr) = phone_qr(s, origin) { rows.push(qr.key(format!("{origin}-qr"))); }
    rows
}

/// Trakt and Simkl for the profile this device is on: connect, wait for a code, sync or disconnect.
fn watch_history(s: &State) -> Vec<El> {
    let who = s.profile().map(|p| p.name.trim()).filter(|n| !n.is_empty()).map(str::to_string);
    let who = who.as_deref().unwrap_or(crate::t!("this profile"));
    let services = s.integrations.as_ref().and_then(|v| v["services"].as_array()).cloned().unwrap_or_default();
    let mut rows = Vec::new();
    for name in ["trakt", "simkl"] {
        let named = crate::service_name(name);
        let svc = services.iter().find(|v| v["name"].as_str() == Some(name));
        let connected = svc.is_some_and(|v| v["connected"] == true);
        let pending = s.integration_pending.as_ref().filter(|p| p["service"].as_str() == Some(name));
        let code = pending.and_then(|p| p["code"].as_str()).or_else(|| svc.and_then(|v| v["code"].as_str())).filter(|c| !c.is_empty());
        let url = pending.and_then(|p| p["url"].as_str()).filter(|u| !u.is_empty());
        if let Some(code) = code {
            let mut words = col().grow(1.0).shrink().min_w(0.0).gap(6.0)
                .child(label(crate::tf!("settings.connectNamed", "service" => named, "who" => who), if on_tv() { 15.0 } else { 14.0 }, 600.0, c(INK)).wrap())
                .child(label(code.to_string(), if on_tv() { 28.0 } else { 22.0 }, 700.0, c(INK)).key(format!("{name}-code")));
            if let Some(url) = url {
                words = words.child(small(crate::tf!("settings.goToAndEnterCode", "url" => url)));
            } else if !connected {
                words = words.child(small(crate::t!("Approve the code where you’re signed in")));
            }
            let mut line = row().w_full().gap(20.0).items_center();
            if on_tv() {
                if let Some(url) = url {
                    let qr = qr_rows_cached(url);
                    if !qr.is_empty() { line = line.child(qr_block_sized(qr.as_slice(), 120.0)); }
                }
            }
            rows.push(inset(line.child(words)
                .child(button(format!("{name}-cancel"), crate::t!("Cancel"), move |s, _| s.integration_action(name, "cancel")))));
            continue;
        }
        let errors = svc.and_then(|v| v["lastError"].as_str()).filter(|e| !e.trim().is_empty());
        let pending_count = svc.and_then(|v| v["pending"].as_u64()).unwrap_or(0);
        let sub = if connected {
            let user = svc.and_then(|v| v["user"].as_str()).filter(|u| !u.trim().is_empty()).unwrap_or(crate::t!("Connected"));
            match errors { Some(e) => format!("{user} · {e}"), None if pending_count > 0 => crate::tf!("settings.userWaiting", "user" => user, "pending" => pending_count), None => user.to_string() }
        } else { errors.unwrap_or(crate::t!("Watched on every device")).to_string() };
        let title = crate::tf!("settings.serviceWho", "service" => named, "who" => who);
        let control = if connected {
            let (sync_name, gone_name) = (name, name);
            row().gap(8.0).items_center()
                .child(button(format!("{name}-sync"), crate::t!("Sync now"), move |s, _| s.integration_action(sync_name, "sync")))
                .child(button(format!("{name}-disconnect"), crate::t!("Disconnect"), move |s, _| s.integration_action(gone_name, "disconnect")))
        } else {
            button(format!("{name}-connect"), crate::t!("Connect"), move |s, _| s.integration_action(name, "start"))
        };
        rows.push(setting(&title, Some(&sub), control));
    }
    if let Some(note) = &s.integration_note { rows.push(inset(small(note.clone()))); }
    rows
}

/// The keys for what's written about films and shows, and their scores.
fn keys(s: &State) -> Vec<El> {
    let tmdb_sub = match &s.tmdb_hint {
        Some(h) => crate::tf!("settings.tmdbHintSet", "hint" => h),
        None => crate::t!("Better posters, casts and descriptions. Free at themoviedb.org").to_string(),
    };
    let mut rows = vec![setting(crate::t!("TMDB key"), Some(&tmdb_sub),
        opener("tmdb", s, if s.tmdb_hint.is_some() { crate::t!("Change") } else { crate::t!("Add") })).key("setting-tmdb")];
    if s.settings_form == Some("tmdb") {
        rows.push(entry(text_field(&s.tmdb_key_edit, "tmdb-key", crate::t!("Paste your TMDB key"), |s| &mut s.tmdb_key_edit), main_button("save-tmdb", if s.tmdb_key_edit.text.trim().is_empty() && s.tmdb_hint.is_some() { crate::t!("Remove key") } else { crate::t!("Save") }, |s, _| s.save_tmdb_key())).key("tmdb-form"));
    }
    let omdb_sub = match &s.omdb_hint {
        Some(h) => crate::tf!("settings.omdbHintSet", "hint" => h),
        None => crate::t!("Adds IMDb, Rotten Tomatoes and Metacritic scores. Free at omdbapi.com").to_string(),
    };
    rows.push(setting(crate::t!("OMDb key"), Some(&omdb_sub),
        opener("omdb", s, if s.omdb_hint.is_some() { crate::t!("Change") } else { crate::t!("Add") })).key("setting-omdb"));
    if s.settings_form == Some("omdb") {
        rows.push(entry(text_field(&s.omdb_key_edit, "omdb-key", crate::t!("Paste your OMDb key"), |s| &mut s.omdb_key_edit), main_button("save-omdb", if s.omdb_key_edit.text.trim().is_empty() && s.omdb_hint.is_some() { crate::t!("Remove key") } else { crate::t!("Save") }, |s, _| s.save_omdb_key())).key("omdb-form"));
    }
    let mdblist_sub = match &s.mdblist_hint {
        Some(h) => crate::tf!("settings.mdblistHintSet", "hint" => h),
        None => crate::t!("Adds ratings and your lists on Home. Free at mdblist.com").to_string(),
    };
    rows.push(setting(crate::t!("MDBList key"), Some(&mdblist_sub), opener("mdblist", s, if s.mdblist_hint.is_some() { crate::t!("Change") } else { crate::t!("Add") })).key("setting-mdblist"));
    if s.settings_form == Some("mdblist") {
        rows.push(entry(text_field(&s.mdblist_key_edit, "mdblist-key", crate::t!("Paste your MDBList key"), |s| &mut s.mdblist_key_edit),
            main_button("save-mdblist", if s.mdblist_key_edit.text.trim().is_empty() && s.mdblist_hint.is_some() { crate::t!("Remove key") } else { crate::t!("Save") }, |s, _| s.save_mdblist_key())).key("mdblist-form"));
        if let Some(qr) = phone_qr(s, "mdblist") { rows.push(qr.key("mdblist-qr")); }
    }
    if let Some(note) = &s.mdblist_note { rows.push(inset(small(note.clone())).key("mdblist-note")); }
    if let Some(v) = &s.mdblist {
        if let Some(err) = v["error"].as_str().filter(|e| !e.trim().is_empty()) { rows.push(inset(small(err.to_string())).key("mdblist-error")); }
        if s.mdblist_hint.is_some() {
            let lists = v["lists"].as_array().map_or(&[][..], |l| l.as_slice());
            if lists.is_empty() { rows.push(inset(small(crate::t!("No lists yet."))).key("mdblist-none")); }
            for l in lists {
                let Some(id) = l["id"].as_i64() else { continue };
                let name = l["name"].as_str().unwrap_or(crate::t!("List"));
                let items = l["items"].as_u64().unwrap_or(0);
                let on = l["on"] == true;
                let sub = crate::tp!("settings.mdblistItems", items);
                rows.push(setting(name, Some(&sub), toggle(format!("mdblist-list-{id}"), crate::t!("Show on Home"), on, move |s, _| s.set_mdblist_row(id, !on))).key(format!("mdblist-row-{id}")));
            }
        }
    }
    rows
}

// ---- Playback ----------------------------------------------------------------------------------------------------

/// Whether Android-only controls are here: an Android phone, or the tests that run the phone layout on a computer.
fn android_phone(android: bool, phone: bool, test: bool) -> bool { (android || test) && phone }

/// Whether navigation sounds play here: a TV on an app with an audio player, not the silent website.
fn nav_sounds_here(wasm: bool, on_tv: bool) -> bool { on_tv && !wasm }

/// Whether a phone platform's settings (haptics, and Leaving on a phone) exist here: Android or the phone test layout,
/// never the website preview.
pub(crate) fn phone_settings_shown(wasm: bool) -> bool { !wasm && android_phone(cfg!(target_os = "android"), crate::notices::phone(), cfg!(test)) }

/// Whether the phone/desktop "When you leave the app" row belongs here.
pub(crate) fn leaving_shown(wasm: bool) -> bool { phone_settings_shown(wasm) && !on_tv() }

/// Whether the TV navigation-sound switch belongs here.
pub(crate) fn nav_sounds_shown(wasm: bool) -> bool { nav_sounds_here(wasm, on_tv()) }

/// Whether the subtitle controls have a player engine to draw and apply to: the website and a native build without mpv
/// have none, while the tests' stand-in engine counts.
fn subtitle_settings_shown(engine: bool, test: bool, website: bool) -> bool { (engine || test) && !website }

/// The hour after or before `h`, never the one at the other end.
fn next_hour(h: u8, other: u8, up: bool) -> u8 {
    let step = |h: u8| (h + if up { 1 } else { 23 }) % 24;
    let n = step(h);
    if n == other { step(n) } else { n }
}

/// An hour of the day with a button to either side.
fn hour_step(key: &'static str, hour: u8, set: fn(&mut crate::prefs::Prefs, bool)) -> El {
    let text = if crate::i18n::tag().starts_with("en") { format!("{} {}", (hour + 11) % 12 + 1, if hour < 12 { "AM" } else { "PM" }) } else { format!("{hour:02}:00") };
    let side = if on_tv() { tv_metrics::SEG_CHIP_H } else if compact() { TOUCH } else { 26.0 };
    let button = move |up: bool| el().key(format!("{key}-{}", if up { "more" } else { "less" })).size(side, side).radius(side / 2.0).center().cursor(Cursor::Pointer)
        .fill(white(0.10)).hover_fill(white(0.18)).tv().focus_fill(white(0.16)).label(if up { crate::t!("settings.reads.later") } else { crate::t!("settings.reads.earlier") })
        .focusable(true).press_on_return().on_press(move |s: &mut State, tx: &mut Tx| s.set_prefs(|p| set(p, up), tx))
        .child(label(if up { "+" } else { "−" }, 15.0, 600.0, Color::WHITE));
    row().key(key).gap(4.0).items_center().child(button(false)).child(el().w(if on_tv() { 60.0 } else { 54.0 }).center().child(label(text, if on_tv() { tv_metrics::SEG_LABEL } else { 13.0 }, 600.0, Color::WHITE))).child(button(true))
}

fn playback(s: &State) -> Vec<El> {
    let p = &s.prefs;
    #[allow(unused_mut)]
    let mut watching = vec![
        setting_choice(crate::t!("Picture quality"), Some(crate::t!("Display picks the best version your screen can show")),
            segmented("source-height", choice_words("source-height", &["settings.quality.display", "Highest", "720p", "1080p", "1440p", "4K"]),
            [0, 1, 720, 1080, 1440, 2160].iter().position(|h| *h == p.source_height).unwrap_or(0), |s, i, tx| s.set_source_height([0, 1, 720, 1080, 1440, 2160][i], tx))),
        #[cfg(engine)]
        setting(crate::t!("Play the next episode by itself"), None, toggle("autoplay", crate::t!("Play the next episode by itself"), p.autoplay, |s, tx| s.set_prefs(|p| p.autoplay = !p.autoplay, tx))),
        setting(crate::t!("Look up missing intros on IntroDB"), Some(crate::t!("When a title has no intro marker of its own, check IntroDB. This device only")),
            toggle("introdb", crate::t!("Look up missing intros on IntroDB"), p.introdb, |s, tx| s.set_prefs(|p| p.introdb = !p.introdb, tx))),
    ];
    watching.push(setting(crate::t!("settings.reads.title"), Some(crate::t!("settings.reads.hint")),
        toggle("read-hours", crate::t!("settings.reads.title"), p.read_hours.is_some(), |s, tx| s.set_prefs(|p| p.read_hours = if p.read_hours.is_some() { None } else { crate::prefs::READ_HOURS }, tx))));
    if let Some((from, to)) = p.read_hours {
        watching.push(setting_choice(crate::t!("settings.reads.between"), None, row().gap(if on_tv() { 8.0 } else { 6.0 }).items_center().flex_wrap()
            .child(hour_step("read-from", from, |p, up| if let Some((a, b)) = &mut p.read_hours { *a = next_hour(*a, *b, up); }))
            .child(label("–", 14.0, 500.0, white(0.6)))
            .child(hour_step("read-to", to, |p, up| if let Some((a, b)) = &mut p.read_hours { *b = next_hour(*b, *a, up); }))));
    }
    #[cfg(target_os = "android")]
    if on_tv() {
        watching.push(setting(crate::t!("Match frame rate"), Some(crate::t!("The screen changes its refresh rate to suit what’s playing")), toggle("match-fps", crate::t!("Match frame rate"), p.match_frame_rate, |s, tx| s.set_prefs(|p| p.match_frame_rate = !p.match_frame_rate, tx))));
    }
    if leaving_shown(website()) {
        use crate::outside::{Leaving, picture_allowed};
        let hint = match Leaving::of(p.leaving) {
            Leaving::Picture if !picture_allowed() => crate::t!("Picture in picture is off for zedTV in Android’s settings, so what’s playing pauses"),
            Leaving::Picture => crate::t!("What’s playing shrinks to a small window. Locking the phone pauses it"),
            Leaving::Sound => crate::t!("You go on hearing what’s playing, with the phone locked too"),
            Leaving::Pause => crate::t!("What’s playing pauses, with the phone locked too"),
        };
        watching.push(setting_choice(crate::t!("When you leave the app"), Some(hint),
            segmented("leaving", choice_words("leaving", &["Picture in picture", "Sound only", "Pause"]), p.leaving as usize, |s, i, tx| s.set_prefs(|p| p.leaving = i as u8, tx))));
    }
    let mut out = vec![card(watching)];
    // Subtitles are drawn over a player engine's picture; neither the website's player nor a native build without mpv has one.
    if subtitle_settings_shown(cfg!(engine), cfg!(test), website()) {
        out.push(super::subs::settings(s));
        out.extend(super::find_subs::settings(s));
    }
    #[cfg(engine)]
    {
        out.insert(1, section(crate::t!("Languages"), vec![
            setting_choice(crate::t!("Audio"), None, segmented("audio-language", choice_words("audio-language", &["File's default", "settings.languageEnglish", "Original"]), p.audio_language as usize, |s, i, tx| s.set_prefs(|p| p.audio_language = i as u8, tx))),
            setting_choice(crate::t!("Subtitles"), None, segmented("subtitles", choice_words("subtitles", &["Off", "settings.languageEnglish", "When the audio isn't English"]), p.subtitles as usize, |s, i, tx| s.set_prefs(|p| p.subtitles = i as u8, tx))),
        ]));
        let phone = cfg!(target_os = "android") && !on_tv();
        #[allow(unused_mut)]
        let mut kept = vec![setting_choice(if phone { crate::t!("Memory for movies on Wi-Fi") } else { crate::t!("Memory for movies") }, Some(crate::t!("More makes skipping instant further ahead and back. From the next movie")), memory_choice(p, false))];
        if phone { kept.push(setting_choice(crate::t!("Memory for movies on mobile data"), Some(crate::t!("Less uses less data when you stop early")), memory_choice(p, true))); }
        #[cfg(windows)]
        kept.push(setting(crate::t!("Disk cache"), Some(crate::t!("Keeps what you stream on disk too, up to 4 GB a movie")), toggle("disk-cache", crate::t!("Disk cache"), p.disk_cache, |s, tx| s.set_prefs(|p| p.disk_cache = !p.disk_cache, tx))));
        out.push(section(crate::t!("Loading ahead"), kept));
    }
    out
}

// ---- Notifications (a phone and a Windows PC) -------------------------------------------------------------------------------------

/// What lets the app show them, or doesn't.
fn system() -> &'static str { if crate::notices::phone() { "Android" } else if cfg!(target_os = "linux") && !cfg!(test) { "Linux" } else { "Windows" } }

/// Whose they are: the profile this device is on.
fn for_whom(s: &State) -> String {
    match s.profile().map(|p| p.name.trim()).filter(|n| !n.is_empty()) {
        Some(n) => crate::tf!("settings.forName", "name" => n),
        None => if crate::notices::phone() { crate::t!("On this phone").into() } else { crate::tf!("settings.onComputer", "name" => this_computer(false)) },
    }
}

fn notifications(s: &State) -> Vec<El> {
    let n = s.prefs.notify;
    let phone = crate::notices::phone();
    let mut out = Vec::new();
    crate::notices::look_again(s);
    if !crate::notices::allowed() {
        out.push(card(vec![setting(&crate::tf!("settings.notifyNotAllowed", "system" => system()), None, main_button("notify-allow", crate::t!("Allow"), |_, _| crate::notices::allow()))]));
    }
    let mut kinds = vec![
        setting(crate::t!("Games"), Some(crate::t!("When one you set a reminder for starts, or a team you follow plays")), toggle("notify-games", crate::t!("Games"), n.games, |s, tx| s.set_notify(|n| n.games = !n.games, tx))),
        setting(crate::t!("Programmes"), Some(crate::t!("When one you set a reminder for starts")), toggle("notify-programmes", crate::t!("Programmes"), n.programmes, |s, tx| s.set_notify(|n| n.programmes = !n.programmes, tx))),
        setting(crate::t!("New episodes"), Some(crate::t!("Of shows you’re watching or have on your watchlist. Never at night")), toggle("notify-episodes", crate::t!("New episodes"), n.episodes, |s, tx| s.set_notify(|n| n.episodes = !n.episodes, tx))),
    ];
    // A PC isn't told that a TV waits for text.
    if phone {
        kinds.push(setting(crate::t!("Typing for a TV"), Some(crate::t!("When you’re picked on a TV’s keyboard. No sound")), toggle("notify-typing", crate::t!("Typing for a TV"), n.typing, |s, tx| s.set_notify(|n| n.typing = !n.typing, tx))));
    }
    out.push(section(&for_whom(s), kinds));
    let downloads = match (n.downloads, phone) {
        (true, true) => crate::t!("While one runs, and when it’s done"),
        (false, true) => crate::t!("Off, a download only goes on while zedTV is open"),
        (_, false) => crate::t!("When one you started is done"),
    };
    let from = if phone { crate::t!("From this phone").to_string() } else { crate::tf!("settings.fromComputer", "name" => this_computer(false)) };
    out.push(section(&from, vec![
        setting(crate::t!("Downloads"), Some(downloads), toggle("notify-downloads", crate::t!("Downloads"), n.downloads, |s, tx| s.set_notify(|n| n.downloads = !n.downloads, tx))),
    ]));
    out
}

/// How much memory a film may take, from this device's sizes.
#[cfg(engine)]
fn memory_choice(p: &crate::prefs::Prefs, mobile: bool) -> El {
    let (sizes, _) = crate::prefs::memory_options(mobile);
    let (name, keys): (&'static str, &'static [&'static str]) = if !cfg!(target_os = "android") {
        ("memory-desktop", &["128 MB", "256 MB", "448 MB", "768 MB", "1 GB", "2 GB"])
    } else if crate::ui::tv_layout() {
        ("memory-tv", &["100 MB", "150 MB", "200 MB", "300 MB"])
    } else if mobile {
        ("memory-mobile", &["64 MB", "96 MB", "128 MB", "256 MB"])
    } else {
        ("memory-wifi", &["128 MB", "256 MB", "384 MB", "512 MB", "768 MB"])
    };
    let names = choice_words(name, keys);
    let on = sizes.iter().position(|mb| *mb == p.film_memory(mobile)).unwrap_or(0);
    if mobile {
        segmented("memory-mobile", names, on, |s, i, tx| s.set_prefs(|p| p.memory_mobile = crate::prefs::memory_options(true).0[i], tx))
    } else {
        segmented("memory", names, on, |s, i, tx| s.set_prefs(|p| p.memory = crate::prefs::memory_options(false).0[i], tx))
    }
}

// ---- Appearance --------------------------------------------------------------------------------------------------

fn look(s: &State) -> Vec<El> {
    let p = &s.prefs;
    let size_now = crate::tf!("settings.autoZoom", "percent" => format!("{:.0}", s.fit_zoom * 100.0));
    // The applied percent is always one of the steps (`card_grow_percent` snaps to them).
    let grow = [8u8, 10, 12, 15].iter().position(|x| *x == p.card_grow_percent(on_tv())).unwrap_or(0);
    let mut screen = vec![
        setting_choice(crate::t!("Interface size"), (p.size == 0).then_some(size_now.as_str()),
            segmented("size", choice_words("size-options", &["Auto", "100%", "115%", "130%", "150%"]), match p.size { 100 => 1, 115 => 2, 130 => 3, 150 => 4, _ => 0 },
            |s, i, tx| s.set_prefs(|p| p.size = [0, 100, 115, 130, 150][i], tx))),
        setting_choice(crate::t!("Glass"), None, segmented("glass", choice_words("glass-options", &["settings.glass.clear", "settings.glass.frosted", "settings.glass.solid"]), p.glass.min(2) as usize, |s, i, tx| s.set_prefs(|p| p.glass = i as u8, tx))),
        setting_choice(crate::t!("Background"), Some(crate::t!("Takes its colour from the art on screen")),
            segmented("background", choice_words("background-options", &["settings.background.moving", "settings.background.still", "settings.background.off"]), p.effective_background(on_tv()).min(2) as usize,
            |s, i, tx| s.set_prefs(|p| { p.background = i as u8; p.background_chosen = true; }, tx))),
        setting(crate::t!("Reduce motion"), None, toggle("reduce-motion", crate::t!("Reduce motion"), p.reduce_motion, |s, tx| s.set_prefs(|p| p.reduce_motion = !p.reduce_motion, tx))),
    ];
    // The new one is said as it's chosen, so it can be felt.
    if phone_settings_shown(website()) {
        screen.push(setting_choice(crate::t!("Haptics"), None, segmented("haptics", choice_words("haptics-options", &["settings.haptics.off", "settings.haptics.light", "settings.haptics.full"]), p.haptics.into(), |s, i, tx| {
            s.set_prefs(|p| p.haptics = i as u8, tx); haptics::say(Feel::On);
        })));
    }
    if nav_sounds_shown(website()) {
        screen.push(setting(crate::t!("Navigation sounds"), None, toggle("nav-sounds", crate::t!("Navigation sounds"), p.nav_sounds, |s, tx| s.set_prefs(|p| p.nav_sounds = !p.nav_sounds, tx))));
    }
    let mut posters = vec![
        setting(crate::t!("Titles under posters"), None, toggle("show-card-titles", crate::t!("Titles under posters"), p.show_card_titles(on_tv()), |s, tx| s.set_prefs(|p| p.show_card_titles = Some(!p.show_card_titles(on_tv())), tx))),
        setting_choice(crate::t!("Selected posters grow"), None, segmented("card-grow", choice_words("card-grow-options", &["8%", "10%", "12%", "15%"]), grow, |s, i, tx| s.set_prefs(|p| p.card_grow = Some([8, 10, 12, 15][i]), tx))),
        setting_choice(crate::t!("Continue watching"), None, segmented("continue-style", choice_words("continue-style-options", &["Combined", "Poster + episode"]), usize::from(p.continue_pair), |s, i, tx| s.set_prefs(|p| p.continue_pair = i == 1, tx))),
    ];
    if on_tv() { posters.push(setting(crate::t!("Rows move, not the selection"), None, toggle("rotate-carousels", crate::t!("Rows move, not the selection"), p.rotate_carousels, |s, tx| s.set_prefs(|p| p.rotate_carousels = !p.rotate_carousels, tx)))); }
    let mut out = vec![card(screen), section(crate::t!("Posters"), posters), section(crate::t!("Library filters"), vec![
        setting_choice(crate::t!("Several genres"), None, segmented("genre-match", choice_words("genre-options", &["Any of them", "All of them"]), usize::from(p.genre_match_all), |s, i, tx| s.set_prefs(|p| p.genre_match_all = i == 1, tx))),
        setting(crate::t!("Start with anime shown"), None, toggle("anime-default", crate::t!("Start with anime shown"), p.anime_default, |s, tx| { s.set_prefs(|p| p.anime_default = !p.anime_default, tx); s.anime.fill(s.prefs.anime_default); })),
        setting(crate::t!("Start with NSFW shown"), None, toggle("nsfw-default", crate::t!("Start with NSFW shown"), p.nsfw_default, |s, tx| { s.set_prefs(|p| p.nsfw_default = !p.nsfw_default, tx); s.nsfw.fill(s.prefs.nsfw_default); })),
    ])];
    if cfg!(any(windows, test)) && desktop_layout() {
        let hint = crate::tf!("settings.taskbarHint", "who" => this_computer(false));
        out.push(section(crate::t!("Taskbar"), vec![
            setting(crate::t!("Continue watching on the taskbar icon"), Some(&hint), toggle("taskbar-titles", crate::t!("Continue watching on the taskbar icon"), p.taskbar_titles, |s, tx| {
                s.set_prefs(|p| p.taskbar_titles = !p.taskbar_titles, tx);
                s.show_jump_list();
            })),
        ]));
    }
    out
}

// ---- Home server -------------------------------------------------------------------------------------------------

/// What the sharing row shows: whether sharing is effectively on, its explanation, and whether a launch override locks it.
#[cfg(all(not(any(target_arch = "wasm32", target_os = "android")), any(windows, target_os = "macos", feature = "mpv", test)))]
pub(crate) fn share_state(chosen: bool, forced: Option<bool>, computer: &str) -> (bool, String, bool) {
    let on = net::shares_with(chosen, forced);
    let sub = match forced {
        Some(true) => crate::t!("On in this launch: JASKTV_SHARE is set").to_string(),
        Some(false) => crate::t!("Off in this launch: another JASKTV_ variable starts a scratch copy").to_string(),
        None if chosen => crate::tf!("settings.sharePlays", "computer" => computer),
        None => crate::tf!("settings.shareCant", "computer" => computer),
    };
    (on, sub, forced == Some(false))
}

#[cfg(all(not(any(target_arch = "wasm32", target_os = "android")), any(windows, target_os = "macos", feature = "mpv", test)))]
fn share_row(s: &State, forced: Option<bool>) -> El {
    let (on, sub, locked) = share_state(s.prefs.share, forced, this_computer(false));
    // The press keeps the override the row was drawn with, so the choice and core agree.
    let flip = move |s: &mut State, _: &mut Tx| s.set_sharing_with(!s.prefs.share, forced);
    setting(crate::t!("Share with your TV and phone"), Some(&sub), toggle("share", crate::t!("Share with your TV and phone"), on, flip).disabled(locked))
}

fn server(s: &State) -> Vec<El> {
    crate::ui::downloads::watch_away(s);
    let (name, detail) = server_labels(s);
    let health = s.server_health.as_ref();
    let own = s.prefs.server_base.is_empty();
    // What this app talks to: the core inside it, unless a server was entered by address.
    let core = match health {
        _ if net::refused().is_some() => crate::tf!("settings.serverNoLonger", "base" => net::shown_base()),
        None => crate::t!("Checking…").into(),
        Some(h) if h["unreachable"] == true => crate::tf!("settings.serverUnreachable", "base" => net::shown_base()),
        Some(h) => {
            let version = h["version"].as_str().unwrap_or("?");
            if own { crate::tf!("settings.serverVersion", "version" => version) }
            else { crate::tf!("settings.serverVersionAway", "version" => version, "base" => net::shown_base()) }
        }
    };
    let mut status = Vec::new();
    // Nothing to say of one there isn't, where this is the server.
    if !(s.keeps_library() && matches!(s.server, ServerState::Offline | ServerState::Checking)) { status.push(
        setting(name, Some(&detail), button("refresh-server", crate::t!("Check"), |s, _| { if s.server_due.is_finite() { s.check_servers(); } s.load_server_health(); }))); }
    if let Some(away) = crate::ui::downloads::away_el(s, None, 12.0) {
        status.push(row().w_full().px(16.0).py(6.0).child(away));
    }
    // Another server has pages of its own.
    if !own { status.push(setting(crate::t!("This app runs on that server"), Some(&core), button("open-dashboard", crate::t!("Dashboard"), |s, _| net::open_dashboard(&s.handle)))); }
    else if !s.keeps_library() { status.push(setting(crate::t!("This app runs on its own"), Some(&core), el())); }
    if !own { status.push(setting(crate::t!("Go back to running on its own"), None, button("clear-server", crate::t!("Disconnect"), |s, _| s.set_manual_server(String::new(), String::new())))); }
    let mut pair = Vec::new();
    for (name, url) in &s.discovered {
        let (to, called) = (url.clone(), name.clone());
        pair.push(setting(name, Some(url), button(format!("peer-{url}"), crate::t!("Pair"), move |s, _| { s.settings_form = Some("server"); s.select_peer_server(to.clone(), called.clone()); })));
    }
    pair.push(setting(if s.keeps_library() { crate::t!("Use another computer as the server") } else if s.discovered.is_empty() { crate::t!("Connect to a server") } else { crate::t!("Another server") }, Some(crate::t!("With its address and the code it shows under Devices")), opener("server", s, crate::t!("Connect"))));
    if s.settings_form == Some("server") {
        let line = |f: El| row().w_full().child(f);
        let mut go = row().gap(10.0).pt(2.0).child(main_button("pair-server", crate::t!("Pair"), |s, _| s.pair_with_code()));
        if cfg!(target_os = "android") && !on_tv() { go = go.child(button("scan-pair-server", crate::t!("Scan its code"), |s, _| s.start_qr_scan(true))); }
        pair.push(inset(col().w_full().gap(8.0)
            .child(line(text_field(&s.server_addr_edit, "server-addr", "https://192.168.1.20:7000", |s| &mut s.server_addr_edit)))
            .child(line(text_field(&s.pair_code_edit, "pair-code", crate::t!("Pairing code"), |s| &mut s.pair_code_edit))).child(go)));
        pair.push(inset(col().w_full().gap(8.0).child(small(crate::t!("Or with its access secret, instead of a code")))
            .child(row().w_full().gap(10.0).items_center().child(text_field(&s.server_secret_edit, "server-secret", crate::t!("Access secret"), |s| &mut s.server_secret_edit))
                .child(button("set-server", crate::t!("Use"), |s, _| s.set_manual_server(s.server_addr_edit.text.clone(), s.server_secret_edit.text.clone()))))));
    }
    let mut out = Vec::new();
    if s.keeps_library() {
        #[allow(unused_mut)]
        let mut first = vec![manage::this_pc_line(s)];
        #[cfg(any(windows, target_os = "macos", feature = "mpv"))]
        first.push(share_row(s, net::share_override()));
        out.push(card(first));
        #[cfg(windows)]
        out.push(when_closed(s));
        out.extend(manage::this_pc(s));
        status.extend(pair);
        out.push(section(crate::t!("Another server"), status));
        return out;
    }
    out.push(card(status));
    out.push(section(crate::t!("Pair with a server"), pair));
    #[cfg(windows)]
    out.push(when_closed(s));
    out
}

#[cfg(windows)]
fn when_closed(s: &State) -> El {
    section(crate::t!("When zedTV is closed"), vec![
        setting(crate::t!("Keep running by the clock"), Some(&crate::tf!("settings.shareServer", "computer" => this_computer(false))), toggle("stay", crate::t!("Keep running by the clock"), s.prefs.stay, |s, _| {
            s.prefs.stay = !s.prefs.stay; s.save_prefs_checked(); crate::tray::show(&s.handle, s.prefs.stay); })),
        setting(crate::t!("Start with Windows"), Some(crate::t!("Without opening its window")), toggle("with-windows", crate::t!("Start with Windows"), s.prefs.with_windows, |s, _| s.set_with_windows(!s.prefs.with_windows))),
    ])
}

// ---- About -------------------------------------------------------------------------------------------------------

/// This version, and the newer one there is.
fn version(s: &State) -> El {
    use crate::updates::Step;
    let version = crate::updates::here();
    let look = || button("update-look", crate::t!("Check for updates"), |s: &mut State, _: &mut Tx| s.look_for_update(true));
    let now = |name: &str| main_button("update-now", name, |s: &mut State, _: &mut Tx| s.update_now());
    let here = crate::tf!("settings.versionOnly", "version" => &version);
    let (sub, control) = match &s.updates.step {
        Step::Unknown => (crate::tf!("settings.versionOnly", "version" => &version), look()),
        Step::Asking => (crate::tf!("settings.versionChecking", "here" => &here), el()),
        Step::Newest => (crate::tf!("settings.versionNewest", "here" => &here), look()),
        Step::NoAnswer => (crate::tf!("settings.versionNoAnswer", "here" => &here), look()),
        Step::Found(n) => (if cfg!(target_os = "android") {
            crate::tf!("settings.versionFoundNoRestart", "here" => &here, "version" => n.version)
        } else {
            crate::tf!("settings.versionFound", "here" => &here, "version" => n.version)
        }, now(crate::t!("Update"))),
        Step::Getting(n, p) => (crate::tf!("settings.versionDownloading", "version" => n.version, "percent" => p), el()),
        Step::Placing(n) if cfg!(target_os = "android") || crate::updates::packaged() => (crate::tf!("settings.versionAsks", "system" => system(), "version" => n.version), now(crate::t!("Update"))),
        Step::Placing(n) => (crate::tf!("settings.versionPlacing", "version" => n.version), el()),
        Step::Failed(n, why) => (crate::tf!("settings.versionFailed", "version" => n.version, "why" => why), now(crate::t!("Try again"))),
    };
    setting("zedTV", Some(&sub), control)
}

fn about(s: &State) -> Vec<El> {
    #[cfg(target_os = "android")]
    let player = if crate::android::player_engine_exo() { crate::t!("ExoPlayer, with MediaCodec") } else { crate::t!("mpv, with MediaCodec") };
    #[cfg(not(target_os = "android"))]
    let player = if cfg!(windows) { crate::t!("FFmpeg 8.1, on the graphics card") } else if cfg!(target_os = "macos") { crate::t!("mpv, with VideoToolbox") } else if cfg!(feature = "mpv") { "mpv" } else { crate::t!("The browser’s") };
    let mut rows = vec![if crate::updates::Updates::offered() { version(s) } else { setting("zedTV", Some(&crate::tf!("settings.versionOnly", "version" => env!("CARGO_PKG_VERSION"))), el()) }];
    if crate::updates::Updates::offered() {
        rows.push(setting_choice(crate::t!("Updates"), Some(if s.nightly_channel() { crate::t!("Nightly is built on your own computer") } else if s.dev_channel() { crate::t!("Dev has what’s new first, and more goes wrong in it") } else { crate::t!("Release has the versions that are ready") }),
            segmented("update-channel", if s.updates.nightly.is_some() { choice_words("update-channel-nightly", &["Release", "Dev", "Nightly"]) } else { choice_words("update-channel", &["Release", "Dev"]) }, s.update_channel(), |s, i, _| s.set_update_channel(i))));
    }
    rows.push(setting(crate::t!("Player"), Some(player), el()));
    if desktop_layout() {
        let keys = crate::tf!("settings.keysAnywhere", "key" => shortcuts::key_of(shortcuts::Do::List));
        rows.push(setting(crate::t!("Keyboard shortcuts"), Some(&keys), button("show-shortcuts", crate::t!("Show"), |s, _| s.keys.list = true)).key("about-keys"));
    }
    if on_tv() { rows.push(setting(crate::t!("Remote"), Some(crate::t!("Hold OK, or press Menu, for what else a movie, episode or channel can do · In a movie, ← → skip 10 s · In live TV, ↓ shows what else is on")), el()).key("about-remote")); }
    else if phone_layout() { rows.push(setting(crate::t!("Touch"), Some(crate::t!("Hold a movie, episode or channel for what else it can do · Tap twice at the left or right of a movie to skip 10 s")), el()).key("about-touch")); }
    // TMDB asks for its sentence, the list for its licence.
    rows.push(setting(crate::t!("Titles and pictures"), Some(crate::t!("TMDB. zedTV uses the TMDB API but is not endorsed or certified by TMDB. More about anime: AniList, and anime-lists by Fribb (Open Database License)")), el()));
    let matching = s.matching.as_ref().map(|m| crate::tf!("settings.matchingSummary", "film" => m.film_summary, "show" => m.show_summary));
    rows.push(setting(crate::t!("Playlist titles matched to TMDB"), matching.as_deref(), button("refresh-matching", if matching.is_some() { crate::t!("Refresh") } else { crate::t!("Show") }, |s, _| s.load_matching())));
    vec![card(rows)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_computer_that_keeps_a_library_calls_the_server_page_server() {
        assert_eq!(Page::Server.name(true), "Server");
        assert_eq!(Page::Server.name(false), "Home server", "a phone, TV or website is another device");
    }

    #[test]
    fn the_website_preview_has_no_recordings_page() {
        assert!(Page::all().any(|p| p == Page::Recordings));
        as_website(|| assert!(Page::all().all(|p| p != Page::Recordings)));
    }

    #[test]
    fn android_only_settings_are_only_where_they_work() {
        assert!(android_phone(true, true, false), "an Android phone");
        assert!(!android_phone(true, false, false), "an Android TV");
        assert!(!android_phone(false, true, false), "a phone preview on a computer");
        assert!(android_phone(false, true, true), "tests run the phone layout on a computer");
    }

    #[test]
    fn navigation_sounds_are_not_offered_on_the_silent_website() {
        assert!(nav_sounds_here(false, true), "a TV app with a player");
        assert!(!nav_sounds_here(true, true), "the website's TV is silent");
        assert!(!nav_sounds_here(false, false), "not on a computer or phone");
    }

    #[test]
    fn subtitle_settings_need_a_player_engine_and_are_not_on_the_website() {
        assert!(!subtitle_settings_shown(false, false, false), "a native build without mpv has no engine to draw subtitles");
        assert!(subtitle_settings_shown(true, false, false), "a build with a player engine");
        assert!(subtitle_settings_shown(false, true, false), "tests have the stand-in engine");
        assert!(!subtitle_settings_shown(true, false, true), "the website has no player engine");
        assert!(!subtitle_settings_shown(false, true, true), "a test pretending to be the website hides them too");
    }

    #[test]
    fn sharing_with_the_tv_and_phone_can_be_turned_off_and_on_again() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (900.0, 700.0), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, share: true, ..Default::default() }, None, true, true);
        s.set_sharing(false);
        assert!(!s.prefs.share);
        s.set_sharing(true);
        assert!(s.prefs.share);
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    thread_local! { static FORCED_IN_ROW: std::cell::Cell<Option<Option<bool>>> = const { std::cell::Cell::new(None::<Option<bool>>) }; }

    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    fn share_row_view(s: &State, _: &mut rune::Cx<State>) -> rune::El {
        share_row(s, FORCED_IN_ROW.with(|f| f.get().expect("a forced override for the rendered row")))
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    fn under_row(els: &[rune::ElementInfo], row_path: &str, fill: rune::Color) -> bool {
        els.iter().any(|e| e.fill == fill && (e.path == row_path || e.path.strip_prefix(row_path).is_some_and(|rest| rest.starts_with('/'))))
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    #[test]
    fn the_sharing_row_renders_the_effective_choice_and_forces() {
        for (chosen, forced) in [(true, None), (false, None), (true, Some(true)), (false, Some(true)), (true, Some(false)), (false, Some(false))] {
            FORCED_IN_ROW.with(|f| f.set(Some(forced)));
            let app = rune::App::new(rune::AppSpec::without_init("t", (520.0, 420.0), crate::ui::view));
            let prefs = crate::prefs::Prefs { welcomed: true, share: chosen, ..Default::default() };
            let s = crate::first_state(app.handle(), prefs, None, true, true);
            let mut rt = rune::Runtime::new(s, share_row_view, (520.0, 420.0), rune::Env::new(true, 1.0));
            for _ in 0..20 { rt.frame(1.0 / 60.0); }
            let (want_on, sub, locked) = share_state(chosen, forced, this_computer(false));
            let els = rt.elements();
            assert!(els.iter().any(|e| e.text.as_deref() == Some(sub.as_str())), "{sub}");
            let row = els.iter().find(|e| e.key.as_deref() == Some("toggle-share")).expect("rendered toggle-share");
            assert_eq!(row.label.as_deref(), Some("Share with your TV and phone"), "the switch is named for a screen reader");
            assert_eq!(row.disabled, locked, "disabled matches a forced Off: {chosen} {forced:?}");
            assert!(under_row(&els, &row.path, white(if want_on { 0.9 } else { 0.14 })), "the switch shows {want_on}: {chosen} {forced:?}");
            assert!(!under_row(&els, &row.path, white(if want_on { 0.14 } else { 0.9 })), "and not the opposite: {chosen} {forced:?}");
            let [x, y, w, h] = rt.presented("toggle-share").expect("positioned toggle-share").0;
            let (x, y) = (x + w / 2.0, y + h / 2.0);
            let before = net::last_share();
            rt.pointer_down(x, y); rt.frame(1.0 / 60.0); rt.pointer_up(x, y); rt.frame(1.0 / 60.0);
            if locked {
                assert_eq!(rt.state.prefs.share, chosen, "a locked switch keeps the choice");
                assert_eq!(net::last_share(), before, "and a locked switch sends nothing to core");
            } else {
                let next = !chosen;
                assert_eq!(rt.state.prefs.share, next, "an unlocked switch changes the choice");
                assert_eq!(net::last_share(), Some(net::shares_with(next, forced)), "and sends the effective value to core");
                assert_eq!(net::last_forced(), Some(forced), "with the override it was rendered with: {chosen} {forced:?}");
            }
        }
        FORCED_IN_ROW.with(|f| f.set(None));
    }

    /// Settings > Home server says how home is reached, as PC, phone and TV, and asks when no line is known.
    #[test]
    fn the_line_to_home_is_shown_on_the_home_server_settings_page() {
        let size = if on_tv() { (960.0, 540.0) } else if crate::ui::forced_phone() { (412.0, 900.0) } else { (1440.0, 900.0) };
        {
            let app = rune::App::new(rune::AppSpec::without_init("t", size, crate::ui::view));
            let mut p = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
            p.account = Some(crate::Account { account: "signed_in".into(), ..Default::default() });
            p.prefs.server_base = "http://home.invalid".into();
            p.server = ServerState::Connected(ServerStatus { name: "DESKTOP".into(), reachable: true, public: Some(true), ..Default::default() });
            p.dest = Dest::Settings;
            p.settings_page = Some(Page::Server);
            let before = p.dl.away_gen.load(std::sync::atomic::Ordering::SeqCst);
            let _ = server(&p);
            assert!(p.dl.away_gen.load(std::sync::atomic::Ordering::SeqCst) > before, "the page asks /api/away");
        }
        let app = rune::App::new(rune::AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.account = Some(crate::Account { account: "signed_in".into(), ..Default::default() });
        s.prefs.server_base = "http://home.invalid".into();
        s.server = ServerState::Connected(ServerStatus { name: "DESKTOP".into(), reachable: true, public: Some(true), ..Default::default() });
        *s.dl.away.lock().unwrap_or_else(|e| e.into_inner()) = vec![crate::ui::downloads::AwayLine { device: "home".into(), straight: false, ms: Some(42.0), bps: Some(2_000_000.0) }];
        if let Ok(mut at) = s.dl.away_at.lock() { *at = Some(rune::time::Instant::now()); }
        s.dest = Dest::Settings;
        s.settings_page = Some(Page::Server);
        let mut rt = rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0));
        let says = |rt: &rune::Runtime<State>, words: &str| rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains(words)));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("away-line-home").is_some(), "the Home server page carries the line");
        assert!(says(&rt, "Through a relay"));
        rt.update(|s, _| s.dl.away.lock().unwrap_or_else(|e| e.into_inner())[0].straight = true);
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("away-line-home").is_some() && says(&rt, "Straight to your home"));
        assert!(!says(&rt, "Through a relay"));
    }

    fn settings_rt(page: Page, fill: impl FnOnce(&mut State)) -> rune::Runtime<State> {
        let size = if crate::ui::on_tv() { (960.0, 540.0) } else if crate::ui::forced_phone() { (412.0, 1400.0) } else { (1440.0, 900.0) };
        let app = rune::App::new(rune::AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.library = Some(Default::default());
        fill(&mut s);
        s.dest = Dest::Settings;
        s.settings_page = Some(page);
        let mut rt = rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        rt
    }
    fn keys(rt: &rune::Runtime<State>) -> Vec<String> { rt.elements().iter().filter_map(|e| e.key.clone()).collect() }
    fn texts(rt: &rune::Runtime<State>) -> Vec<String> { rt.elements().into_iter().filter_map(|e| e.text).collect() }

    /// Every media server has its row and form, both watch-history services have their rows, and the MDBList key and lists are there.
    #[test]
    fn media_servers_watch_history_and_mdblist_have_their_rows_and_forms() {
        let servers = serde_json::json!({ "servers": [
            { "kind": "jellyfin", "key": "jf-a", "address": "http://a.test", "user": "u", "name": "Home", "count": 2, "refreshed": 1, "catalogError": null },
            { "kind": "emby", "key": "emby-b", "address": "http://b.test", "user": "u", "name": "Room", "count": 1, "refreshed": null, "catalogError": null },
            { "kind": "silo", "key": "silo-c", "address": "http://c.test", "user": "u", "name": "Silo", "count": 0, "refreshed": 1, "catalogError": "It is away" },
            { "kind": "plex", "key": "plex-d", "address": "http://d.test", "user": "u", "name": "Plex", "count": 3, "refreshed": 1, "catalogError": null }
        ] });
        let integrations = serde_json::json!({ "profile": "main", "services": [
            { "name": "trakt", "connected": true, "user": "sam", "code": null, "lastSync": 1, "lastError": null, "pending": 0 },
            { "name": "simkl", "connected": false, "user": "", "code": null, "lastSync": null, "lastError": null, "pending": 0 }
        ] });
        let mdblist = serde_json::json!({ "key": { "set": true, "last4": "1234" }, "lists": [{ "id": 5, "name": "Favourites", "items": 3, "on": false }], "rows": [], "error": null });
        let mut rt = settings_rt(Page::Sources, |s| {
            s.servers = Some(servers);
            s.integrations = Some(integrations);
            s.mdblist = Some(mdblist);
            s.mdblist_hint = Some("••••1234".into());
            s.profiles = vec![crate::model::Profile { id: "main".into(), name: "Jask".into(), active: true, ..Default::default() }];
        });
        let all = keys(&rt);
        for want in ["disconnect-jf-a", "disconnect-emby-b", "disconnect-silo-c", "disconnect-plex-d", "open-jellyfin", "open-emby", "open-silo",
            "open-plex", "trakt-sync", "trakt-disconnect", "simkl-connect", "toggle-mdblist-list-5"] {
            assert!(all.iter().any(|k| k == want), "{want} missing");
        }
        assert!(texts(&rt).iter().any(|t| t == "Trakt · Jask"), "the active profile names the watch-history row");
        for (kind, field, go, quick) in [
            ("jellyfin", "jellyfin-address", "jellyfin-password-signin", "jellyfin-quick"),
            ("emby", "server-address", "emby-password-signin", ""),
            ("silo", "server-address", "silo-password-signin", "silo-quick"),
            ("plex", "server-address", "plex-password-signin", ""),
        ] {
            // Land the removed form on the same frame: its exit spring would otherwise still list its keys.
            rt.update(|s, tx| { s.settings_form = Some(kind); tx.instant(); });
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            let all = keys(&rt);
            assert!(all.iter().any(|k| k == field), "{kind}: {field}");
            assert!(all.iter().any(|k| k == go), "{kind}: {go}");
            assert_eq!(all.iter().any(|k| k == "plex-token"), kind == "plex", "{kind}");
            assert_eq!(all.iter().any(|k| k == quick), !quick.is_empty(), "{kind}");
            if kind == "jellyfin" { assert!(all.iter().any(|k| k == "jellyfin-discover"), "Jellyfin finds servers"); }
            if kind == "silo" { assert!(!all.iter().any(|k| k == "jellyfin-discover"), "Silo has no network search"); }
        }
        rt.update(|s, _| s.settings_form = Some("mdblist"));
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        let all = keys(&rt);
        assert!(all.iter().any(|k| k == "mdblist-key") && all.iter().any(|k| k == "save-mdblist"));
        let mut rt = settings_rt(Page::Playback, |_| {});
        assert!(keys(&rt).iter().any(|k| k == "toggle-introdb"), "IntroDB has its switch on Playback");
    }

    /// On a TV a settings media-server form shows the phone page's code, as the setup form does.
    #[test]
    fn a_tv_settings_server_form_shows_the_phone_code() {
        if !crate::ui::on_tv() { return; }
        for form in ["jellyfin", "emby", "silo", "plex"] {
            let rt = settings_rt(Page::Sources, |s| {
                s.settings_form = Some(form);
                s.phone_form = Some(serde_json::json!({ "open": true, "qr": vec!["10".repeat(17); 33], "added": null }));
                s.phone_form_tag = Some((form, s.phone_form_gen));
                s.phone_form_asked = Some(form);
                s.phone_form_at = 1e9;
            });
            assert!(keys(&rt).iter().any(|k| k.starts_with("qr-")), "{form}: the phone page's code is drawn beside the form");
        }
        // Another form's code, or an older reply's, is never drawn under the open form.
        let mut rt = settings_rt(Page::Sources, |s| {
            s.settings_form = Some("emby");
            s.phone_form = Some(serde_json::json!({ "open": true, "qr": vec!["10".repeat(17); 33], "added": null }));
            s.phone_form_tag = Some(("jellyfin", 0));
            s.phone_form_asked = Some("emby");
            s.phone_form_at = 1e9;
        });
        assert!(!keys(&rt).iter().any(|k| k.starts_with("qr-")), "Jellyfin's code must not show under Emby");
        rt.update(|s, _| s.phone_form_tag = Some(("emby", s.phone_form_gen.wrapping_sub(1))));
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert!(!keys(&rt).iter().any(|k| k.starts_with("qr-")), "an older Emby reply must not show either");
        rt.update(|s, _| s.phone_form_tag = Some(("emby", s.phone_form_gen)));
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert!(keys(&rt).iter().any(|k| k.starts_with("qr-")), "the current Emby reply does");
    }

    /// On a TV the Settings add-on form shows the phone page's code too, as setup's add-on form does.
    #[test]
    fn a_tv_settings_addon_form_shows_the_phone_code() {
        if !crate::ui::on_tv() { return; }
        let rt = settings_rt(Page::Sources, |s| {
            s.settings_form = Some("addon");
            s.phone_form = Some(serde_json::json!({ "open": true, "qr": vec!["10".repeat(17); 33], "added": null }));
            s.phone_form_tag = Some(("addon", s.phone_form_gen));
            s.phone_form_asked = Some("addon");
            s.phone_form_at = 1e9;
        });
        let all = keys(&rt);
        assert!(all.iter().any(|k| k == "addon-address") && all.iter().any(|k| k == "addon-add"), "the add-on form is drawn");
        assert!(all.iter().any(|k| k.starts_with("qr-")), "the phone page's code is drawn beside the add-on form");
    }

    /// On a TV the Settings add-playlist form shows the phone page's code too, as setup's playlist form does.
    #[test]
    fn a_tv_settings_add_playlist_form_shows_the_phone_code() {
        if !crate::ui::on_tv() { return; }
        let rt = settings_rt(Page::Sources, |s| {
            s.adding_playlist = true;
            s.phone_form = Some(serde_json::json!({ "open": true, "qr": vec!["10".repeat(17); 33], "added": null }));
            s.phone_form_tag = Some(("xtream", s.phone_form_gen));
            s.phone_form_asked = Some("xtream");
            s.phone_form_at = 1e9;
        });
        let all = keys(&rt);
        assert!(all.iter().any(|k| k == "pl-url") && all.iter().any(|k| k == "add-playlist"), "the playlist form is drawn");
        assert!(all.iter().any(|k| k.starts_with("qr-")), "the phone page's code is drawn beside the playlist form");
    }

    /// On a TV opening one Settings form closes the other, so only the current form and its phone page remain.
    #[test]
    fn opening_one_settings_form_closes_the_other() {
        if !crate::ui::on_tv() { return; }
        let _ = crate::net::take_test_phone_posts();
        let mut rt = settings_at((960.0, 3000.0), Some(Page::Sources), |s| { s.playlists = Some(Vec::new()); });
        // Rune still lists a closing form's keys while it leaves.
        let land = |rt: &mut rune::Runtime<State>| { rt.settle_all(); rt.frame(1.0 / 60.0); };
        click(&mut rt, "open-jellyfin");
        land(&mut rt);
        assert_eq!(rt.state.settings_form, Some("jellyfin"));
        assert!(!rt.state.adding_playlist);
        assert_eq!(rt.state.phone_form_name(), "jellyfin");
        let all = keys(&rt);
        assert!(all.iter().any(|k| k == "jellyfin-address") && !all.iter().any(|k| k == "pl-url"), "only the server form is drawn");
        rt.update(|s, tx| { let now = tx.clock(); s.follow_phone_form(now, tx); });
        let posts = crate::net::take_test_phone_posts();
        assert_eq!(posts.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>(), ["/api/phone-form/jellyfin"]);

        click(&mut rt, "add-playlist-open");
        land(&mut rt);
        assert!(rt.state.settings_form.is_none() && rt.state.adding_playlist, "the playlist form replaces the server form");
        assert_eq!(rt.state.phone_form_name(), "xtream");
        let all = keys(&rt);
        assert!(all.iter().any(|k| k == "pl-url") && !all.iter().any(|k| k == "jellyfin-address"), "only the playlist form is drawn");
        rt.update(|s, tx| { let now = tx.clock() + 2.0; s.follow_phone_form(now, tx); });
        let posts = crate::net::take_test_phone_posts();
        assert_eq!(posts.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>(), ["/api/phone-form/xtream"]);

        click(&mut rt, "open-jellyfin");
        land(&mut rt);
        assert_eq!(rt.state.settings_form, Some("jellyfin"));
        assert!(!rt.state.adding_playlist);
        assert_eq!(rt.state.phone_form_name(), "jellyfin");
        let all = keys(&rt);
        assert!(all.iter().any(|k| k == "jellyfin-address") && !all.iter().any(|k| k == "pl-url"), "the playlist form closes again");
        rt.update(|s, tx| { let now = tx.clock() + 3.0; s.follow_phone_form(now, tx); });
        let posts = crate::net::take_test_phone_posts();
        assert_eq!(posts.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>(), ["/api/phone-form/jellyfin"]);
        let _ = crate::net::take_test_phone_posts();
    }

    /// On a TV leaving Sources closes the playlist form and tells core to close its phone page.
    #[test]
    fn leaving_sources_closes_the_playlist_phone_page() {
        if !crate::ui::on_tv() { return; }
        let _ = crate::net::take_test_phone_posts();
        let mut rt = settings_at((960.0, 540.0), Some(Page::Sources), |s| {
            s.playlists = Some(Vec::new());
            s.adding_playlist = true;
            s.phone_form = Some(serde_json::json!({ "open": true, "qr": vec!["10".repeat(17); 33], "added": null }));
            s.phone_form_tag = Some(("xtream", s.phone_form_gen));
            s.phone_form_asked = Some("xtream");
            s.phone_form_at = 1e9;
        });
        assert_eq!(rt.state.phone_form_name(), "xtream");
        click(&mut rt, &Page::Playback.key());
        assert_eq!(rt.state.settings_page, Some(Page::Playback));
        assert!(!rt.state.adding_playlist, "leaving Sources closes the playlist form");
        assert_eq!(rt.state.phone_form_name(), "close");
        rt.update(|s, tx| { let now = tx.clock(); s.follow_phone_form(now, tx); });
        let posts = crate::net::take_test_phone_posts();
        assert_eq!(posts.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>(), ["/api/phone-form/close"]);
        let _ = crate::net::take_test_phone_posts();
    }

    /// The website's Playback has no subtitle settings, so its phone list does not name a subtitle state either.
    #[test]
    fn the_websites_playback_summary_does_not_name_subtitles_it_cannot_set() {
        let rt = settings_rt(Page::Playback, |_| {});
        assert!(now_line(&rt.state, Page::Playback).is_some(), "a native Playback list says the subtitle state");
        as_website(|| assert_eq!(now_line(&rt.state, Page::Playback), None, "the website's Playback has no subtitle state to say"));
    }

    /// The IntroDB switch is saved for this device.
    #[test]
    fn the_hours_for_reading_files_are_set_an_hour_at_a_time() {
        assert_eq!([next_hour(3, 6, true), next_hour(5, 6, true), next_hour(0, 6, false), next_hour(6, 5, false)], [4, 7, 23, 4], "never the hour at the other end");
        let mut rt = settings_rt(Page::Playback, |_| {});
        assert_eq!(rt.state.prefs.read_hours, Some((3, 6)));
        click(&mut rt, "read-to-more");
        assert_eq!(rt.state.prefs.read_hours, Some((3, 7)));
        assert_eq!(crate::prefs::enrolled_map(&rt.state.prefs)["readHours"], "3-7");
        click(&mut rt, "toggle-read-hours");
        assert!(rt.state.prefs.read_hours.is_none() && rt.presented("read-to-more").is_none());
        assert_eq!(crate::prefs::enrolled_map(&rt.state.prefs)["readHours"], "off");
    }

    #[test]
    fn the_introdb_switch_is_saved_for_this_device() {
        let mut rt = settings_rt(Page::Playback, |_| {});
        let [x, y, w, h] = rt.presented("toggle-introdb").expect("the IntroDB switch").0;
        let (x, y) = (x + w / 2.0, y + h / 2.0);
        assert!(rt.state.prefs.introdb);
        rt.pointer_down(x, y); rt.frame(1.0 / 60.0); rt.pointer_up(x, y); rt.frame(1.0 / 60.0);
        assert!(!rt.state.prefs.introdb, "the switch is off");
        let back: crate::prefs::Prefs = serde_json::from_value(serde_json::to_value(&rt.state.prefs).unwrap()).unwrap();
        assert!(!back.introdb, "off is kept across a restart on this device");
        rt.pointer_down(x, y); rt.frame(1.0 / 60.0); rt.pointer_up(x, y); rt.frame(1.0 / 60.0);
        assert!(rt.state.prefs.introdb, "and can be turned on again");
    }

    /// A secret typed into a server or MDBList field is never drawn in words.
    #[test]
    fn a_secret_is_never_echoed_in_settings() {
        for form in ["plex", "mdblist"] {
            let rt = settings_rt(Page::Sources, |s| {
                s.settings_form = Some(form);
                s.server_token = rune::TextEdit::new("plex-secret-77").secure();
                s.server_password = rune::TextEdit::new("pw-secret-88").secure();
                s.mdblist_key_edit = rune::TextEdit::new("mdb-secret-99").secure();
            });
            for e in rt.elements() {
                for text in [e.text.as_deref(), e.label.as_deref(), e.accessible_name.as_deref(), e.help.as_deref()].into_iter().flatten() {
                    assert!(!text.contains("plex-secret-77") && !text.contains("pw-secret-88") && !text.contains("mdb-secret-99"), "{form}: {text:?}");
                }
            }
        }
    }

    /// Signing out forgets the keys and server details typed into forms, not only the saved status.
    #[test]
    fn signing_out_clears_the_server_and_mdblist_form_state() {
        let mut rt = settings_rt(Page::Sources, |s| {
            s.server_address = rune::TextEdit::new("http://home.test:8096");
            s.server_user = rune::TextEdit::new("sam");
            s.server_password = rune::TextEdit::new("pw-secret-88").secure();
            s.server_token = rune::TextEdit::new("plex-secret-77").secure();
            s.server_secret_edit = rune::TextEdit::new("server-secret-66").secure();
            s.server_addr_edit = rune::TextEdit::new("http://manual.test:7000");
            s.pair_code_edit = rune::TextEdit::new("ABCD2345");
            s.approve_code_edit = rune::TextEdit::new("EFGH6789");
            s.server_found = vec![serde_json::json!({ "address": "http://found.test", "name": "NAS" })];
            s.server_kind = crate::model::ServerKind::Silo;
            s.tmdb_key_edit = rune::TextEdit::new("tmdb-secret-55").secure();
            s.omdb_key_edit = rune::TextEdit::new("omdb-secret-44").secure();
            s.tmdb_hint = Some("••••5555".into());
            s.omdb_hint = Some("••••4444".into());
            s.pl_name = rune::TextEdit::new("Home IPTV");
            s.pl_url = rune::TextEdit::new("http://iptv.test:8000");
            s.pl_user = rune::TextEdit::new("viewer");
            s.pl_pass = rune::TextEdit::new("pl-secret-33").secure();
            s.pl_mac = rune::TextEdit::new("AA:BB:CC:DD:EE:FF");
            s.mdblist_key_edit = rune::TextEdit::new("mdb-secret-99").secure();
            s.mdblist_hint = Some("••••1234".into());
            s.addon_edit = rune::TextEdit::new("https://addon.test/addon-secret-22/manifest.json");
            s.addon_note = Some("Couldn’t add it".into());
            s.adding_playlist = true;
        });
        rt.update(|s, _| s.forget_account());
        assert!(rt.state.server_address.text.is_empty() && rt.state.server_user.text.is_empty());
        assert!(rt.state.server_password.text.is_empty() && rt.state.server_token.text.is_empty());
        assert!(rt.state.server_secret_edit.text.is_empty() && rt.state.server_addr_edit.text.is_empty());
        assert!(rt.state.pair_code_edit.text.is_empty() && rt.state.approve_code_edit.text.is_empty());
        assert!(rt.state.server_found.is_empty());
        assert_eq!(rt.state.server_kind, crate::model::ServerKind::Jellyfin);
        assert!(rt.state.tmdb_key_edit.text.is_empty() && rt.state.omdb_key_edit.text.is_empty());
        assert_eq!((rt.state.tmdb_hint.as_deref(), rt.state.omdb_hint.as_deref()), (None, None));
        assert!(rt.state.pl_name.text.is_empty() && rt.state.pl_url.text.is_empty() && rt.state.pl_user.text.is_empty());
        assert!(rt.state.pl_pass.text.is_empty() && rt.state.pl_mac.text.is_empty());
        assert!(rt.state.mdblist_key_edit.text.is_empty());
        assert_eq!(rt.state.mdblist_hint, None);
        assert!(rt.state.addon_edit.text.is_empty() && rt.state.addon_note.is_none());
        assert!(!rt.state.adding_playlist, "the open playlist form closes with the account");
    }

    /// Opening the import wizard closes the playlist form, since both use the Settings form slot.
    #[test]
    fn opening_the_import_wizard_closes_the_playlist_form() {
        let mut rt = settings_rt(Page::Sources, |s| s.adding_playlist = true);
        rt.update(|s, tx| crate::ui::import::open(s, tx));
        assert!(!rt.state.adding_playlist, "the playlist form closes when the wizard opens");
        assert_eq!(rt.state.settings_form, Some("import"));
    }

    /// Re-entering Settings starts with no archived playlist form left open.
    #[test]
    fn returning_to_settings_clears_an_abandoned_playlist_form() {
        let mut rt = settings_rt(Page::Playback, |s| s.adding_playlist = true);
        rt.update(|s, tx| s.select(Dest::Settings, tx));
        assert!(!rt.state.adding_playlist);
    }

    /// Switching a list on stores the answer and asks Home for both kinds again; a refusal changes neither.
    #[test]
    fn a_list_toggle_updates_home() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (900.0, 700.0), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.clock = 12.0;
        s.mdblist = Some(serde_json::json!({ "key": { "set": true, "last4": "1234" }, "lists": [{ "id": 5, "name": "Favourites", "items": 3, "on": false }], "rows": [], "error": null }));
        let before = s.home_requests;
        let answer = serde_json::json!({ "key": { "set": true, "last4": "1234" },
            "lists": [{ "id": 5, "name": "Favourites", "items": 3, "on": true }],
            "rows": [{ "id": "mdblist-5", "title": "Favourites", "style": "posters", "items": [] }], "error": null });
        s.mdblist_reply(Ok(answer));
        assert_eq!(s.mdblist.as_ref().unwrap()["lists"][0]["on"], true);
        assert_eq!(s.home_requests, [before[0] + 1, before[1] + 1], "both Homes are asked again after the toggle");
        let kept = s.mdblist.clone();
        let after = s.home_requests;
        s.mdblist_reply(Err("MDBList is busy; try later".into()));
        assert_eq!(s.mdblist, kept, "a failure keeps what was shown");
        assert_eq!(s.home_requests, after, "and asks Home for nothing");
        assert!(s.mdblist_note.as_deref().is_some_and(|n| n.contains("MDBList")));
        // A later good answer clears the old note, so it isn't shown beside a list that now works.
        s.mdblist_reply(Ok(serde_json::json!({ "key": { "set": true, "last4": "1234" }, "lists": [], "rows": [], "error": null })));
        assert_eq!(s.mdblist_note, None);
    }

    /// A 200 after a list switch keeps the saved state and shows core's standing fetch note while Home reloads.
    #[test]
    fn a_saved_list_stays_on_with_a_fetch_note() {
        let _offline = Offline::new();
        let mut rt = settings_rt(Page::Sources, |s| {
            s.mdblist_hint = Some("••••1234".into());
            s.mdblist = Some(serde_json::json!({ "key": { "set": true, "last4": "1234" }, "lists": [{ "id": 5, "name": "Favourites", "items": 3, "on": false }], "rows": [], "error": null }));
        });
        let before = rt.state.home_requests;
        let saved = serde_json::json!({ "key": { "set": true, "last4": "1234" },
            "lists": [{ "id": 5, "name": "Favourites", "items": 3, "on": true }],
            "rows": [{ "id": "mdblist-5", "title": "Favourites", "style": "posters", "items": [] }],
            "error": "MDBList is busy; try later" });
        rt.update(|s, _| s.mdblist_reply(Ok(saved)));
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert_eq!(rt.state.mdblist.as_ref().unwrap()["lists"][0]["on"], true, "the saved switch stays on");
        assert_eq!(rt.state.home_requests, [before[0] + 1, before[1] + 1], "both Homes are asked again");
        assert!(texts(&rt).iter().any(|t| t == "MDBList is busy; try later"), "core's standing fetch note is shown");
    }

    /// A refused list switch shows core's own words, not a fixed line.
    #[test]
    fn a_refused_mdblist_toggle_shows_cores_words() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (900.0, 700.0), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.mdblist_reply(Ok(serde_json::json!({ "error": "Add an MDBList key first." })));
        assert_eq!(s.mdblist_note.as_deref(), Some("Add an MDBList key first."));
    }

    /// An unnamed profile is called this profile in watch history, never its id.
    #[test]
    fn an_unnamed_profile_is_called_this_profile_in_watch_history() {
        let rt = settings_rt(Page::Sources, |s| {
            s.integrations = Some(serde_json::json!({ "profile": "main", "services": [] }));
            s.profiles = vec![crate::model::Profile { id: "main".into(), name: String::new(), active: true, ..Default::default() }];
        });
        let expected = crate::tf!("settings.serviceWho", "service" => "Trakt", "who" => crate::t!("this profile"));
        let words = texts(&rt);
        assert!(words.iter().any(|t| t == &expected), "the row uses plain words, not the id: {words:?}");
        assert!(!words.iter().any(|t| t.contains("Trakt · main")), "the profile id is never shown: {words:?}");
    }

    /// Switching profiles in Settings clears the last one's watch history and asks for the new one's.
    #[test]
    fn switching_profiles_reloads_watch_history_in_settings() {
        let _offline = Offline::new();
        let size = if crate::ui::on_tv() { (960.0, 540.0) } else if crate::ui::forced_phone() { (412.0, 1400.0) } else { (1440.0, 900.0) };
        let app = rune::App::new(rune::AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.library = Some(Default::default());
        s.dest = Dest::Settings;
        s.settings_page = Some(Page::Sources);
        s.profiles = vec![crate::model::Profile { id: "main".into(), name: "Jask".into(), active: true, ..Default::default() }];
        s.integrations = Some(serde_json::json!({ "profile": "main", "services": [{ "name": "trakt", "connected": true, "user": "sam" }] }));
        s.integration_pending = Some(serde_json::json!({ "service": "trakt", "code": "ABCD-1234", "interval": 5 }));
        s.integration_note = Some("Connected Trakt".into());
        let mut rt = app.with_state(s).headless_runtime(size, rune::Env::new(true, 1.0));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        crate::net::test_get("/api/integrations", Ok(serde_json::json!({ "profile": "sam", "services": [] }).to_string()));
        rt.update(|s, tx| s.take_profiles(serde_json::json!({ "profiles": [
            { "id": "main", "name": "Jask", "active": false },
            { "id": "sam", "name": "Sam", "active": true }
        ] }), tx));
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert!(rt.state.integration_pending.is_none(), "the old profile's pending code goes");
        assert!(rt.state.integration_note.is_none(), "and its note");
        assert_eq!(rt.state.integrations.as_ref().and_then(|v| v["profile"].as_str()), Some("sam"), "Settings asks for the new profile's services");
    }

    /// A Silo Quick Connect code on a TV shows a QR code for its address, built once while it stays up.
    #[test]
    fn a_silo_quick_connect_code_has_a_qr_on_a_tv() {
        let mut rt = settings_rt(Page::Sources, |s| {
            s.server_pending = Some((crate::model::ServerKind::Silo, serde_json::json!({
                "code": "482913", "instructions": "Open https://silo.test/activate and enter the code.", "activate": "https://silo.test/activate"
            })));
        });
        let all = keys(&rt);
        assert!(all.iter().any(|k| k == "silo-cancel"), "Cancel is beside the code");
        assert_eq!(all.iter().any(|k| k.starts_with("qr-")), crate::ui::on_tv(), "a TV shows a QR for the address to open on a phone");
        if on_tv() {
            crate::ui::QR_BUILDS.with(|c| c.set(0));
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            assert_eq!(crate::ui::QR_BUILDS.with(|c| c.get()), 0, "the held Silo QR is built once");
        }
    }

    /// On a TV a watch-history sign-in shows its code beside a QR code, and on every layout Cancel is there.
    #[test]
    fn a_watch_history_code_has_a_qr_on_a_tv() {
        let mut rt = settings_rt(Page::Sources, |s| {
            s.integrations = Some(serde_json::json!({ "profile": "main", "services": [] }));
            s.integration_pending = Some(serde_json::json!({
                "service": "trakt", "code": "ABCD-1234", "url": "https://trakt.tv/activate", "interval": 5
            }));
        });
        let all = keys(&rt);
        assert!(all.iter().any(|k| k == "trakt-code"), "the code is shown");
        assert!(all.iter().any(|k| k == "trakt-cancel"), "and Cancel is beside it");
        assert_eq!(all.iter().any(|k| k.starts_with("qr-")), crate::ui::on_tv(), "only a TV draws the QR code");
        assert!(texts(&rt).iter().any(|t| t.contains("https://trakt.tv/activate")), "the address is shown on every layout");
    }

    /// A long address still makes a square QR code: the app asks core's maker, which has no short hand-rolled limit.
    #[test]
    fn a_long_address_makes_a_qr_code_with_cores_maker() {
        let url = format!("https://trakt.tv/activate?code={}", "a".repeat(160));
        let rows = crate::ui::qr_rows_cached(&url);
        assert!(rows.len() > 21 && rows.iter().all(|r| r.len() == rows.len()), "a long address still makes a square QR code");
    }

    /// The watch-history QR code on a TV is built once for its address, not rebuilt from scratch every frame.
    #[test]
    fn a_watch_history_qr_code_is_built_once_while_its_address_is_shown() {
        if !on_tv() { return; }
        let mut rt = settings_rt(Page::Sources, |s| {
            s.integrations = Some(serde_json::json!({ "profile": "main", "services": [] }));
            s.integration_pending = Some(serde_json::json!({
                "service": "trakt", "code": "ABCD-1234", "url": "https://trakt.tv/activate", "interval": 5
            }));
            s.integration_poll_at = f64::MAX;
        });
        assert!(keys(&rt).iter().any(|k| k.starts_with("qr-")), "the QR code is drawn");
        crate::ui::QR_BUILDS.with(|c| c.set(0));
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        assert_eq!(crate::ui::QR_BUILDS.with(|c| c.get()), 0, "a held QR code was rebuilt on every frame");
        rt.update(|s, _| s.integration_pending.as_mut().unwrap()["url"] = serde_json::json!("https://trakt.tv/activate/other"));
        for _ in 0..3 { rt.frame(1.0 / 60.0); }
        assert_eq!(crate::ui::QR_BUILDS.with(|c| c.get()), 1, "a changed address builds its own code once");
        assert!(keys(&rt).iter().any(|k| k.starts_with("qr-")), "the new code is drawn");
    }

    /// Two addresses drawn together keep both sets of rows instead of evicting each other every frame.
    #[test]
    fn two_qr_addresses_alternating_are_each_built_once() {
        let (a, b) = ("https://pair.test/activate-one", "https://pair.test/activate-two");
        let _ = crate::ui::qr_rows_cached(a);
        let _ = crate::ui::qr_rows_cached(b);
        crate::ui::QR_BUILDS.with(|c| c.set(0));
        for _ in 0..10 {
            let _ = crate::ui::qr_rows_cached(a);
            let _ = crate::ui::qr_rows_cached(b);
        }
        assert_eq!(crate::ui::QR_BUILDS.with(|c| c.get()), 0, "neither held address is rebuilt while the two alternate");
    }

    /// On a TV a Quick Connect code and a watch-history code share the Sources page and each build once.
    #[test]
    fn a_quick_connect_and_a_watch_history_qr_share_the_settings_page() {
        if !on_tv() { return; }
        let mut rt = settings_rt(Page::Sources, |s| {
            s.server_pending = Some((crate::model::ServerKind::Silo, serde_json::json!({
                "code": "482913", "instructions": "Open https://silo.test/activate/paired and enter the code.",
                "activate": "https://silo.test/activate/paired"
            })));
            s.integrations = Some(serde_json::json!({ "profile": "main", "services": [] }));
            s.integration_pending = Some(serde_json::json!({
                "service": "trakt", "code": "ABCD-1234", "url": "https://trakt.tv/activate/paired", "interval": 5
            }));
            s.server_check_at = f64::MAX;
            s.integration_poll_at = f64::MAX;
        });
        let all = keys(&rt);
        assert!(all.iter().any(|k| k == "silo-cancel") && all.iter().any(|k| k == "trakt-cancel"), "both pending codes are on the page");
        let words = texts(&rt);
        assert!(words.iter().any(|t| t.contains("https://silo.test/activate/paired")) && words.iter().any(|t| t.contains("https://trakt.tv/activate/paired")), "both addresses are drawn");
        assert_eq!(all.iter().filter(|k| k.as_str() == "qr-0-0").count(), 2, "both addresses draw their own QR code");
        crate::ui::QR_BUILDS.with(|c| c.set(0));
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        assert_eq!(crate::ui::QR_BUILDS.with(|c| c.get()), 0, "both held QR codes stay cached while the settings frames redraw");
    }

    struct RestoreEnglish;
    impl RestoreEnglish {
        fn new() -> Self { crate::i18n::install(crate::i18n::LanguagePref::En); RestoreEnglish }
    }
    impl Drop for RestoreEnglish { fn drop(&mut self) { crate::i18n::install(crate::i18n::LanguagePref::En); } }

    /// Points net posts at a refused port and holds net's test lock until dropped.
    struct Offline { _lock: std::sync::MutexGuard<'static, ()> }
    impl Offline {
        fn new() -> Self {
            let lock = crate::net::test_lock();
            crate::net::set_manual_here("http://127.0.0.1:1".into(), String::new());
            Offline { _lock: lock }
        }
    }
    impl Drop for Offline { fn drop(&mut self) { crate::net::clear_manual_here(); } }

    /// The offline address belongs to this test's thread only, so the card test on another thread keeps building
    /// its cards against its own address.
    #[test]
    fn the_offline_address_stays_on_the_tests_own_thread() {
        let _offline = Offline::new();
        assert_eq!(crate::net::base(), "http://127.0.0.1:1", "this thread's posts are refused");
        assert_ne!(std::thread::spawn(crate::net::base).join().unwrap(), "http://127.0.0.1:1", "another test thread keeps its own address");
    }

    fn settings_at(size: (f32, f32), page: Option<Page>, fill: impl FnOnce(&mut State)) -> rune::Runtime<State> {
        let app = rune::App::new(rune::AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.library = Some(Default::default());
        fill(&mut s);
        s.dest = Dest::Settings;
        s.settings_page = page;
        let mut rt = rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        rt
    }

    fn click(rt: &mut rune::Runtime<State>, key: &str) {
        let [x, y, w, h] = rt.presented(key).unwrap_or_else(|| panic!("positioned {key}")).0;
        let (x, y) = (x + w / 2.0, y + h / 2.0);
        rt.pointer_down(x, y); rt.frame(1.0 / 60.0); rt.pointer_up(x, y); rt.frame(1.0 / 60.0);
    }

    fn rows_view(s: &State, _: &mut rune::Cx<State>) -> rune::El { col().key("language-rows").w(320.0).children(language::page(s, 320.0)) }

    /// On each layout Settings reaches Language and then English by pressing the rows; English is written explicitly.
    #[test]
    fn each_layout_reaches_language_and_english_in_one_action() {
        let _locale = crate::i18n::lock_locale();
        let _labels = rune::labels::test_lock();
        let _offline = Offline::new();
        let _restore = RestoreEnglish::new();
        let size = if on_tv() { (960.0, 540.0) } else if crate::ui::forced_phone() { (412.0, 1000.0) } else { (1440.0, 900.0) };
        let mut rt = settings_at(size, None, |_| {});
        click(&mut rt, &Page::Language.key());
        assert_eq!(rt.state.settings_page, Some(Page::Language), "the Language row opens its page");
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("language-en").is_some(), "English is the first row on the Language page");
        click(&mut rt, "language-en");
        assert_eq!(rt.state.prefs.language, "en", "English stores an explicit choice, not Auto");
        assert_eq!(crate::i18n::tag(), "en");
        assert_eq!(rt.state.prefs.profile_languages.get("main").map(String::as_str), Some("en"));
    }

    /// Choosing a language on the page redraws every visible string in that language at once.
    #[test]
    fn changing_the_language_redraws_the_settings_page() {
        let _locale = crate::i18n::lock_locale();
        let _labels = rune::labels::test_lock();
        let _offline = Offline::new();
        let _restore = RestoreEnglish::new();
        let size = if on_tv() { (960.0, 540.0) } else if crate::ui::forced_phone() { (412.0, 1200.0) } else { (1440.0, 900.0) };
        let mut rt = settings_at(size, Some(Page::Language), |_| {});
        click(&mut rt, "language-es");
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert_eq!((rt.state.prefs.language.as_str(), crate::i18n::tag()), ("es", "es"));
        assert!(texts(&rt).iter().any(|t| t == "Idioma"), "the page title is redrawn in Spanish");
        let row = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("language-es")).expect("Spanish row");
        assert_eq!(row.label.as_deref(), Some("Español (Beta), seleccionado"), "the selected state is in the accessible label");
    }

    /// The language rows wrap in German at 320pt without truncation or clipped text.
    #[test]
    fn german_language_rows_wrap_without_clipping_at_320pt() {
        let _locale = crate::i18n::lock_locale();
        let _labels = rune::labels::test_lock();
        let _restore = RestoreEnglish::new();
        crate::i18n::install(crate::i18n::LanguagePref::De);
        let size = (320.0, 900.0);
        let app = rune::App::new(rune::AppSpec::without_init("t", size, rows_view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.prefs.language = "de".into();
        let mut rt = rune::Runtime::new(s, rows_view, size, rune::Env::new(true, 1.0));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        for key in ["language-en", "language-auto", "language-es", "language-fr", "language-de", "language-pt-BR"] {
            let [x, y, w, h] = rt.presented(key).unwrap_or_else(|| panic!("positioned {key}")).0;
            assert!(x >= -0.5 && x + w <= size.0 + 0.5 && y >= -0.5 && y + h <= size.1 + 0.5, "{key}: {x} {y} {w} {h}");
        }
        for e in rt.elements() {
            if e.text.is_some() {
                assert!(!e.truncate && !e.text_cut, "language text must not truncate: {:?}", e.text);
                if let Some([tw, th]) = e.text_size {
                    assert!(tw <= e.rect[2] + 1.0 && th <= e.rect[3] + 1.0, "text {:?} cut: {tw}x{th} in {}x{}", e.text, e.rect[2], e.rect[3]);
                }
            }
        }
    }

    /// The page lists English first, then Device language, then the four languages tagged Beta; the current choice is ticked.
    #[test]
    fn the_language_page_orders_english_first_and_marks_the_current_choice() {
        let _locale = crate::i18n::lock_locale();
        let _labels = rune::labels::test_lock();
        let _restore = RestoreEnglish::new();
        let size = if on_tv() { (960.0, 540.0) } else if crate::ui::forced_phone() { (412.0, 1200.0) } else { (1440.0, 900.0) };
        let rt = settings_at(size, Some(Page::Language), |s| s.prefs.language = "en".into());
        let order = ["language-en", "language-auto", "language-es", "language-fr", "language-de", "language-pt-BR"];
        let ys: Vec<f32> = order.iter().map(|k| rt.presented(k).unwrap_or_else(|| panic!("{k}")).0[1]).collect();
        assert!(ys.windows(2).all(|w| w[0] < w[1]), "rows in order: {ys:?}");
        let els = rt.elements();
        let label = |key: &str| els.iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.label.clone()).unwrap_or_default();
        assert_eq!(label("language-en"), "English, selected");
        assert_eq!(label("language-es"), "Español (Beta)");
        assert_eq!(label("language-auto"), "Device language: English");
        assert_eq!(texts(&rt).iter().filter(|t| *t == "Beta").count(), 4, "one Beta tag for each Beta language");
    }

    /// With profiles known and no cached entry for the active one, the page ticks this device's own saved choice,
    /// which is what profile loading falls back to.
    #[test]
    fn a_profile_without_a_language_ticks_the_devices_own_choice() {
        let _locale = crate::i18n::lock_locale();
        let _labels = rune::labels::test_lock();
        let _restore = RestoreEnglish::new();
        let size = if on_tv() { (960.0, 540.0) } else if crate::ui::forced_phone() { (412.0, 1200.0) } else { (1440.0, 900.0) };
        let rt = settings_at(size, Some(Page::Language), |s| {
            s.prefs.language = "fr".into();
            s.profiles = vec![crate::model::Profile { id: "main".into(), active: true, ..Default::default() }];
        });
        let els = rt.elements();
        let label = |key: &str| els.iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.label.clone()).unwrap_or_default();
        assert_eq!(label("language-fr"), "Français (Beta), selected", "this device's saved choice is ticked");
        assert_eq!(label("language-auto"), "Device language: English", "Device language is not ticked instead");
    }
}
