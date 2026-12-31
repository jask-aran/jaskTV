//! TV chrome: the top navigation bar, the generic in-app on-screen keyboard and the long-press
//! context menu. `browse` mounts these over the page root on TV destinations (see `ui.rs`).

use super::*;
use crate::components::{GlassKind, glass_material};

// ---- top navigation bar ------------------------------------------------------------------------------------------

/// Live download status beside the `nav-downloads` trigger: running speed/percent with a thin
/// progress bar, else failed/queued counts. Idle (nothing pending and the popover closed) is the
/// plain `glass_circle`, exactly as in `bars`.
fn downloads_pill(s: &State) -> El {
    let u = unit();
    // One pass over the saves list (this pill rebuilds with the top bar on every view):
    // pending/running/queued/failed together instead of four separate scans.
    let (mut pending, mut queued, mut failed) = (false, 0usize, 0usize);
    let mut running: Vec<&DownloadItem> = Vec::new();
    for d in &s.downloads {
        match d.state.as_str() {
            "running" => { pending = true; running.push(d); }
            "queued" => { pending = true; queued += 1; }
            "failed" => { pending = true; failed += 1; }
            "done" | "paused" => {}
            _ => { pending = true; }
        }
    }
    if !pending && !s.downloads_open {
        return glass_circle(&icons::DOWNLOAD, crate::t!("Downloads"), tv_metrics::TOPBAR_CIRCLE * u).key("nav-downloads").tv()
            .on_press(|s: &mut State| s.toggle_downloads());
    }
    let speed: u64 = running.iter().map(|d| d.speed).fold(0u64, u64::saturating_add);
    let (mut got, mut size) = (0.0f64, 0.0f64);
    for d in &running {
        if d.size > 0.0 { got += d.got; size += d.size; }
    }
    let frac = if size > 0.0 { (got / size).clamp(0.0, 1.0) as f32 } else { 0.0 };
    let status = if !running.is_empty() {
        let mut parts: Vec<String> = Vec::new();
        if speed > 0 { parts.push(speed_text(speed)); }
        if size > 0.0 { parts.push(format!("{:.0}%", frac * 100.0)); }
        if parts.is_empty() { parts.push(crate::t!("chrome.downloading").to_string()); }
        parts.join(" · ")
    } else {
        let mut parts: Vec<String> = Vec::new();
        if failed > 0 { parts.push(crate::tf!("chrome.failedCount", "count" => failed)); }
        if queued > 0 { parts.push(crate::tf!("chrome.queuedCount", "count" => queued)); }
        if parts.is_empty() { parts.push(crate::t!("Downloads").to_string()); }
        parts.join(" · ")
    };
    let icon_color = if !running.is_empty() {
        Color::WHITE
    } else if failed > 0 {
        c(0xFF9A8A)
    } else {
        white(0.7)
    };
    let mut text_col = col().gap(tv_metrics::TOPBAR_DL_GAP * u).shrink()
        .child(label(status, tv_metrics::TOPBAR_DL_LABEL * u, 600.0, Color::WHITE).truncate());
    if !running.is_empty() {
        text_col = text_col.child(download_bar(frac, tv_metrics::TOPBAR_DL_BAR_W * u, Color::WHITE));
    }
    // No backdrop blur here (nor anywhere on TV now — see components::glass): the pill uses the
    // shared glass material (same neutral tint, sheen and rim as the `glass_circle` it swaps
    // with when idle), with the tint lifted so its white status text stays legible over bright
    // hero art. `.shrink()` (the status label already truncates) lets the pill give up width
    // under bar pressure so the fixed-size Settings gear beside it is never pushed off the bar.
    glass_material(
        row().key("nav-downloads").h(tv_metrics::TOPBAR_CIRCLE * u).px(tv_metrics::TOPBAR_DL_PX * u).gap(tv_metrics::TOPBAR_DL_PILL_GAP * u).radius(tv_metrics::TOPBAR_DL_RADIUS * u).items_center().shrink(),
        GlassKind::Transparent,
        16.0,
        if s.downloads_open { 0.58 } else { 0.48 },
    )
        .hover_fill(white(0.2))
        .cursor(Cursor::Pointer)
        .help(crate::t!("Downloads")).label(crate::t!("Downloads"))
        .tv()
        .on_press(|s: &mut State| s.toggle_downloads())
        .child(icon(&icons::DOWNLOAD, tv_metrics::TOPBAR_DL_ICON * u).color(icon_color))
        .child(text_col)
}

/// The approved TV navigation: a compact wordmark on the left, the destination tabs (icon + label)
/// across the centre, and Search / Devices when linked / Downloads / Settings on the right — no
/// sidebar, no inline search field (Search opens the on-screen keyboard modal). The whole bar is one
/// horizontal `directional_focus` scope: Left/Right stay in it, and Down enters the page at its
/// first shelf card (see the `on_key` below), never at a shelf heading's "View all" pill. No
/// autofocus anywhere here: a nav press keeps its own focus (`select` preserves it).
/// What a page fades into as it scrolls up behind the bar. It ends where a page at its top begins, so it covers none of that.
fn shade() -> El {
    let h = header() + 8.0;
    col().key("tv-shade").pin(Some(0.0), Some(0.0), Some(0.0), None).inert()
        .child(el().w_full().h(h * 0.7).gradient(black(0.97), black(0.88)))
        .child(el().w_full().h(h * 0.3).gradient(black(0.88), black(0.0)))
}

pub(super) fn tv_bars(s: &State, _w: f32, root: El) -> El {
    // The bar is the same on every page, also on one drawn smaller.
    let u = unit();
    let on = |d: Dest| d == s.dest && !searching(s) && s.open.is_empty();
    // Sized for the 904pt bar (960dp logical width less 2×28pt top-bar inset at native
    // scale): the cuts here and in the tabs below bring the bar's intrinsic width to
    // ~879pt, leaving ~25pt of slack for the two growing spacers instead of
    // shrinking/clipping the wordmark. Every size is a `tv_metrics` top-bar token at its
    // original authored value, so the bar draws pixel-identically to the counter-scaled
    // preview now that TV rendering is native (no zoom to counter-scale against).
    let wm_w = (tv_metrics::TOPBAR_WORDMARK_W * u);
    let wm_h = wm_w * icons::WORDMARK_TALL;
    let wordmark = el().w(wm_w).h(wm_h).shrink().clip_corners([0.0; 4])
        .child(icon(&icons::WORDMARK, wm_w).color(c(0xF4F4F4))
            .pin(Some(0.0), Some((wm_h - wm_w) / 2.0), None, None));
    let mut tabs = glass(row().key("tabs").h(tv_metrics::TOPBAR_TABS_H * u).radius(tv_metrics::TOPBAR_TABS_RADIUS * u).padding(tv_metrics::TOPBAR_TABS_PAD * u).gap(tv_metrics::TOPBAR_TABS_GAP * u).items_center(), 36.0 * u, 0.42);
    for (i, d) in Dest::ALL.iter().copied().enumerate() {
        let sel = on(d);
        // Compose tab states (geometry unchanged): selected is a flat white .30 pill (no
        // sheen, no rim — the 1pt transparent border only preserves the old layout box);
        // focused/hovered is a solid #F4F4F4 pill whose icon+label turn dark via
        // `group_color` (the hover group lights on keyboard focus as well as pointer, so
        // the dark-on-light swap needs no rebuild); unselected reads neutral grey. The tab
        // therefore opts out of `tv()`'s TV ring (`no_focus_ring` below): the solid pill is
        // itself the focus treatment, and a ring would only crowd the 4pt tabs padding.
        let tab = row().key(format!("nav-{i}")).h(tv_metrics::TOPBAR_TAB_H * u).px(tv_metrics::TOPBAR_TAB_PX * u).gap(tv_metrics::TOPBAR_TAB_GAP * u).center().radius(tv_metrics::TOPBAR_TAB_RADIUS * u).hover_group()
            .fill(if sel { white(0.30) } else { white(0.0) })
            .hover_fill(c(0xF4F4F4))
            .border(1.0, Color::TRANSPARENT)
            .cursor(Cursor::Pointer)
            .help(d.label())
            .tv()
            .focus_fill(c(0xF4F4F4)).no_focus_ring()
            .on_press(move |s: &mut State, tx: &mut Tx| s.select(d, tx))
            .child(icon(dest_icon(d), tv_metrics::TOPBAR_TAB_ICON * u).color(if sel { Color::WHITE } else { c(0xA6A29E) }).group_color(c(0x141312)))
            .child(label(d.label(), tv_metrics::TOPBAR_TAB_LABEL * u, if sel { 650.0 } else { 500.0 }, if sel { Color::WHITE } else { c(0xD8D5D0) }).group_color(c(0x141312)).truncate().shrink());
        tabs = tabs.child(tab);
    }
    // A submitted search (or the search keyboard open) marks the button with a rim, as the
    // selected Settings gear and the active downloads pill are marked; focus itself stays the
    // glass wash, so the two never read as one state.
    let mut search = glass_circle(&icons::SEARCH, crate::t!("Search"), tv_metrics::TOPBAR_CIRCLE * u).key("nav-search").tv()
        .on_press(|s: &mut State, tx: &mut Tx| s.open_tv_search(tx));
    if searching(s) || (s.tv_keys && s.tv_field_key == "search") {
        search = search.border(1.5, white(0.5));
    }
    let downloads = downloads_pill(s);
    let mut settings = account_button(s, tv_metrics::TOPBAR_CIRCLE * u);
    if on(Dest::Settings) {
        settings = settings.border(2.0, white(0.7));
    }
    let buttons = row().gap(tv_metrics::TOPBAR_BUTTON_GAP * u).items_center().child(search).children(syncing::button(s, tv_metrics::TOPBAR_CIRCLE * u));
    #[cfg(linked)]
    let buttons = buttons.children(crate::devices::linked().then(|| glass_circle(&icons::DEVICES, crate::t!("Devices"), tv_metrics::TOPBAR_CIRCLE * u).key("nav-devices").tv()
        .on_press(|s: &mut State| crate::devices::show(s, None)).children(devices_badge(s))));
    let buttons = buttons.child(downloads).child(settings);
    // Left at the first tab / Right at the Settings gear must not fall through the bar's
    // directional scope into the page: consume the key at the ends. Down must not fall
    // through either — the nearest focusable stop below the bar is the first shelf
    // heading's "View all" pill, so spatial focus would take two Down presses to reach a
    // card (and lose the shelf's remembered card): redirect Down to that shelf's
    // remembered/current card instead (`tv_topbar_down_target`, the `row_entry` target),
    // as `row_entry` already does for Down from the heading itself. The pills stay
    // focusable, so Up from the cards still reaches them deliberately; with no shelf
    // target (Library/Settings/search/…) Down declines and stays spatial. The bar's
    // on_key receives keys from its focused descendants (as the hero stops' handler does);
    // middle Left/Right stays spatial in the bar. The wordmark is not focusable, so the
    // stops are exactly the tabs then Search/Devices/Downloads/whoever watches.
    // Static stop list (tabs are Dest::ALL in order): rebuilt into owned Strings on every
    // view build before, for a lookup that only compares &str.
    const STOPS: [&str; 10] = ["nav-0", "nav-1", "nav-2", "nav-3", "nav-4", "nav-search", "nav-syncing", "nav-devices", "nav-downloads", "nav-settings"];
    let stops = STOPS;
    root
        .child(shade())
        // The row itself carries no fill. It dims on scroll (see `live_opacity` below and `sync_tv_bar_opacity` in
        // lib.rs — full opacity at scroll 0, while search or a menu is engaged, and while focus is in the bar).
        .child(row().key("tv-topbar").pin(Some(tv_metrics::TOPBAR_INSET * u), Some(tv_metrics::TOPBAR_TOP_PAD * u), Some(tv_metrics::TOPBAR_INSET * u), None).h(tv_metrics::TOPBAR_ROW_H * u)
            .gap(tv_metrics::TOPBAR_BAR_GAP * u).items_center().directional_focus().live_opacity(&s.tv_bar_opacity)
            .on_key(move |s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
                if ev.mods.ctrl || ev.mods.cmd || ev.mods.alt || ev.mods.shift || ev.mods.logo { return false; }
                let Some(focused) = tx.focused().map(str::to_owned) else { return false };
                let Some(pos) = stops.iter().position(|k| *k == focused.as_str()) else { return false };
                match ev.key {
                    rune::Key::Left if pos == 0 => true,
                    rune::Key::Right if pos + 1 == stops.len() => true,
                    rune::Key::Down => match tv_topbar_down_target(s) {
                        Some((target, shelf)) => {
                            if shelf { s.skip_row_memory_once = Some(target.clone()); }
                            // The target shelf/card may be outside a virtualized
                            // shelf's mounted window (or a whole Discovery shelf row
                            // not yet mounted): reveal it in the page scope first so
                            // the window mounts it. A remembered episode stop reveals
                            // by its poster item key (`episode_poster_reveal_key` —
                            // lib.rs `back()`'s pattern), since the episode stop
                            // lives inside that virtual item; a virtual Discovery
                            // row then reveals by row path (`discovery_reveal_key`
                            // on the poster key) to mount the row, and the bare
                            // poster key mounts its horizontal column (reveals run
                            // in queue order, each committing its virtual window
                            // before the next). Non-episode targets map to
                            // themselves, so hero/eager/Library landings keep the
                            // single reveal. Focus always names the bare target.
                            let poster = episode_poster_reveal_key(&target);
                            let reveal = discovery_reveal_key(s, &poster);
                            tx.scroll_into_view_in("page", reveal.clone());
                            if reveal != poster { tx.scroll_into_view_in("page", poster.clone()); }
                            tx.focus_when_shown(target, true);
                            true
                        }
                        None => false,
                    },
                    _ => false,
                }
            })
            .child(wordmark)
            .child(el().grow(1.0))
            .child(tabs)
            .child(el().grow(1.0))
            .child(buttons))
}

// ---- on-screen keyboard --------------------------------------------------------------------------------------------

/// The kind whose form is on screen: a Settings form knows its own, setup keeps it in `server_kind`.
fn server_kind_shown(s: &State) -> crate::model::ServerKind {
    let settings = if s.dest == Dest::Settings { s.settings_form.and_then(crate::model::ServerKind::parse) } else { None };
    settings.unwrap_or(s.server_kind)
}

/// The hint shown for a field the TV keyboard edits (the same hints the page fields carry).
pub(super) fn field_hint(s: &State, key: &str) -> &'static str {
    match key {
        "search" => search_words(),
        "jellyfin-address" => "http://server:8096",
        "jellyfin-user" => crate::t!("Username"),
        "jellyfin-password" => crate::t!("Password"),
        "server-address" => match server_kind_shown(s) {
            crate::model::ServerKind::Silo => "https://silo.example",
            crate::model::ServerKind::Plex => "http://server:32400",
            _ => "http://server:8096",
        },
        "server-user" => if server_kind_shown(s) == crate::model::ServerKind::Silo { crate::t!("Username # profile") } else { crate::t!("Username") },
        "server-password" => if server_kind_shown(s) == crate::model::ServerKind::Silo { crate::t!("Password # PIN") } else { crate::t!("Password") },
        "plex-token" => crate::t!("Plex token"),
        "mdblist-key" => crate::t!("Paste your MDBList key"),
        "opensubtitles-user" => crate::t!("OpenSubtitles username"),
        "opensubtitles-password" => crate::t!("OpenSubtitles password"),
        "addon-address" => "https://…/manifest.json",
        "fix-name" => if s.manage.fix.as_ref().is_some_and(|f| f.show) { crate::t!("Name of the show") } else { crate::t!("Name of the movie") },
        "folder-path" => if s.manage.server { crate::t!("Folder on the server") } else { crate::t!("manage.folderExample") },
        "profile-name" => crate::t!("Name"),
        "tmdb-key" => crate::t!("Paste your TMDB key"),
        "omdb-key" => crate::t!("Paste your OMDb key"),
        "pair-code" => crate::t!("Pairing code"),
        "room-code-input" => crate::t!("Room code"),
        "approve-code" => crate::t!("Type its code"),
        "server-addr" => "https://192.168.1.20:7000",
        "server-secret" => crate::t!("Access secret"),
        "pl-name" => crate::t!("Name (optional)"),
        "pl-url" => match s.pl_kind {
            1 => "https://example.com/list.m3u",
            2 => "http://portal.example:8080",
            _ => "http://provider.example:8000",
        },
        "pl-user" => crate::t!("Xtream username"),
        "pl-pass" => crate::t!("Xtream password"),
        "pl-mac" => crate::t!("MAC address (AA:BB:CC:DD:EE:FF)"),
        "debrid-key" => crate::t!("Paste your API key"),
        _ => crate::t!("Text"),
    }
}

/// Fields whose preview is masked with bullets (the same set `text_field` treats as secure).
pub(super) fn secure_field(key: &str) -> bool {
    matches!(key, "jellyfin-password" | "server-password" | "plex-token" | "mdblist-key" | "opensubtitles-password"
        | "tmdb-key" | "omdb-key" | "server-secret" | "pl-pass" | "debrid-key")
}

/// A keyboard key's element key. Punctuation gets a named segment so no key ever contains `/`
/// (a focus-path separator): `kb-dot`, `kb-slash`, …; letters/digits are `kb-a`, `kb-0`, …
fn kb_id(ch: char) -> String {
    match ch {
        '.' => "kb-dot".to_string(),
        ',' => "kb-comma".to_string(),
        ':' => "kb-colon".to_string(),
        '/' => "kb-slash".to_string(),
        '-' => "kb-dash".to_string(),
        '_' => "kb-underscore".to_string(),
        '@' => "kb-at".to_string(),
        '?' => "kb-question".to_string(),
        '=' => "kb-equals".to_string(),
        '&' => "kb-amp".to_string(),
        '%' => "kb-percent".to_string(),
        '+' => "kb-plus".to_string(),
        '#' => "kb-hash".to_string(),
        '!' => "kb-bang".to_string(),
        ' ' => "kb-space".to_string(),
        _ => format!("kb-{ch}"),
    }
}

/// One keyboard key (not yet focusable: the caller adds `.tv()`/`.tv_first()` and the press).
fn key_button(id: String, caption: &str, wide: f32, size: f32, prominent: bool) -> El {
    // Frosted glass keys on the keyboard panel: a cool translucent fill under Compose's sheen,
    // with the specular rim (brighter on the prominent Done/Shift keys). Focus is the caller's
    // `.tv()` treatment (the TV white ring plus wash), readable over the panel.
    el().key(id).w(wide).h(tv_metrics::KB_H).radius(10.0).center()
        .fill(if prominent { white(0.24) } else { white(0.13) })
        .gradient(if prominent { white(0.18) } else { white(0.12) }, black(if prominent { 0.26 } else { 0.2 }))
        .hover_fill(if prominent { white(0.34) } else { white(0.28) })
        .border_gradient(1.0, white(if prominent { 0.45 } else { 0.3 }), white(if prominent { 0.2 } else { 0.13 }))
        .cursor(Cursor::Pointer)
        .child(label(caption, size, 600.0, Color::WHITE))
}

/// The inline/system field shown in the keyboard's "System keyboard" mode, bound to whichever
/// field (`s.tv_field_key`) the keyboard is editing. Autofocused, so hardware typing works at once
/// on a desktop `JASKTV_TV=1` build and the OS IME opens on Android TV.
fn system_field(s: &State, hint: &str) -> El {
    let (edit, pick): (&rune::TextEdit, fn(&mut State) -> &mut rune::TextEdit) = match s.tv_field_key {
        "profile-name" => (s.profile_edit.as_ref().map_or(&s.query, |e| &e.name), |s: &mut State| match &mut s.profile_edit { Some(e) => &mut e.name, None => &mut s.query }),
        "jellyfin-address" | "server-address" => (&s.server_address, |s: &mut State| &mut s.server_address),
        "jellyfin-user" | "server-user" => (&s.server_user, |s: &mut State| &mut s.server_user),
        "jellyfin-password" | "server-password" => (&s.server_password, |s: &mut State| &mut s.server_password),
        "plex-token" => (&s.server_token, |s: &mut State| &mut s.server_token),
        "mdblist-key" => (&s.mdblist_key_edit, |s: &mut State| &mut s.mdblist_key_edit),
        "opensubtitles-user" => (&s.found_service.user, |s: &mut State| &mut s.found_service.user),
        "opensubtitles-password" => (&s.found_service.password, |s: &mut State| &mut s.found_service.password),
        "addon-address" => (&s.addon_edit, |s: &mut State| &mut s.addon_edit),
        "fix-name" => (&s.manage.name, |s: &mut State| &mut s.manage.name),
        "folder-path" => (&s.manage.path, |s: &mut State| &mut s.manage.path),
        "tmdb-key" => (&s.tmdb_key_edit, |s: &mut State| &mut s.tmdb_key_edit),
        "omdb-key" => (&s.omdb_key_edit, |s: &mut State| &mut s.omdb_key_edit),
        "pair-code" => (&s.pair_code_edit, |s: &mut State| &mut s.pair_code_edit),
        "room-code-input" => (&s.room_code_edit, |s: &mut State| &mut s.room_code_edit),
        "approve-code" => (&s.approve_code_edit, |s: &mut State| &mut s.approve_code_edit),
        "server-addr" => (&s.server_addr_edit, |s: &mut State| &mut s.server_addr_edit),
        "server-secret" => (&s.server_secret_edit, |s: &mut State| &mut s.server_secret_edit),
        "pl-name" => (&s.pl_name, |s: &mut State| &mut s.pl_name),
        "pl-url" => (&s.pl_url, |s: &mut State| &mut s.pl_url),
        "pl-user" => (&s.pl_user, |s: &mut State| &mut s.pl_user),
        "pl-pass" => (&s.pl_pass, |s: &mut State| &mut s.pl_pass),
        "pl-mac" => (&s.pl_mac, |s: &mut State| &mut s.pl_mac),
        "debrid-key" => (&s.ext.debrid_key, |s: &mut State| &mut s.ext.debrid_key),
        _ => (&s.query, |s: &mut State| &mut s.query),
    };
    text_input(edit, TextStyle::new(14.5, 400.0))
        .key("tv-kb-input")
        .label(hint)
        .placeholder(hint, c(0x8A8A8A))
        .color(Color::WHITE)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .autofocus()
        .on_edit(pick)
}

/// How wide the search's keys are, with the space around them.
pub(super) const FIND_KEYS_W: f32 = 292.0;

/// The search's keys: a column at the left of its results, so both are seen. Right of the last key is the first result, as
/// is Done.
pub(super) fn find_keys(s: &State) -> El {
    const GAP: f32 = 5.0;
    let wide = FIND_KEYS_W - page_start() - content_inset();
    let key = (wide - 5.0 * GAP) / 6.0;
    let press = |id: String, caption: &str, w: f32, size: f32, strong: bool| key_button(id, caption, w, size, strong).h(36.0).radius(9.0).tv();
    let text = &s.query.text;
    let mut keys = col().key("find-keys").w(FIND_KEYS_W).h_full().shrink_by(0.0).pl(page_start() + content_inset()).pt(page_header() + 8.0).gap(GAP)
        .child(row().w(wide).h(42.0).px(12.0).gap(8.0).mb(5.0).radius(11.0).items_center().fill(white(0.07)).border(1.0, white(0.14))
            .child(icon(&icons::SEARCH, 15.0).color(white(0.6)))
            .child(label(if text.is_empty() { crate::t!("Search").to_string() } else { text.clone() }, 15.0, 500.0, if text.is_empty() { white(0.5) } else { Color::WHITE }).truncate().grow(1.0).shrink()));
    // One press up from the keys: another device to type on.
    #[cfg(linked)]
    { keys = keys.children(crate::devices::typists_row(s, Some(wide)).map(|r| r.mb(1.0))); }
    for line in ["abcdef", "ghijkl", "mnopqr", "stuvwx", "yz1234", "567890"] {
        // Keyed: the row of devices comes and goes over them, and the focus is to stay on its key.
        keys = keys.child(row().key(format!("kb-row-{}", &line[..1])).gap(GAP).children(line.chars().map(|ch| {
            press(kb_id(ch), &ch.to_string(), key, 15.0, false).on_press(move |s: &mut State| s.tv_keyboard_char(ch))
        })));
    }
    let third = (wide - 2.0 * GAP) / 3.0;
    let half = (wide - GAP) / 2.0;
    keys = keys
        .child(row().key("kb-row-space").gap(GAP)
            .child(press("kb-space".into(), crate::t!("Space"), third, 12.5, false).on_press(|s: &mut State| s.tv_keyboard_char(' ')))
            .child(press("kb-back".into(), "⌫", third, 14.0, false).help(crate::t!("Backspace")).label(crate::t!("Backspace")).on_press(|s: &mut State| s.tv_keyboard_backspace()))
            .child(press("kb-clear".into(), crate::t!("Clear"), third, 12.5, false).on_press(|s: &mut State| s.tv_keyboard_clear())))
        .child(row().key("kb-row-done").gap(GAP)
            .child(press("tv-kb-system".into(), crate::t!("Keyboard"), half, 12.5, false).help(crate::t!("Type with the system keyboard")).on_press(|s: &mut State, tx: &mut Tx| { s.open_tv_keyboard("search"); s.tv_keyboard_system = true; tx.focus("tv-kb-input", true); }))
            .child(press("kb-done".into(), crate::t!("Done"), half, 12.5, true).on_press(|s: &mut State, tx: &mut Tx| if let Some(first) = first_found(s) { tx.focus_when_shown(first, true); })));
    keys
}

/// The generic in-app TV keyboard for every TV text field: a character grid the arrows move over,
/// plus a "System keyboard" mode with a real inline field (hardware/OS IME). Modal: Escape/Back
/// dismisses through Rune and restores focus to the field button that opened it (handled in
/// `lib.rs` for the system→grid step). `kb-a` takes entry focus in grid mode; the two modes are
/// mutually exclusive, so there is never more than one autofocus in the panel.
pub(super) fn tv_keyboard(s: &State, w: f32) -> El {
    let field_key = s.tv_field_key;
    let hint = field_hint(s, field_key);
    let title = if field_key == "search" { crate::t!("Search") } else { crate::t!("Edit field") };
    let shift = s.tv_keyboard_shift;
    let panel_w = (w - 54.0).clamp(tv_metrics::KB_PANEL_MIN_W, tv_metrics::KB_PANEL_MAX_W);
    let key_w = ((panel_w - 37.0 - 11.0 * 7.0) / 12.0).clamp(tv_metrics::KB_KEY_MIN_W, tv_metrics::KB_KEY_MAX_W);
    let toggle = if s.tv_keyboard_system {
        row().key("tv-kb-grid").h(tv_metrics::KB_TOGGLE_H).px(14.0).radius(20.0).items_center()
            .fill(white(0.16)).gradient(white(0.12), black(0.18)).hover_fill(white(0.26)).border_gradient(1.0, white(0.34), white(0.15)).cursor(Cursor::Pointer)
            .help(crate::t!("Use the on-screen keys"))
            .tv()
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.tv_keyboard_system = false;
                tx.focus("kb-a", true);
            })
            .child(label(crate::t!("Use on-screen keys"), tv_metrics::BODY, 600.0, Color::WHITE))
    } else {
        row().key("tv-kb-system").h(tv_metrics::KB_TOGGLE_H).px(14.0).radius(20.0).items_center()
            .fill(white(0.16)).gradient(white(0.12), black(0.18)).hover_fill(white(0.26)).border_gradient(1.0, white(0.34), white(0.15)).cursor(Cursor::Pointer)
            .help(crate::t!("Type with the system keyboard"))
            .tv()
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.tv_keyboard_system = true;
                tx.focus("tv-kb-input", true);
            })
            .child(label(crate::t!("System keyboard"), tv_metrics::BODY, 600.0, Color::WHITE))
    };
    // Cap the panel at 92% of the window height and scroll past that: on a normal window the
    // cap never binds and the layout is unchanged, but on a short viewport the grid (plus the
    // remote-offer row) scrolls (focus reveal brings the focused key in) instead of clipping.
    let mut panel_col = col().key("tv-keyboard").w(panel_w).padding(19.0).gap(12.0).radius(20.0)
        .max_h_frac(0.92).min_h(0.0).shrink().scroll(ScrollSpec::default())
        .child(row().w_full().items_center().gap(12.0)
            .child(col().grow(1.0).shrink().gap(2.0)
                .child(label(title, tv_metrics::DIALOG_TITLE, 700.0, c(INK)))
                .child(label(hint, tv_metrics::CAPTION, 400.0, c(DIM)).truncate()))
            .child(toggle));
    let system = s.tv_keyboard_system;
    // One press up from the keys, past the field, which takes none: another device to type on.
    #[cfg(linked)]
    { panel_col = panel_col.children(crate::devices::typists_row(s, None)); }
    if system {
        panel_col = panel_col
            .child(row().key("kb-field").w_full().h(tv_metrics::KB_FIELD_H).px(14.0).radius(12.0).items_center()
                .fill(c(0x141312).alpha(0.45)).gradient(white(0.07), black(0.14)).border_gradient(1.0, white(0.28), white(0.14))
                .child(system_field(s, hint)))
            .child(row().w_full().items_center()
                .child(el().grow(1.0))
                .child(key_button("kb-done".to_string(), crate::t!("Done"), key_w * 2.4, tv_metrics::KB_DONE_LABEL, true).tv()
                    .on_press(|s: &mut State| s.close_tv_keyboard())));
    } else {
        let raw = s.tv_field_text(field_key);
        let shown = if raw.is_empty() {
            hint.to_string()
        } else if secure_field(field_key) {
            "•".repeat(raw.chars().count())
        } else {
            raw.to_string()
        };
        panel_col = panel_col.child(row().w_full().h(tv_metrics::KB_FIELD_H).px(14.0).gap(9.0).radius(12.0).items_center()
            .fill(c(0x141312).alpha(0.45)).gradient(white(0.07), black(0.14)).border_gradient(1.0, white(0.28), white(0.14))
            .child(icon(if field_key == "search" { &icons::SEARCH } else { &icons::PENCIL }, 17.0).color(white(0.6)))
            .child(label(shown, tv_metrics::KB_KEY_LABEL, 500.0, if raw.is_empty() { white(0.5) } else { Color::WHITE }).truncate().grow(1.0).shrink()));
        // Keyed: the row of devices comes and goes over it, and the focus is to stay on its key.
        let mut grid = col().key("kb-grid").gap(7.0);
        for line in ["abcdefghijkl", "mnopqrstuvwx", "yz1234567890", ".,:/-_@?=&%+"] {
            let mut r = row().w_full().gap(7.0).justify_center();
            for ch in line.chars() {
                let upper = shift && ch.is_ascii_lowercase();
                let out = if upper { ch.to_ascii_uppercase() } else { ch };
                let caption = out.to_string();
                let b = key_button(kb_id(ch), &caption, key_w, tv_metrics::KB_KEY_LABEL, false).tv()
                    .on_press(move |s: &mut State| s.tv_keyboard_char(out));
                r = r.child(if ch == 'a' { b.tv_first() } else { b });
            }
            grid = grid.child(r);
        }
        let actions = row().key("kb-actions").w_full().gap(7.0).justify_center()
            .child(key_button(kb_id('#'), "#", key_w, tv_metrics::KB_KEY_LABEL, false).tv()
                .on_press(|s: &mut State| s.tv_keyboard_char('#')))
            .child(key_button(kb_id('!'), "!", key_w, tv_metrics::KB_KEY_LABEL, false).tv()
                .on_press(|s: &mut State| s.tv_keyboard_char('!')))
            .child(key_button("kb-shift".to_string(), crate::t!("Shift"), key_w * 1.7, tv_metrics::KB_ACTION_LABEL, shift).tv()
                .on_press(|s: &mut State| s.tv_keyboard_shift = !s.tv_keyboard_shift))
            .child(key_button("kb-space".to_string(), crate::t!("Space"), key_w * 3.0, tv_metrics::KB_ACTION_LABEL, false).tv()
                .on_press(|s: &mut State| s.tv_keyboard_char(' ')))
            .child(key_button("kb-back".to_string(), "⌫", key_w * 1.6, 14.5, false).tv()
                .help(crate::t!("Backspace")).label(crate::t!("Backspace"))
                .on_press(|s: &mut State| s.tv_keyboard_backspace()))
            .child(key_button("kb-clear".to_string(), crate::t!("Clear"), key_w * 1.8, tv_metrics::KB_ACTION_LABEL, false).tv()
                .on_press(|s: &mut State| s.tv_keyboard_clear()))
            .child(key_button("kb-done".to_string(), crate::t!("Done"), key_w * 2.1, tv_metrics::KB_DONE_LABEL, true).tv()
                .on_press(|s: &mut State| s.close_tv_keyboard()));
        panel_col = panel_col.child(grid).child(actions);
    }
    let panel = glass(panel_col, 32.0, 0.72)
        .role("dialog")
        .label(crate::t!("TV keyboard")).lang(crate::i18n::tag())
        .modal(true, |s: &mut State| s.close_tv_keyboard())
        .directional_focus()
        .on_background_press(|_: &mut State| {});
    el().key("tv-keyboard-shade").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(black(0.5)).instant_entrances()
        .child(col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().child(panel))
}

// ---- context menu --------------------------------------------------------------------------------------------------

/// How an action of a card's menu is drawn and called, on any device.
pub(super) fn context_action(s: &State, action: &crate::TvContextAction) -> (&'static rune::Icon, String) {
    match action {
        crate::TvContextAction::OpenTitle(_) => (&icons::INFO, crate::t!("Open details").to_string()),
        crate::TvContextAction::ResumeWatching(_) => (&icons::PLAY, crate::t!("Resume").to_string()),
        crate::TvContextAction::ToggleWatchlist(card) => {
            if s.watchlisted(&**card) {
                (&icons::STAR_FILLED, crate::t!("Remove from Watchlist").to_string())
            } else {
                (&icons::STAR, crate::t!("Add to Watchlist").to_string())
            }
        }
        crate::TvContextAction::RemoveWatching(_) => {
            (&icons::CLOSE, crate::t!("Remove from Continue watching").to_string())
        }
        crate::TvContextAction::OpenSources { card, episode } => (
            &icons::LAYERS,
            if episode.is_some() {
                crate::t!("Episode sources").to_string()
            } else if card.show {
                crate::t!("Show sources").to_string()
            } else {
                crate::t!("Sources").to_string()
            },
        ),
        crate::TvContextAction::LiveStreams(_) => (&icons::LAYERS, crate::t!("Choose a stream").to_string()),
        crate::TvContextAction::LiveChannel(_) => (&icons::PLAY, crate::t!("Watch live").to_string()),
        crate::TvContextAction::LivePast { .. } => (&icons::PLAY, crate::t!("Start from the beginning").to_string()),
        crate::TvContextAction::LiveRemind(r) => (&icons::BELL, if s.reminded(&r.id) { crate::tf!("chrome.cancelReminder", "title" => &r.title) } else { crate::tf!("chrome.remindMe", "title" => &r.title) }),
        crate::TvContextAction::Watched(mark) => (if mark.on { &icons::CHECK } else { &icons::CLOSE }, mark.words()),
        crate::TvContextAction::Files(_) => (&icons::FOLDER, super::MANAGE_FILES.to_string()),
        crate::TvContextAction::TitleEpisodeSources { .. } => {
            (&icons::LAYERS, crate::t!("Choose sources").to_string())
        }
        crate::TvContextAction::QuickDownloadEpisode { .. }
        | crate::TvContextAction::QuickDownloadTitleEpisode { .. } => {
            (&icons::DOWNLOAD, crate::t!("Quick download").to_string())
        }
    }
}

/// The long-press/Menu context menu for the focused card or episode (`s.tv_context`). A modal
/// frosted panel over a dim scrim: the first action takes entry focus, the rest are reached with
/// Up/Down, and Escape/Back dismisses through Rune (focus returns to the card that opened it).
pub(super) fn tv_context_menu(s: &State, w: f32, _h: f32) -> El {
    let Some(ctx) = &s.tv_context else { return el(); };
    if ctx.actions.is_empty() { return el(); }
    let panel_w = (w - 27.0).clamp(tv_metrics::CTX_PANEL_MIN_W, tv_metrics::CTX_PANEL_MAX_W);
    let mut head = col().gap(4.0)
        .child(label(ctx.title.clone(), tv_metrics::DIALOG_TITLE, 700.0, c(INK)).truncate());
    if !ctx.subtitle.is_empty() {
        head = head.child(label(ctx.subtitle.clone(), tv_metrics::DIALOG_SUB, 400.0, c(DIM)).truncate());
    }
    // Cap the panel at 85% of the window height and scroll past that (the centred parent is
    // pinned full-window, so the fraction is of the window): with a short landscape window and
    // many actions the list scrolls under focus reveal instead of clipping; on a normal window
    // the cap never binds. The title scrolls with the list only in that capped case.
    let mut panel_col = col().key("tv-context-menu").w(panel_w).padding(17.0).gap(7.0).radius(19.0)
        .max_h_frac(0.85).min_h(0.0).shrink().scroll(ScrollSpec::default())
        .child(head);
    for (i, action) in ctx.actions.iter().enumerate() {
        let (ic, caption) = context_action(s, action);
        let act = action.clone();
        let mut btn = row().key(format!("ctx-{i}")).w_full().h(tv_metrics::CTX_ROW_H).px(14.0).gap(12.0).radius(12.0).items_center()
            .fill(white(0.1)).gradient(white(0.09), black(0.13)).hover_fill(white(0.2)).cursor(Cursor::Pointer)
            .help(caption.clone()).label(caption.clone()).role("button")
            .tv()
            .on_press(move |s: &mut State, tx: &mut Tx| s.activate_tv_context(act.clone(), tx))
            .child(icon(ic, 20.0).color(Color::WHITE))
            .child(label(caption, tv_metrics::CTX_LABEL, 550.0, Color::WHITE).truncate().shrink());
        if i == 0 {
            btn = btn.autofocus();
        }
        panel_col = panel_col.child(btn);
    }
    panel_col = panel_col.child(label(crate::t!("Back closes"), tv_metrics::CAPTION, 400.0, white(0.45)));
    let panel = glass(panel_col, 32.0, 0.62)
        .role("dialog")
        .label(crate::t!("Options")).lang(crate::i18n::tag())
        .modal(true, |s: &mut State| s.dismiss_tv_context())
        .directional_focus()
        .on_background_press(|_: &mut State| {});
    el().key("tv-context-shade").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(black(0.5)).instant_entrances()
        .on_press(|_: &mut State| {})
        .child(col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().child(panel))
}

// ---- hold-to-open progress -------------------------------------------------------------------------------------------

/// Visual progress while a hold is in flight: holding OK/Return on the focused card (TV keyboard)
/// or holding a pointer/touch target (mouse/touch long-press) toward the ~0.55s hold that opens the
/// context menu. `browse` mounts this at the root while `State.tv_hold_ring` carries the held
/// element's key; the head rotation rides `State.tv_hold_progress` (a `Live` angle in
/// radians, published by poll) bound via `live_rotation`, so progress ticks repaint only the
/// ring with no page rebuild. The pill anchors just below that element
/// (`Side::Bottom`/`Align::Center`, flipping above it near the window's bottom edge, kept inside the
/// window by the anchored margin), so it reads as attached to the held card or control.
///
/// The pill is a dark frosted row: a track ring with the player's bright-head spinner ring turning
/// over it (`progress` round turns, as progress goes 0 to 1), and the "Hold for options" label.
/// It is `inert` — pointer, keyboard and tooltip pass through to the held target — so it never
/// steals focus or the press that raised it and carries no focus ring. With no anchor key it falls
/// back to the same pill centred near the bottom of the window. An anchored pill whose key is not
/// mounted is suppressed by Rune for that frame.
pub(super) fn hold_progress_overlay(anchor: &str, progress: &rune::Live<f32>) -> El {
    let ring = el().size(tv_metrics::HOLD_RING, tv_metrics::HOLD_RING).shrink()
        .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).radius(tv_metrics::HOLD_RING / 2.0).border(2.5, white(0.18)))
        .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).radius(tv_metrics::HOLD_RING / 2.0)
            .border_gradient(2.5, c(0xD9E9FF).alpha(0.95), white(0.05)).live_rotation(progress));
    let pill = glass(row().h(tv_metrics::HOLD_PILL_H).px(10.0).gap(8.0).radius(19.0).items_center(), 24.0, 0.62)
        .key("tv-hold-progress")
        .help(crate::t!("Hold for options"))
        .role("status")
        .label(crate::t!("Hold for options"))
        .inert()
        .child(ring)
        .child(label(crate::t!("Hold for options"), tv_metrics::HOLD_LABEL, 600.0, white(0.8)).shrink());
    if anchor.trim().is_empty() {
        return row().pin(Some(0.0), None, Some(0.0), Some(31.0)).justify_center().child(pill);
    }
    pill.anchored(anchor, rune::Side::Bottom, rune::Align::Center, 9.0).anchored_margin(10.0)
}
