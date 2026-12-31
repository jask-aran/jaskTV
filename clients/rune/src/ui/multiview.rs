//! Multiview on the screen: the panes, their focus ring and action bar, the note banner, and the chooser that adds
//! and removes streams. The pane rectangles come from `crate::multiview::Multiview::placed`, so Rune's quads and
//! Android's hosts use the same bounds. Every action is a focus stop on the computer, phone and TV.

use super::*;
use crate::multiview::{Arrangement, PaneState};
use crate::Playing;
use rune::{ScrollSpec, SurfaceFit};
use std::cell::Cell;

thread_local! { static FOCUSED_PANE: Cell<usize> = const { Cell::new(0) }; }

/// The fractional `[x, y, w, h]` bounds last sent to Android for each lane, or None for full frame.
#[cfg(any(target_os = "android", test))]
thread_local! { static BOUNDED_LANES: std::cell::RefCell<[Option<[f32; 4]>; crate::backend::LANES as usize]> = const { std::cell::RefCell::new([None; crate::backend::LANES as usize]) }; }

#[cfg(all(test, not(target_os = "android")))]
thread_local! { static BOUNDS_CALLS: std::cell::RefCell<Vec<(u8, Option<[f32; 4]>)>> = const { std::cell::RefCell::new(Vec::new()) }; }

/// Sends one lane's fractional bounds to Android (`None` resets it to fill the frame); tests record the call.
#[cfg(any(target_os = "android", test))]
fn send_bounds(lane: u8, bounds: Option<[f32; 4]>) {
    #[cfg(target_os = "android")]
    match bounds {
        Some(b) => crate::android::exo_set_bounds(lane, b[0], b[1], b[2], b[3]),
        None => crate::android::exo_reset_bounds(lane),
    }
    #[cfg(all(test, not(target_os = "android")))]
    BOUNDS_CALLS.with(|v| v.borrow_mut().push((lane, bounds)));
}

/// Each pane rectangle as a fraction of the frame; a zero or non-finite frame has no usable bounds yet.
#[cfg(any(target_os = "android", test))]
fn fractional_bounds(rects: &[[f32; 4]], w: f32, h: f32) -> Vec<[f32; 4]> {
    if !(w.is_finite() && h.is_finite()) || w <= 0.0 || h <= 0.0 { return Vec::new(); }
    let [across, down] = GIVEN.with(|g| g.get());
    rects.iter().map(|r| [r[0] / w * across, r[1] / h * down, r[2] / w * across, r[3] / h * down]).collect()
}

/// Updates the per-lane cache from `desired` and returns only the calls needed: changed bounds, plus a reset for
/// every lane that has left the session.
#[cfg(any(target_os = "android", test))]
fn reconcile_bounds(desired: &[(u8, [f32; 4])]) -> Vec<(u8, Option<[f32; 4]>)> {
    let mut calls = Vec::new();
    BOUNDED_LANES.with(|cell| {
        let mut held = cell.borrow_mut();
        for (lane, want) in desired {
            let i = usize::from(*lane);
            let Some(slot) = held.get_mut(i) else { continue };
            if *slot != Some(*want) {
                *slot = Some(*want);
                calls.push((*lane, Some(*want)));
            }
        }
        for (i, slot) in held.iter_mut().enumerate() {
            if slot.is_some() && !desired.iter().any(|(lane, _)| usize::from(*lane) == i) {
                *slot = None;
                calls.push((i as u8, None));
            }
        }
    });
    calls
}

/// Gives each Android ExoHost the same fractional rectangle as its Rune tile, and resets lanes whose pane closed.
#[cfg(any(target_os = "android", test))]
fn sync_android_bounds(s: &State, m: &crate::multiview::Multiview, rects: &[[f32; 4]], w: f32, h: f32) {
    if !(w.is_finite() && h.is_finite()) || w <= 0.0 || h <= 0.0 { return; }
    let frac = fractional_bounds(rects, w, h);
    if !m.panes.is_empty() && frac.len() != m.panes.len() { return; }
    let desired: Vec<(u8, [f32; 4])> = m.panes.iter().enumerate().filter_map(|(i, pane)| {
        let lane = s.mv_lanes.get(&pane.id)?.lane;
        Some((lane, *frac.get(i)?))
    }).collect();
    for (lane, bounds) in reconcile_bounds(&desired) { send_bounds(lane, bounds); }
}

/// Hands every Android host back its full frame once no Multiview session is on screen: the chosen pane can stay
/// open on its lane with the grid's bounds otherwise, and a later single open would inherit them.
pub(crate) fn leave_bounds() {
    #[cfg(any(target_os = "android", test))]
    {
        let lanes: Vec<u8> = BOUNDED_LANES.with(|cell| {
            let mut held = cell.borrow_mut();
            held.iter_mut().enumerate().filter_map(|(i, slot)| slot.take().map(|_| i as u8)).collect()
        });
        for lane in lanes { send_bounds(lane, None); }
    }
}

#[cfg(all(test, not(target_os = "android")))]
fn take_bounds_calls() -> Vec<(u8, Option<[f32; 4]>)> { BOUNDS_CALLS.with(|v| std::mem::take(&mut *v.borrow_mut())) }

thread_local! {
    /// How much of the window's width and height the picture has: a room beside it has the rest.
    static GIVEN: Cell<[f32; 2]> = const { Cell::new([1.0, 1.0]) };
    /// The play whose one picture was last given its part, as each new one opens over the whole frame.
    static GIVEN_TO: Cell<u64> = const { Cell::new(0) };
}

/// Gives the picture its part of the window while a room has the rest. Rune's own pictures go by the layout; Android's lies
/// under it and is told.
pub(crate) fn give_room(s: &State, across: f32, down: f32) {
    GIVEN.with(|g| g.set([across, down]));
    let _ = (s, &GIVEN_TO);
    #[cfg(any(target_os = "android", test))]
    if s.multiview.is_none() {
        if across >= 1.0 && down >= 1.0 { leave_bounds(); return; }
        let turn = crate::devices::attempt(s);
        if GIVEN_TO.with(|g| g.replace(turn)) != turn { BOUNDED_LANES.with(|held| *held.borrow_mut() = Default::default()); }
        for (lane, bounds) in reconcile_bounds(&[(s.mv_play_lane, [0.0, 0.0, across, down])]) { send_bounds(lane, bounds); }
    }
}

/// The pane the remote or pointer was last over; Swap, Full screen, Close pane and Sound act on it.
fn focused_pane(s: &State) -> usize {
    let Some(m) = &s.multiview else { return 0 };
    if m.panes.is_empty() { return 0; }
    let n = FOCUSED_PANE.with(|c| c.get());
    if n < m.panes.len() { n } else { m.chosen.min(m.panes.len() - 1) }
}

/// A labelled player pill: the same material and height across the multiview bar.
fn action_button(key: &'static str, glyph: &'static rune::Icon, words: String, size: f32, on: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    player_glass(row().key(key).h(size).px(if size < 42.0 { 9.0 } else { 12.0 }).radius(size / 2.0).items_center().gap(5.0)
        .cursor(Cursor::Pointer).help(words.clone()).tv()
        .on_press(move |s: &mut State, tx: &mut Tx| { on(s, tx); tx.instant(); }))
        .child(icon(glyph, (size * 0.42).max(14.0)).color(Color::WHITE))
        .child(label(words, if size < 42.0 { 12.0 } else { 13.0 }, 600.0, Color::WHITE))
}

/// The pane grid, its action bar, the note banner and the Back stop when the ordinary controls are hidden.
/// Called in place of the single picture while a Multiview session is open; the ordinary player chrome still wraps
/// this and follows the chosen pane (which `State::bind_chosen` keeps on `Play`).
pub(crate) fn view(s: &State, p: &Play, w: f32, h: f32) -> El {
    let mut root = el().key("mv-view").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).w_full().h_full();
    let Some(m) = &s.multiview else { return root };
    let phone = phone_layout() && !on_tv();
    let tv = on_tv();
    let rects = m.placed(phone, w, h);
    #[cfg(any(target_os = "android", test))]
    sync_android_bounds(s, m, &rects, w, h);
    if m.panes.is_empty() {
        let words = if p.video.is_none() { "This stream has no picture." } else { "No streams in this session." };
        return root.child(el().key("mv-missing").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center()
            .child(label(words, 15.0, 500.0, white(0.88)).wrap().align(Align::Center).max_w(480.0)));
    }
    let full = m.full.filter(|i| *i < m.panes.len());
    let mut order: Vec<usize> = (0..m.panes.len()).filter(|i| Some(*i) != full).collect();
    order.extend(full);
    for i in order {
        let pane = &m.panes[i];
        let [x, y, rw, rh] = rects.get(i).copied().unwrap_or([0.0, 0.0, w, h]);
        let chosen = i == m.chosen;
        let failed_now = pane.video.failed().map(|why| crate::plain_why(&why));
        let fail = match &pane.state {
            PaneState::Failed(why) => Some(if why.is_empty() { "This stream won't play.".to_string() } else { crate::plain_why(why) }),
            PaneState::Unsupported => Some("This device can't decode this stream.".to_string()),
            _ => failed_now,
        };
        let mut tile = el().key(format!("mv-choose-{i}"))
            .pin(Some(x), Some(y), None, None).size(rw.max(1.0), rh.max(1.0))
            .fill(if pane.video.overlay() { Color::TRANSPARENT } else { Color::BLACK })
            .cursor(Cursor::Pointer)
            .focusable(true).press_on_return().focus_ring(3.0, -3.0, Color::WHITE)
            .help(format!("Pane {}: {}", i + 1, pane.item.title))
            .on_focus_change(move |_s: &mut State, on: bool, _tx: &mut Tx| if on { FOCUSED_PANE.with(|c| c.set(i)); })
            .on_press(move |s: &mut State, tx: &mut Tx| {
                FOCUSED_PANE.with(|c| c.set(i));
                if s.multiview.as_ref().is_some_and(|m| i < m.panes.len()) { s.alongside_choose(i, tx); }
            });
        tile = if chosen { tile.border(3.0, Color::WHITE).autofocus() } else { tile.border(1.0, white(0.22)) };
        // Android's Exo panes draw under the translucent RuneView; no Rune quad may cover the hardware surface.
        if !pane.video.overlay() {
            tile = tile.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).native_surface(pane.video.surface(), SurfaceFit::Fit));
        }
        let mut overlay = col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).px(10.0).py(8.0).gap(4.0).inert();
        overlay = overlay.child(row().w_full().items_center().gap(6.0)
            .child(label(pane.item.title.clone(), if phone { 12.0 } else { 13.0 }, 600.0, Color::WHITE).truncate().grow(1.0).shrink())
            .children(chosen.then(|| icon(&icons::SOUND, 15.0).color(Color::WHITE))));
        if let Some(why) = fail {
            overlay = overlay.child(el().key(format!("mv-error-{i}")).w_full().grow(1.0).center()
                .child(label(why, if phone { 12.5 } else { 13.5 }, 500.0, white(0.92)).wrap().align(Align::Center)));
        } else if pane.state == PaneState::Opening || pane.video.loading() {
            overlay = overlay.child(el().key(format!("mv-opening-{i}")).w_full().grow(1.0).center()
                .child(label("Opening…", 13.0, 500.0, white(0.85))));
        }
        root = root.child(tile.child(overlay));
    }
    if let Some(note) = m.note.clone() {
        let mut line = row().key("mv-note").pin(Some(12.0), Some(if phone { 58.0 } else if tv { 54.0 } else { 64.0 }), Some(12.0), None)
            .items_center().justify_center().gap(8.0).flex_wrap();
        line = line.child(el().key("mv-note-text").px(12.0).py(7.0).radius(14.0).fill(black(0.72))
            .child(label(note, if tv { tv_metrics::BODY } else { 13.0 }, 500.0, Color::WHITE).wrap().align(Align::Center)));
        line = line.child(action_button("mv-note-retry", &icons::RETRY, "Retry".into(), if phone { TOUCH } else if tv { tv_metrics::PLAYER_BTN } else { 36.0 },
            |s: &mut State, tx: &mut Tx| s.open_alongside("mv-retry", tx)));
        line = line.child(action_button("mv-note-close", &icons::CLOSE, "Close".into(), if phone { TOUCH } else if tv { tv_metrics::PLAYER_BTN } else { 36.0 },
            |s: &mut State, _tx: &mut Tx| { if let Some(m) = &mut s.multiview { m.note = None; } }));
        root = root.child(line);
    }
    // TV, phone and hidden controls reach Back here; with the ordinary controls up, player-back does the same.
    if !p.controls_shown(s.clock, p.playing()) {
        let back = if phone { TOUCH } else if tv { tv_metrics::PLAYER_BTN } else { 44.0 };
        root = root.child(el().key("mv-back-slot").pin(Some(16.0), Some(16.0), None, None)
            .child(player_circle(&icons::BACK, "Back", back).key("mv-back").on_press(|s: &mut State, tx: &mut Tx| s.alongside_back(tx))));
    }
    let size = if phone { TOUCH } else if tv { tv_metrics::PLAYER_BTN } else { 44.0 };
    let gap = if phone { 6.0 } else { 8.0 };
    let bar_h = if phone { size * 2.0 + gap + 8.0 } else { size + 8.0 };
    let bottom = if phone { 150.0 } else if tv { 132.0 } else { 134.0 };
    let mut bar = row().key("mv-actions").pin(Some(12.0), None, Some(12.0), Some(bottom)).h(bar_h)
        .gap(gap).flex_wrap().justify_center().items_center();
    // The same keys, icons and order on every layout; a phone adds Sound for touch.
    bar = bar.child(action_button("mv-add", &icons::PLUS, "Add".into(), size, |s: &mut State, tx: &mut Tx| s.open_alongside("mv-add", tx)));
    if phone {
        bar = bar.child(action_button("mv-sound", &icons::SOUND, "Sound".into(), size, |s: &mut State, tx: &mut Tx| {
            let n = focused_pane(s);
            s.alongside_choose(n, tx);
        }));
    }
    bar = bar.child(action_button("mv-swap", &icons::SORT, "Swap".into(), size, |s: &mut State, tx: &mut Tx| {
        let n = focused_pane(s);
        let chosen = s.multiview.as_ref().map_or(0, |m| m.chosen);
        s.alongside_swap(n);
        if let Some(m) = &s.multiview {
            let at = chosen.min(m.panes.len().saturating_sub(1));
            FOCUSED_PANE.with(|c| c.set(at));
            tx.focus_when_shown(format!("mv-choose-{at}"), true);
        }
    }));
    let layout_words = if m.layout == Arrangement::Grid { "Focus" } else { "Grid" };
    bar = bar.child(action_button("mv-layout", &icons::ASPECT, layout_words.into(), size, |s: &mut State, _tx: &mut Tx| s.alongside_layout()));
    let full_words = if m.full.is_some() { "Restore" } else { "Full screen" };
    bar = bar.child(action_button("mv-full", &icons::FULLSCREEN, full_words.into(), size, |s: &mut State, tx: &mut Tx| {
        let n = focused_pane(s);
        if s.multiview.as_ref().is_some_and(|m| m.full.is_some()) { s.alongside_back(tx); } else { s.alongside_full(n, tx); }
    }));
    bar = bar.child(action_button("mv-close", &icons::CLOSE, "Close pane".into(), size, |s: &mut State, tx: &mut Tx| {
        let n = focused_pane(s);
        s.alongside_close(n, tx);
        if let Some(m) = &s.multiview {
            let at = m.chosen.min(m.panes.len().saturating_sub(1));
            FOCUSED_PANE.with(|c| c.set(at));
            tx.focus_when_shown(format!("mv-choose-{at}"), true);
        }
    }));
    root = root.child(bar);
    // The holder card stays reachable after the chooser closes; inside the chooser it is mounted in the panel.
    if !s.mv_chooser {
        if let Some(holder) = s.mv_holder.as_ref().or_else(|| p.in_use.holder.as_ref()) {
            root = root.child(in_use_card(s, p, holder, h).key("mv-holder"));
        }
    }
    root
}

#[derive(Clone)]
enum Pick {
    Pane(String),
    Pending,
    Item(Playing),
}

struct Choice {
    pick: Pick,
    title: String,
    detail: String,
    selected: bool,
}

#[cfg(test)]
thread_local! { static LIBRARY_CARDS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// Test count of library cards read while ordering the chooser's pages, since the last call.
#[cfg(test)]
pub(crate) fn take_library_cards_read() -> usize { LIBRARY_CARDS_READ.with(|c| c.replace(0)) }

/// The library's own and watchlist keys and TMDB ids, read once so ordering the chooser's pages doesn't rescan the library.
fn library_cards(lib: &crate::model::Library) -> (std::collections::HashSet<&str>, std::collections::HashSet<(i64, bool)>) {
    let mut keys = std::collections::HashSet::new();
    let mut ids = std::collections::HashSet::new();
    for c in lib.owned.iter().chain(&lib.watchlist) {
        #[cfg(test)]
        LIBRARY_CARDS_READ.with(|n| n.set(n.get() + 1));
        keys.insert(c.key.as_str());
        if let Some(t) = c.tmdb { ids.insert((t, c.show)); }
    }
    (keys, ids)
}

fn push_choice(out: &mut Vec<Choice>, seen: &mut std::collections::HashSet<String>, key: String, pick: Pick, title: String, detail: String, selected: bool) {
    if key.is_empty() || !seen.insert(key) { return; }
    out.push(Choice { pick, title, detail, selected });
}

/// What the chooser can toggle: this session's panes, then on-now games, cached TV channels, watch history, free
/// channels and every cached title page's copies and own files. Nothing starts or asks anyone here; each row only
/// calls the claim that `alongside_add` or `alongside_close` sends.
fn choices(s: &State) -> Vec<Choice> {
    let mut out = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    if let Some(m) = &s.multiview {
        for pane in &m.panes {
            push_choice(&mut out, &mut seen, pane.item.media_key.clone(), Pick::Pane(pane.id.clone()), pane.item.title.clone(),
                pane.item.subtitle.clone().unwrap_or_else(|| "In this session".into()), true);
        }
    }
    for p in &s.mv_pending {
        push_choice(&mut out, &mut seen, p.item.media_key.clone(), Pick::Pending, p.item.title.clone(), "Adding…".into(), true);
    }
    for row in s.live.multiview_games() {
        push_choice(&mut out, &mut seen, row.item.media_key.clone(), Pick::Item(row.item), row.title, row.detail, false);
    }
    for row in s.live.multiview_channels() {
        push_choice(&mut out, &mut seen, row.item.media_key.clone(), Pick::Item(row.item), row.title, row.detail, false);
    }
    for w in &s.watching {
        let Some(play) = &w.play else { continue };
        let title = if play.title.is_empty() { w.name.clone() } else { play.title.clone() };
        let detail = play.subtitle.clone().or_else(|| w.detail.clone()).unwrap_or_default();
        push_choice(&mut out, &mut seen, play.media_key.clone(), Pick::Item(play.clone()), title, detail, false);
    }
    if let Some(f) = &s.free {
        for c in &f.channels {
            if !c.key.starts_with("live|") { continue; }
            let detail = s.free_now.now.get(&c.key).cloned().filter(|t| !t.is_empty()).unwrap_or_else(|| c.what.clone());
            let play = Playing { title: c.name.clone(), subtitle: Some(detail.clone()).filter(|t| !t.is_empty()), media_key: c.key.clone(), ..Default::default() };
            push_choice(&mut out, &mut seen, c.key.clone(), Pick::Item(play), c.name.clone(), detail, false);
        }
    }
    // Every cached title page offers its copies and own files: `s.open` keeps the pages behind the current one and
    // `s.titles` the recent cache, so a library or watchlist title's own file stays reachable after its page closes.
    let mut pages: Vec<&crate::Open> = s.open.iter().chain(s.titles.iter().map(|(_, o)| o)).collect();
    if pages.len() > 1 {
        if let Some(lib) = &s.library {
            let (keys, ids) = library_cards(lib);
            let mine = |o: &crate::Open| keys.contains(o.card.key.as_str()) || o.card.tmdb.is_some_and(|t| ids.contains(&(t, o.card.show)));
            pages.sort_by_cached_key(|o| !mine(*o));
        }
    }
    for o in pages {
        let Some(page) = &o.page else { continue };
        for copy in &page.copies {
            if copy.media_key.is_empty() { continue; }
            let detail = if copy.version.is_empty() { copy.provider.clone() } else { copy.version.clone() };
            let play = Playing { title: page.card.title.clone(), subtitle: Some(copy.label.clone()).filter(|t| !t.is_empty()), media_key: copy.media_key.clone(), ..Default::default() };
            push_choice(&mut out, &mut seen, copy.media_key.clone(), Pick::Item(play), format!("{} · {}", page.card.title, copy.label), detail, false);
        }
        for ep in &page.own {
            if ep.media_key.is_empty() { continue; }
            let play = Playing { title: page.card.title.clone(), subtitle: Some(ep.label.clone()), media_key: ep.media_key.clone(), ..Default::default() };
            push_choice(&mut out, &mut seen, ep.media_key.clone(), Pick::Item(play), format!("{} · {}", page.card.title, ep.label), ep.name.clone().unwrap_or_default(), false);
        }
    }
    // Remembered page streams outlive `s.titles`, which polling clears while anything plays.
    for row in crate::ui::live::multiview_title_streams(&seen) {
        push_choice(&mut out, &mut seen, row.item.media_key.clone(), Pick::Item(row.item), row.title, row.detail, false);
    }
    out
}

/// Closes the chooser; a session opened from a page with nothing added yet releases its empty claim too.
fn close_chooser(s: &mut State) {
    s.mv_chooser = false;
    if s.play.is_none() && s.multiview.as_ref().is_some_and(|m| m.panes.is_empty()) { s.release_multiview(); }
}

fn toggle(s: &mut State, pick: &Pick, tx: &mut Tx) {
    match pick {
        Pick::Pane(id) => {
            let at = s.multiview.as_ref().and_then(|m| m.panes.iter().position(|p| &p.id == id));
            if let Some(i) = at { s.alongside_close(i, tx); }
        }
        Pick::Pending => {}
        Pick::Item(item) => {
            let existing = s.multiview.as_ref().and_then(|m| m.panes.iter().position(|p| p.item.media_key == item.media_key));
            if let Some(i) = existing { s.alongside_close(i, tx); }
            else if !s.mv_pending.iter().any(|p| p.item.media_key == item.media_key) { s.alongside_add(item.clone(), tx); }
        }
    }
    tx.instant();
}

/// The Watch alongside chooser over the player or the page it was opened from, or None when closed. It reads the
/// capacity core sent (cached accounts, no provider ask), shows the core note and toggles rows by claim.
pub(crate) fn chooser(s: &State, w: f32, h: f32) -> Option<El> {
    if !s.mv_chooser || s.multiview.is_none() { return None; }
    let phone = phone_layout() && !on_tv();
    let tv = on_tv();
    let pad = if phone { 12.0 } else if tv { 24.0 } else { 32.0 };
    let avail_w = (w - 2.0 * pad).max(1.0);
    let panel_w = avail_w.min(if tv { 560.0 } else { 520.0 });
    let max_h = (h - 2.0 * pad).max(120.0);
    let list_h = (max_h - 66.0).max(60.0);
    let rows = choices(s);
    let has_rows = !rows.is_empty();
    let count = s.multiview.as_ref().map_or(0, |m| m.panes.len()) + s.mv_pending.len();
    let max = s.mv_capacity.as_ref().map_or_else(|| crate::multiview::max_panes(phone), |c| if c.device_max > 0 { c.device_max } else { crate::multiview::max_panes(phone) });
    let close_size = if tv { tv_metrics::STATS_CLOSE } else if phone { 36.0 } else { 34.0 };
    let mut close = player_circle(&icons::CLOSE, "Close", close_size).key("mv-chooser-close")
        .on_press(|s: &mut State, tx: &mut Tx| { close_chooser(s); tx.instant(); });
    if !has_rows { close = close.autofocus(); }
    let header = row().w_full().items_center().gap(8.0).px(if phone { 14.0 } else { 16.0 }).pt(12.0).pb(6.0)
        .child(label("Watch alongside", if tv { tv_metrics::SETTINGS_TITLE } else { 16.0 }, 700.0, Color::WHITE).grow(1.0).shrink().truncate())
        .child(label(format!("{count} of {max} streams"), if tv { tv_metrics::CONTROL_LABEL_SM } else { 13.0 }, 600.0, white(0.78)).shrink())
        .child(close);
    let mut body = col().key("mv-chooser-rows").w_full().gap(2.0).px(if phone { 8.0 } else { 10.0 }).pb(8.0);
    let holder = s.mv_holder.as_ref().or_else(|| s.play.as_ref().and_then(|p| p.in_use.holder.as_ref()));
    let note = s.multiview.as_ref().and_then(|m| m.note.clone())
        .or_else(|| s.mv_capacity.as_ref().and_then(|c| c.note.clone()))
        .filter(|n| holder.is_none_or(|h| n.as_str() != h.words().as_str()));
    if let Some(holder) = holder {
        let stopping = s.mv_holder_stopping || s.play.as_ref().is_some_and(|p| p.in_use.stopping);
        let failed = s.multiview.as_ref().and_then(|m| m.note.as_deref()).filter(|n| *n != holder.words().as_str());
        body = body.child(col().key("mv-holder").w_full().items_center().py(6.0).child(in_use_panel(s, holder, stopping, failed, h)));
    }
    if let Some(note) = note {
        body = body.child(el().key("mv-chooser-note").w_full().px(if phone { 8.0 } else { 10.0 }).py(6.0)
            .child(label(note, if tv { tv_metrics::BODY } else { 12.5 }, 500.0, c(0xFFB4A8)).wrap()));
    }
    if let Some(cap) = &s.mv_capacity {
        if !cap.limits.is_empty() {
            let mut limits = row().w_full().flex_wrap().gap(6.0).px(if phone { 8.0 } else { 10.0 }).py(2.0);
            for l in &cap.limits {
                limits = limits.child(label(format!("{} {}/{}", l.name, l.used, l.allowed), if tv { tv_metrics::CAPTION } else { 11.5 }, 500.0, white(0.62)));
            }
            body = body.child(limits);
        }
    }
    for (i, row_data) in rows.into_iter().enumerate() {
        let Choice { pick, title, detail, selected } = row_data;
        let mut r = row().key(format!("mv-chooser-row-{i}")).w_full().min_h(if phone { TOUCH } else if tv { tv_metrics::CTX_ROW_H } else { 46.0 })
            .px(if tv { 15.0 } else { 14.0 }).py(if tv { 7.0 } else { 8.0 }).gap(10.0).items_center().radius(10.0)
            .cursor(Cursor::Pointer).hover_fill(white(0.09)).focus_fill(white(0.14))
            .focusable(true).press_on_return().tv_inner_ring()
            .help(format!("{} {title}", if selected { "Remove" } else { "Add" }));
        if i == 0 && holder.is_none() { r = r.autofocus(); }
        r = r.child(label(if selected { "✓" } else { "+" }, if tv { tv_metrics::PLAYER_TIME } else { 15.0 }, 700.0, if selected { Color::WHITE } else { white(0.65) }).w(18.0).shrink());
        r = r.child(col().grow(1.0).shrink().min_w(0.0).gap(1.0)
            .child(label(title, if tv { tv_metrics::CONTROL_LABEL } else { 14.0 }, 600.0, Color::WHITE).truncate())
            .children((!detail.is_empty()).then(|| label(detail, if tv { tv_metrics::CAPTION } else { 11.5 }, 400.0, white(0.62)).truncate())));
        r = r.on_press(move |s: &mut State, tx: &mut Tx| toggle(s, &pick, tx));
        body = body.child(r);
    }
    let panel = col().key("mv-chooser-panel").w(panel_w).max_h(max_h).radius(if phone { 18.0 } else { 20.0 })
        .fill(c(0x404040).alpha(0.92)).border(1.0, white(0.18))
        .role("dialog").label("Watch alongside")
        .modal(true, close_chooser)
        .directional_focus()
        .child(header)
        .child(col().key("mv-chooser-list").w_full().min_h(0.0).max_h(list_h).scroll(ScrollSpec::default()).scroll_edge_fade(12.0).child(body));
    Some(col().key("mv-chooser").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).w_full().h_full()
        .fill(black(0.45)).instant_entrances()
        .child(col().w_full().h_full().px(pad).py(pad).center().child(panel)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{self, Backend};
    use crate::in_use::Holder;
    use crate::model::{Card as ModelCard, Episode, Free, FreeChannel, Library, TitlePage};
    use crate::multiview::{Accepted, Capacity, Claimed, Limit, Multiview, Proposed, Rejected};
    use rune::{Key, KeyEvent, NativeSurface};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    type Rt = rune::Runtime<State>;

    struct Probe {
        surface: NativeSurface,
        overlay: bool,
        unsupported: AtomicBool,
        playing: AtomicBool,
        at: Mutex<f64>,
        held: Mutex<Option<(f64, f64)>>,
        subtitle: std::sync::atomic::AtomicI32,
        tracks: Mutex<Arc<[backend::Track]>>,
        how: Mutex<Option<crate::subs::How>>,
        log: Mutex<Vec<String>>,
    }

    impl Probe {
        fn new(overlay: bool) -> Arc<Probe> {
            Arc::new(Probe { surface: NativeSurface::new(), overlay, unsupported: AtomicBool::new(false),
                playing: AtomicBool::new(false), at: Mutex::new(0.0), held: Mutex::new(None),
                subtitle: std::sync::atomic::AtomicI32::new(-1), tracks: Mutex::new(Arc::from(Vec::<backend::Track>::new())),
                how: Mutex::new(None), log: Mutex::new(Vec::new()) })
        }
    }

    struct PaneProbe(Arc<Probe>);

    impl Backend for PaneProbe {
        fn surface(&self) -> &NativeSurface { &self.0.surface }
        fn overlay(&self) -> bool { self.0.overlay }
        fn engine_unsupported(&self) -> bool { self.0.unsupported.load(Ordering::Relaxed) }
        fn failed(&self) -> Option<String> { None }
        fn loading(&self) -> bool { false }
        fn ended(&self) -> bool { false }
        fn playing(&self) -> bool { self.0.playing.load(Ordering::Relaxed) }
        fn time(&self) -> f64 { *self.0.at.lock().unwrap() }
        fn held(&self) -> Option<(f64, f64)> { *self.0.held.lock().unwrap() }
        fn duration(&self) -> f64 { 0.0 }
        fn speed(&self) -> f64 { 1.0 }
        fn set_playing(&self, play: bool) { self.0.playing.store(play, Ordering::Relaxed); self.0.log.lock().unwrap().push(format!("playing:{play}")); }
        fn seek(&self, _: f64) {}
        fn set_speed(&self, _: f64) {}
        fn set_volume(&self, volume: f32) { self.0.log.lock().unwrap().push(format!("volume:{volume}")); }
        fn tracks(&self) -> Arc<[backend::Track]> { self.0.tracks.lock().unwrap().clone() }
        fn audio_track(&self) -> i32 { -1 }
        fn select_audio(&self, _: i32) {}
        fn subtitle_track(&self) -> i32 { self.0.subtitle.load(Ordering::Relaxed) }
        fn select_subtitle(&self, index: i32) { self.0.subtitle.store(index, Ordering::Relaxed); }
        fn subtitles(&self, _: f64) -> crate::subs::Subtitles { Default::default() }
        fn set_subtitles(&self, how: crate::subs::How) { *self.0.how.lock().unwrap() = Some(how); }
        fn badge(&self) -> Option<String> { None }
        fn reading(&self) -> Option<backend::Reading> { None }
        fn facts(&self, _: f64) -> Vec<(&'static str, String)> { Vec::new() }
    }

    fn size() -> (f32, f32) {
        if on_tv() { (960.0, 540.0) } else if phone_layout() { (412.0, 900.0) } else { (1400.0, 900.0) }
    }

    fn frames(rt: &mut Rt, n: usize) { for _ in 0..n { rt.frame(1.0 / 60.0); } }
    fn settle(rt: &mut Rt) { frames(rt, 14); }
    fn focused(rt: &Rt) -> String { rt.core().focused_key().unwrap_or_default().to_string() }
    fn has(rt: &Rt, key: &str) -> bool { rt.elements().iter().any(|e| e.path.split('/').any(|k| k == key) || e.key.as_deref() == Some(key)) }
    fn says(rt: &Rt, words: &str) -> bool { rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains(words))) }

    fn runtime(sz: (f32, f32), fill: impl FnOnce(&mut State)) -> Rt {
        crate::ui::live::forget_title_streams();
        let app = rune::App::new(rune::AppSpec::without_init("t", sz, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.free_now_due = f64::MAX;
        fill(&mut s);
        let mut rt = rune::Runtime::new(s, crate::ui::view, sz, rune::Env::new(true, 1.0));
        rt.hooks.on_key_capture = Some(crate::on_key);
        rt.hooks.on_key_up_capture = Some(crate::on_key_up);
        frames(&mut rt, 20);
        rt
    }

    fn panes_into(s: &mut State, keys: &[&str], probes: &[Arc<Probe>]) {
        let phone = phone_layout();
        s.multiview = Some(Multiview::new_for("s-test".into(), phone));
        s.mv_max = crate::multiview::max_panes(phone);
        s.mv_seq = keys.len() as u32;
        s.mv_volume = 1.0;
        s.mv_chooser = false;
        s.mv_capacity = None;
        s.mv_holder = None;
        s.mv_lanes.clear();
        s.mv_pending.clear();
        FOCUSED_PANE.with(|c| c.set(0));
        for (i, key) in keys.iter().enumerate() {
            crate::test_backend(Box::new(PaneProbe(probes[i].clone())));
            let id = format!("p{i}");
            let item = Playing { title: format!("Pane {i}"), subtitle: Some("Detail".into()), media_key: (*key).to_string(), ..Default::default() };
            s.open_claimed_pane(&Proposed::new(id.clone(), item), &Accepted { id, k: (*key).to_string(), source: "login".into() });
        }
    }

    fn mv_runtime(keys: &[&str], overlay: bool) -> (Rt, Vec<Arc<Probe>>) {
        let probes: Vec<Arc<Probe>> = (0..keys.len()).map(|_| Probe::new(overlay)).collect();
        let inside = probes.clone();
        let keys: Vec<String> = keys.iter().map(|s| s.to_string()).collect();
        let rt = runtime(size(), move |s| {
            let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
            panes_into(s, &refs, &inside);
        });
        (rt, probes)
    }

    fn focus(rt: &mut Rt, key: &str) {
        let k = key.to_string();
        rt.update(|_, tx| tx.focus_when_shown(k, true));
        settle(rt);
        assert_eq!(focused(rt), key, "focus reached {key}");
    }

    fn press(rt: &mut Rt, key: Key) {
        let ev = KeyEvent { key, mods: Default::default() };
        rt.key(ev.clone());
        rt.key_up(ev);
        settle(rt);
    }

    #[test]
    fn every_pane_mounts_one_native_surface_at_its_rectangle() {
        let (mut rt, _probes) = mv_runtime(&["live|u|a", "live|u|b"], false);
        let (w, h) = size();
        assert_eq!(rt.surfaces().len(), 2, "two panes mount one native surface each");
        let rects = rt.state.multiview.as_ref().unwrap().placed(phone_layout(), w, h);
        for (i, want) in rects.iter().enumerate() {
            let got = rt.presented(&format!("mv-choose-{i}")).unwrap_or_else(|| panic!("no pane {i}")).0;
            assert!((got[0] - want[0]).abs() <= 1.0 && (got[1] - want[1]).abs() <= 1.0
                && (got[2] - want[2]).abs() <= 1.0 && (got[3] - want[3]).abs() <= 1.0, "pane {i} at {got:?}, not {want:?}");
        }
    }

    /// On a phone the hidden Multiview centre transport keeps the 10 s skips for a live stream with a rewind buffer.
    #[test]
    fn hidden_multiview_controls_keep_the_live_skips_on_a_phone() {
        if !phone_layout() || on_tv() { return; }
        let probe = Probe::new(false);
        probe.playing.store(true, Ordering::Relaxed);
        *probe.at.lock().unwrap() = 150.0;
        *probe.held.lock().unwrap() = Some((100.0, 400.0));
        let inside = probe.clone();
        let other = Probe::new(false);
        // Two panes keep the session open: one pane settles back to the ordinary single player on the poll.
        let mut rt = runtime(size(), move |s| panes_into(s, &["live|u|a", "live|u|b"], &[inside, other]));
        rt.update(|s, tx| { let now = s.clock + 0.05; crate::poll(s, now, tx); });
        rt.update(|s, _| {
            let p = s.play.as_mut().expect("the chosen pane drives the play");
            p.tv_controls_hidden = true;
            p.shown_until = 0.0;
        });
        frames(&mut rt, 3);
        assert!(rt.state.play.as_ref().is_some_and(|p| p.live_span(rt.state.clock).is_some()), "the live stream has a rewind buffer");
        assert!(has(&rt, "rewind") && has(&rt, "forward"), "hidden Multiview controls still offer the 10 s skips");
    }

    /// Choosing a subtitle track in the player's list hands the engine the saved timing and the
    /// look changed while subtitles were off in the same press, not at the next poll.
    #[test]
    fn choosing_a_subtitle_track_hands_the_engine_the_look_at_once() {
        let probe = Probe::new(false);
        probe.playing.store(true, Ordering::Relaxed);
        let inside = probe.clone();
        let mut rt = runtime(size(), move |s| {
            let t = |index, kind, label: &str| backend::Track { index, kind, label: label.into(), readable: true, picture: false, english: true, original: false, forced: false };
            *inside.tracks.lock().unwrap() = Arc::from(vec![t(1, 1, "English"), t(4, 2, "English")]);
            s.prefs.subtitle_timing = vec![crate::subs::Timing { key: "movie|u|a".into(), ms: 250 }];
            panes_into(s, &["movie|u|a"], &[inside]);
        });
        rt.update(|s, tx| { s.size_subtitles(1, tx); s.style_subtitles(|st| st.ink = 1, tx); });
        let before = *probe.how.lock().unwrap();
        assert_eq!(before.map(|h| (h.scale, h.ink)), Some((1.0, 0)), "while off the engine keeps the look from opening");
        rt.update(|s, _| {
            let p = s.play.as_mut().expect("the chosen pane drives the play");
            p.player_menu = Some(crate::PlayerMenu::Tracks);
            p.controls_pinned = true;
        });
        frames(&mut rt, 12);
        rt.update(|_, tx| tx.focus("track-4", true));
        frames(&mut rt, 5);
        press(&mut rt, Key::Enter);
        assert_eq!(probe.subtitle.load(Ordering::Relaxed), 4, "the English track is on");
        let how = probe.how.lock().unwrap().expect("the engine was told the look");
        assert_eq!((how.later_ms, how.scale, how.ink), (250, 1.25, 1), "the engine hears the look as the track is chosen");
    }

    #[test]
    fn an_overlay_pane_draws_no_quad_and_the_player_stays_transparent() {
        let (mut rt, _probes) = mv_runtime(&["live|u|a", "live|u|b"], true);
        assert!(rt.surfaces().is_empty(), "overlay panes emit no Rune surface quad");
        let root = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("player")).expect("the player root");
        assert_eq!(root.fill.a, 0.0, "the root is transparent so the hardware surfaces show");
    }

    #[test]
    fn every_action_is_reached_and_worked_by_focus_and_return() {
        let (mut rt, _probes) = mv_runtime(&["live|u|a", "live|u|b"], false);
        focus(&mut rt, "mv-choose-1");
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.multiview.as_ref().unwrap().chosen, 1);
        assert_eq!(rt.state.play.as_ref().unwrap().item.media_key, "live|u|b");
        if phone_layout() && !on_tv() {
            focus(&mut rt, "mv-choose-0");
            focus(&mut rt, "mv-sound");
            press(&mut rt, Key::Enter);
            assert_eq!(rt.state.multiview.as_ref().unwrap().chosen, 0);
        }
        focus(&mut rt, "mv-layout");
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.multiview.as_ref().unwrap().layout, Arrangement::Grid);
        focus(&mut rt, "mv-choose-1");
        press(&mut rt, Key::Enter);
        focus(&mut rt, "mv-choose-0");
        focus(&mut rt, "mv-swap");
        press(&mut rt, Key::Enter);
        let m = rt.state.multiview.as_ref().unwrap();
        assert_eq!(m.panes.iter().map(|p| p.item.media_key.as_str()).collect::<Vec<_>>(), ["live|u|b", "live|u|a"]);
        assert_eq!(rt.state.play.as_ref().unwrap().item.media_key, "live|u|a");
        focus(&mut rt, "mv-add");
        press(&mut rt, Key::Enter);
        assert!(rt.state.mv_chooser && has(&rt, "mv-chooser"));
        press(&mut rt, Key::Escape);
        assert!(!rt.state.mv_chooser, "Back closes the chooser");
        focus(&mut rt, "mv-choose-0");
        focus(&mut rt, "mv-full");
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.multiview.as_ref().unwrap().full, Some(0));
        press(&mut rt, Key::Escape);
        assert_eq!(rt.state.multiview.as_ref().unwrap().full, None);
        focus(&mut rt, "mv-choose-0");
        focus(&mut rt, "mv-close");
        press(&mut rt, Key::Enter);
        assert!(rt.state.multiview.is_none(), "one pane left is the ordinary single player again");
        assert_eq!(rt.state.play.as_ref().unwrap().item.media_key, "live|u|a", "the kept pane keeps playing");
        rt.update(|s, tx| s.open_alongside("mv-add", tx));
        settle(&mut rt);
        focus(&mut rt, "mv-chooser-row-0");
        press(&mut rt, Key::Enter);
        assert!(rt.state.multiview.is_none() && rt.state.play.is_none(), "closing the last pane leaves the player");
    }

    #[test]
    fn the_action_bar_fits_every_window_and_a_phone_has_all_six_actions() {
        let (mut rt, _probes) = mv_runtime(&["live|u|a", "live|u|b"], false);
        let (w, h) = size();
        let bar = rt.presented("mv-actions").expect("the action bar").0;
        assert!(bar[0] >= -0.5 && bar[1] >= -0.5 && bar[0] + bar[2] <= w + 0.5 && bar[1] + bar[3] <= h + 0.5, "bar {bar:?} fits {w}x{h}");
        let mut keys = vec!["mv-add", "mv-swap", "mv-layout", "mv-full", "mv-close"];
        if phone_layout() && !on_tv() { keys.push("mv-sound"); }
        for k in keys {
            let r = rt.presented(k).unwrap_or_else(|| panic!("no {k}")).0;
            assert!(r[0] >= -0.5 && r[1] >= -0.5 && r[0] + r[2] <= w + 0.5 && r[1] + r[3] <= h + 0.5, "{k} at {r:?} fits {w}x{h}");
        }
    }

    #[test]
    fn the_chooser_shows_capacity_and_note_and_adds_two_streams_from_its_rows() {
        let phone = phone_layout();
        let max = crate::multiview::max_panes(phone);
        let probes = vec![Probe::new(false), Probe::new(false)];
        let mut rt = runtime(size(), move |s| {
            s.multiview = Some(Multiview::new_for("s-chooser".into(), phone));
            s.mv_max = max;
            s.mv_seq = 0;
            s.mv_volume = 1.0;
            s.mv_chooser = true;
            s.mv_capacity = Some(Capacity { panes: max, device_max: max,
                limits: vec![Limit { name: "Playlist A".into(), allowed: 2, used: 1 }], note: Some("One playlist stream is free.".into()) });
            s.watching = vec![
                Watching { name: "A".into(), play: Some(Playing { title: "A".into(), subtitle: Some("First".into()), media_key: "movie|u|a".into(), ..Default::default() }), ..Default::default() },
                Watching { name: "B".into(), play: Some(Playing { title: "B".into(), media_key: "movie|u|b".into(), ..Default::default() }), ..Default::default() },
            ];
        });
        assert!(has(&rt, "mv-chooser"));
        assert!(says(&rt, &format!("0 of {max} streams")), "the header counts streams");
        assert!(says(&rt, "One playlist stream is free."), "core's note is shown");
        assert!(says(&rt, "Playlist A 1/2"), "capacity limits are shown");
        let (w, h) = size();
        let panel = rt.presented("mv-chooser-panel").expect("the chooser panel").0;
        assert!(panel[0] >= -0.5 && panel[1] >= -0.5 && panel[0] + panel[2] <= w + 0.5 && panel[1] + panel[3] <= h + 0.5, "the chooser fits {w}x{h}: {panel:?}");
        crate::test_claim_reply(Ok(Claimed { accepted: vec![Accepted { id: "p0".into(), k: "movie|u|a".into(), source: "login".into() }], ..Default::default() }));
        crate::test_backend(Box::new(PaneProbe(probes[0].clone())));
        focus(&mut rt, "mv-chooser-row-0");
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.multiview.as_ref().unwrap().panes.len(), 1);
        assert_eq!(rt.state.play.as_ref().unwrap().item.media_key, "movie|u|a");
        assert!(says(&rt, &format!("1 of {max} streams")));
        crate::test_claim_reply(Ok(Claimed { accepted: vec![Accepted { id: "p1".into(), k: "movie|u|b".into(), source: "login".into() }], ..Default::default() }));
        crate::test_backend(Box::new(PaneProbe(probes[1].clone())));
        focus(&mut rt, "mv-chooser-row-1");
        press(&mut rt, Key::Enter);
        let m = rt.state.multiview.as_ref().unwrap();
        assert_eq!(m.panes.iter().map(|p| p.item.media_key.as_str()).collect::<Vec<_>>(), ["movie|u|a", "movie|u|b"], "both ticked rows are added");
        assert!(says(&rt, &format!("2 of {max} streams")));
    }

    #[test]
    fn a_decoder_failure_shows_its_banner_and_keeps_the_other_pane_playing() {
        let (mut rt, probes) = mv_runtime(&["live|u|a", "live|u|b"], false);
        rt.update(|s, tx| s.alongside_choose(0, tx));
        settle(&mut rt);
        probes[1].unsupported.store(true, Ordering::Relaxed);
        crate::test_claim_reply(Ok(Claimed { accepted: vec![Accepted { id: "p0".into(), k: "live|u|a".into(), source: "login".into() }], ..Default::default() }));
        rt.update(|s, tx| { assert!(s.poll_multiview(1.0, tx)); });
        settle(&mut rt);
        let m = rt.state.multiview.as_ref().expect("the session stays");
        assert_eq!(m.panes.len(), 1);
        assert_eq!(m.panes[0].item.media_key, "live|u|a");
        assert!(has(&rt, "mv-note"), "the note banner is drawn");
        assert!(says(&rt, "This device can't decode 2 streams at once; playing 1"), "the banner says what happened");
    }

    #[test]
    fn a_failed_or_missing_pane_shows_an_error_pane_without_panicking() {
        let probes = vec![Probe::new(false)];
        let p = probes.clone();
        let mut rt = runtime(size(), move |s| {
            panes_into(s, &["movie|u|a"], &p);
            if let Some(m) = &mut s.multiview { m.panes[0].state = PaneState::Failed("This stream won't play.".into()); }
        });
        assert!(has(&rt, "mv-error-0"));
        assert!(says(&rt, "This stream won't play."));
        let probes2 = vec![Probe::new(false)];
        let p2 = probes2.clone();
        let mut rt2 = runtime(size(), move |s| {
            panes_into(s, &["movie|u|a"], &p2);
            if let Some(m) = &mut s.multiview { m.panes.clear(); }
            if let Some(p) = &mut s.play { p.video = None; }
        });
        assert!(has(&rt2, "mv-missing"));
        assert!(says(&rt2, "This stream has no picture."));
    }

    #[test]
    fn hidden_player_controls_still_reach_the_multiview_actions() {
        let (mut rt, _probes) = mv_runtime(&["live|u|a", "live|u|b"], false);
        rt.update(|s, _| {
            if let Some(p) = &mut s.play { p.tv_controls_hidden = true; p.shown_until = 0.0; p.controls_pinned = false; }
        });
        settle(&mut rt);
        assert!(!rt.state.play.as_ref().unwrap().controls_shown(rt.state.clock, false), "controls are hidden");
        for k in ["mv-add", "mv-swap", "mv-layout", "mv-full", "mv-close", "mv-back"] { assert!(has(&rt, k), "{k} is still mounted"); }
        focus(&mut rt, "mv-add");
        press(&mut rt, Key::Enter);
        assert!(rt.state.mv_chooser && has(&rt, "mv-chooser"), "the chooser opens from a hidden-controls state");
    }

    #[test]
    fn watch_alongside_has_a_reachable_button_on_every_layout() {
        let probe = Probe::new(false);
        let p = probe.clone();
        // A narrow computer window drops the direct toolbar button and puts Watch alongside in the More sheet.
        let sz = if on_computer() { (800.0, 900.0) } else { size() };
        let mut rt = runtime(sz, move |s| {
            let item = Playing { title: "Film".into(), media_key: "movie|u|a".into(), ..Default::default() };
            let play = s.make_play(item, vec![], Box::new(PaneProbe(p.clone())), 0.0, false);
            s.play = Some(play);
        });
        assert!(!has(&rt, "player-alongside"), "Watch alongside is not directly on the row");
        assert!(has(&rt, "player-more"), "the More pill is there to open the sheet");
        focus(&mut rt, "player-more");
        press(&mut rt, Key::Enter);
        let sheet_key = if desktop_layout() { "more-alongside" } else { "player-alongside" };
        assert!(has(&rt, sheet_key), "the More sheet has Watch alongside as {sheet_key}");
        focus(&mut rt, sheet_key);
        press(&mut rt, Key::Enter);
        assert!(rt.state.multiview.is_some() && rt.state.mv_chooser && has(&rt, "mv-chooser"), "the sheet row opens the chooser");
    }

    #[test]
    fn watch_alongside_is_in_the_pc_toolbar_and_the_phone_tv_more_sheet() {
        let probe = Probe::new(false);
        let p = probe.clone();
        let mut rt = runtime(size(), move |s| {
            let item = Playing { title: "Film".into(), media_key: "movie|u|a".into(), ..Default::default() };
            let play = s.make_play(item, vec![], Box::new(PaneProbe(p.clone())), 0.0, false);
            s.play = Some(play);
        });
        if desktop_layout() {
            assert!(has(&rt, "player-alongside"), "the computer's toolbar has Watch alongside");
        } else {
            assert!(!has(&rt, "player-alongside"));
            rt.update(|s, _| if let Some(p) = &mut s.play { p.player_more = true; });
            settle(&mut rt);
            assert!(has(&rt, "player-alongside"), "the phone/TV More sheet has Watch alongside");
        }
        focus(&mut rt, "player-alongside");
        press(&mut rt, Key::Enter);
        assert!(rt.state.multiview.is_some() && rt.state.mv_chooser, "it opens the chooser");
        assert!(has(&rt, "mv-chooser"));
    }

    #[test]
    fn full_screen_fills_the_frame_and_back_returns_focus_to_the_same_pane() {
        let (mut rt, _probes) = mv_runtime(&["live|u|a", "live|u|b"], false);
        focus(&mut rt, "mv-choose-1");
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.multiview.as_ref().unwrap().chosen, 1);
        focus(&mut rt, "mv-choose-1");
        focus(&mut rt, "mv-full");
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.multiview.as_ref().unwrap().full, Some(1));
        assert_eq!(focused(&rt), "mv-choose-1", "focus stays on the full-screen pane");
        let (w, h) = size();
        let r = rt.presented("mv-choose-1").expect("the full pane").0;
        assert!(r[0].abs() <= 1.0 && r[1].abs() <= 1.0 && (r[2] - w).abs() <= 1.0 && (r[3] - h).abs() <= 1.0, "full pane at {r:?} in {w}x{h}");
        press(&mut rt, Key::Escape);
        let m = rt.state.multiview.as_ref().unwrap();
        assert_eq!(m.full, None, "Back leaves pane full screen");
        assert_eq!(m.chosen, 1);
        assert_eq!(focused(&rt), "mv-choose-1", "Back returns focus to the same pane");
    }

    #[test]
    fn fractional_bounds_fill_the_frame_for_one_pane_and_split_it_for_two() {
        let (w, h) = (1200.0, 800.0);
        assert_eq!(fractional_bounds(&[[0.0, 0.0, w, h]], w, h), [[0.0, 0.0, 1.0, 1.0]], "a one-pane or full-screen pane fills the frame");
        assert_eq!(fractional_bounds(&[[0.0, 0.0, 600.0, 800.0], [600.0, 0.0, 600.0, 800.0]], w, h),
            [[0.0, 0.0, 0.5, 1.0], [0.5, 0.0, 0.5, 1.0]], "two panes split the frame side by side");
        assert!(fractional_bounds(&[[0.0, 0.0, w, h]], 0.0, h).is_empty(), "no frame yet, no bounds to send");
    }

    #[test]
    fn android_hosts_follow_each_pane_rectangle_through_full_screen_and_leaving() {
        let (mut rt, _probes) = mv_runtime(&["live|u|a", "live|u|b"], true);
        let lanes: Vec<u8> = ["p0", "p1"].iter().map(|id| rt.state.mv_lanes.get(*id).expect("a lane per pane").lane).collect();
        let _ = take_bounds_calls();
        let (w, h) = size();
        rt.update(|s, tx| s.alongside_full(1, tx));
        settle(&mut rt);
        let calls = take_bounds_calls();
        assert_eq!(calls, vec![(lanes[1], Some([0.0, 0.0, 1.0, 1.0]))], "a full-screen pane has its host fill the frame");
        rt.update(|s, tx| s.alongside_back(tx));
        settle(&mut rt);
        let calls = take_bounds_calls();
        let m = rt.state.multiview.as_ref().unwrap();
        let want = fractional_bounds(&m.placed(phone_layout(), w, h), w, h);
        let restored = calls.iter().rev().find(|(lane, _)| *lane == lanes[1]).expect("the restored pane's bounds are sent");
        assert_eq!(restored.1, Some(want[1]), "Back gives the pane its grid rectangle back");
        rt.update(|s, tx| s.alongside_full(1, tx));
        settle(&mut rt);
        let _ = take_bounds_calls();
        rt.update(|s, tx| s.alongside_close(0, tx));
        settle(&mut rt);
        assert!(rt.state.multiview.is_none(), "one pane left is the ordinary single player");
        let calls = take_bounds_calls();
        for lane in &lanes { assert!(calls.contains(&(*lane, None)), "lane {lane} is reset when Multiview ends: {calls:?}"); }
    }

    #[test]
    fn leaving_multiview_for_a_page_resets_android_host_bounds() {
        let (mut rt, _probes) = mv_runtime(&["live|u|a", "live|u|b"], true);
        let lanes: Vec<u8> = ["p0", "p1"].iter().map(|id| rt.state.mv_lanes.get(*id).expect("a lane per pane").lane).collect();
        let _ = take_bounds_calls();
        rt.update(|s, tx| s.alongside_back(tx));
        settle(&mut rt);
        assert!(rt.state.multiview.is_none() && rt.state.play.is_none(), "Back from the grid leaves Multiview for the page, without drawing a single player");
        let calls = take_bounds_calls();
        for lane in &lanes { assert!(calls.contains(&(*lane, None)), "lane {lane} is reset when leaving to a page: {calls:?}"); }
    }

    #[test]
    fn the_chooser_lists_live_games_channels_and_cached_own_files() {
        let phone = phone_layout();
        let max = crate::multiview::max_panes(phone);
        let probe = Probe::new(false);
        let p = probe.clone();
        let mut rt = runtime(size(), move |s| {
            s.multiview = Some(Multiview::new_for("s-live-chooser".into(), phone));
            s.mv_max = max;
            s.mv_seq = 0;
            s.mv_volume = 1.0;
            s.mv_chooser = true;
            s.live.test_multiview_games(&[("Other Game", "u|game")]);
            s.live.test_multiview_channels(&[("Channel One", "GB:one", "u|chan", "Evening News")]);
            s.library = Some(Library {
                owned: vec![ModelCard { key: "own-film".into(), title: "Own Film".into(), owned: true, ..Default::default() }],
                watchlist: vec![ModelCard { key: "show:9".into(), title: "Saved Show".into(), show: true, tmdb: Some(9), ..Default::default() }],
                ..Default::default()
            });
            let card = ModelCard { key: "own-film".into(), title: "Own Film".into(), owned: true, ..Default::default() };
            let page = TitlePage { card: card.clone(), own: vec![Episode { label: "My File".into(), media_key: "own:file1".into(), ..Default::default() }], ..Default::default() };
            s.titles.push_back((0.0, crate::Open { card, page: Some(page), season: 1, downloaded_only: false, guide: vec![], late: false, sources: None, person: None }));
        });
        let rows = choices(&rt.state);
        let key_of = |title: &str| rows.iter().find(|c| c.title.as_str() == title).map(|c| match &c.pick { Pick::Item(p) => p.media_key.clone(), _ => panic!("not an item row") });
        assert_eq!(key_of("Other Game").as_deref(), Some("live|u|game"), "an on-now game comes from the live cache");
        assert_eq!(key_of("Channel One").as_deref(), Some("live|u|chan"), "a cached TV channel comes from the live cache");
        assert_eq!(key_of("Own Film · My File").as_deref(), Some("own:file1"), "a library title's own file is offered without its page open");
        assert!(says(&rt, "Other Game") && says(&rt, "Channel One") && says(&rt, "Own Film · My File"), "the chooser draws all three rows");
        crate::test_claim_reply(Ok(Claimed { accepted: vec![Accepted { id: "p0".into(), k: "live|u|game".into(), source: "login".into() }], ..Default::default() }));
        crate::test_backend(Box::new(PaneProbe(p.clone())));
        focus(&mut rt, "mv-chooser-row-0");
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.play.as_ref().unwrap().item.media_key, "live|u|game", "the game row claims its cached stream key");
    }

    #[test]
    fn the_chooser_does_not_cap_watching_or_free_channel_rows() {
        let mut rt = runtime(size(), move |s| {
            let phone = phone_layout();
            s.multiview = Some(Multiview::new_for("s-long".into(), phone));
            s.watching = (0..30).map(|i| Watching { name: format!("W{i}"), play: Some(Playing { title: format!("W{i}"), media_key: format!("movie|u|{i}"), ..Default::default() }), ..Default::default() }).collect();
            s.free = Some(Free { channels: (0..45).map(|i| FreeChannel { key: format!("live|free|{i}"), name: format!("Free {i}"), what: "Now".into(), ..Default::default() }).collect(), ..Default::default() });
        });
        let rows = choices(&rt.state);
        assert_eq!(rows.len(), 75, "every watching and free entry is listed");
        assert!(rows.iter().any(|c| matches!(&c.pick, Pick::Item(p) if p.media_key == "movie|u|29")), "the 30th watching row is there");
        assert!(rows.iter().any(|c| matches!(&c.pick, Pick::Item(p) if p.media_key == "live|free|44")), "the 45th free channel is there");
    }

    /// Building the chooser's rows reads the library once, not once per page comparison, and builds no channel
    /// index while there are no all-channels rows to look up.
    #[test]
    fn the_chooser_reads_the_library_once_per_frame_and_skips_the_channel_index_without_browse_rows() {
        let mut rt = runtime(size(), move |s| {
            s.library = Some(Library {
                owned: (0..40).map(|i| ModelCard { key: format!("own-{i}"), title: format!("Own {i}"), owned: true, ..Default::default() }).collect(),
                watchlist: (0..40).map(|i| ModelCard { key: format!("saved-{i}"), title: format!("Saved {i}"), show: true, tmdb: Some(i), ..Default::default() }).collect(),
                ..Default::default()
            });
            for i in 0..20 {
                let mine = i % 2 == 0;
                let key = if mine { format!("own-{i}") } else { format!("outside-{i}") };
                let card = ModelCard { key: key.clone(), title: format!("Title {i}"), owned: mine, ..Default::default() };
                let page = TitlePage { card: card.clone(), own: vec![Episode { label: "File".into(), media_key: format!("own:file-{i}"), ..Default::default() }], ..Default::default() };
                s.titles.push_back((0.0, crate::Open { card, page: Some(page), season: 1, downloaded_only: false, guide: vec![], late: false, sources: None, person: None }));
            }
            s.live.test_multiview_channels(&[("Channel One", "GB:one", "u|chan", "Evening News"), ("Channel Two", "GB:two", "u|two", "Now")]);
        });
        let _ = take_library_cards_read();
        let _ = crate::ui::live::take_channel_work();
        let rows = choices(&rt.state);
        assert!(rows.iter().any(|c| c.title == "Channel One") && rows.iter().any(|c| c.title == "Title 0 · File"), "channels and cached pages are still offered");
        assert_eq!(take_library_cards_read(), 80, "each library card is read once, not once per page comparison");
        assert_eq!(crate::ui::live::take_channel_work(), (0, 0), "no browse rows: no channel index built and no stream keys copied");
        let last_mine = rows.iter().rposition(|c| c.title.starts_with("Title ") && matches!(c.title.split(' ').nth(1).and_then(|n| n.parse::<usize>().ok()), Some(n) if n % 2 == 0)).expect("a library page row");
        let first_other = rows.iter().position(|c| c.title.starts_with("Title ") && matches!(c.title.split(' ').nth(1).and_then(|n| n.parse::<usize>().ok()), Some(n) if n % 2 == 1)).expect("a page not in the library");
        assert!(last_mine < first_other, "the library's own pages stay ahead of the others");
        let _ = choices(&rt.state);
        assert_eq!(take_library_cards_read(), 80, "one pass over the library per frame");
    }

    #[test]
    fn play_pause_stays_available_in_multiview() {
        let (mut rt, probes) = mv_runtime(&["live|u|a", "live|u|b"], false);
        settle(&mut rt);
        assert!(has(&rt, "pause"), "a play/pause control is mounted in Multiview");
        let before = rt.state.play.as_ref().unwrap().playing();
        focus(&mut rt, "pause");
        press(&mut rt, Key::Enter);
        settle(&mut rt);
        assert_eq!(rt.state.play.as_ref().unwrap().playing(), !before, "the chosen pane pauses or resumes");
        assert_eq!(probes[0].playing.load(Ordering::Relaxed), !before, "the chosen pane's engine got the command");
    }

    fn holder_chooser_runtime(phone: bool, max: usize) -> Rt {
        runtime(size(), move |s| {
            s.multiview = Some(Multiview::new_for("s-holder".into(), phone));
            s.mv_max = max;
            s.mv_seq = 0;
            s.mv_volume = 1.0;
            s.mv_chooser = true;
            s.mv_capacity = None;
            s.mv_holder = None;
            s.mv_holder_key = None;
            s.mv_holder_item = None;
            s.mv_holder_stopping = false;
            s.mv_pending.clear();
            s.mv_lanes.clear();
            s.mv_book.clear();
            s.mv_bound = None;
            s.mv_take = None;
            s.watching = vec![Watching { name: "Held".into(), play: Some(Playing { title: "Held".into(), subtitle: Some("Film".into()), media_key: "movie|u|a".into(), ..Default::default() }), ..Default::default() }];
        })
    }

    #[test]
    fn a_holder_rejection_keeps_the_in_use_card_and_take_action_in_the_chooser() {
        let phone = phone_layout();
        let max = crate::multiview::max_panes(phone);
        let mut rt = holder_chooser_runtime(phone, max);
        let holder = Holder { device: "d".into(), name: "Living room TV".into(), title: "Film".into(), detail: "Bedroom".into(), can_stop: true, ..Default::default() };
        crate::test_claim_reply(Ok(Claimed { rejected: vec![Rejected { id: "p0".into(), why: "holder".into(), holder: Some(holder.clone()) }], note: Some(holder.words()), ..Default::default() }));
        focus(&mut rt, "mv-chooser-row-0");
        press(&mut rt, Key::Enter);
        settle(&mut rt);
        assert_eq!(rt.state.mv_holder, Some(holder.clone()));
        assert!(has(&rt, "in-use-take") && has(&rt, "in-use-leave"), "the holder card's actions are in the chooser");
        assert!(says(&rt, "Stop it and play here") && says(&rt, "Bedroom"), "the card shows its place and actions");
        assert_eq!(rt.state.multiview.as_ref().unwrap().panes.len(), 0, "the rejected pane never opens");
        let added = Probe::new(false);
        crate::test_login_stop_reply(Ok(serde_json::json!({ "ok": true })));
        crate::test_claim_reply(Ok(Claimed { accepted: vec![Accepted { id: "p1".into(), k: "movie|u|a".into(), source: "login".into() }], ..Default::default() }));
        crate::test_backend(Box::new(PaneProbe(added)));
        focus(&mut rt, "in-use-take");
        press(&mut rt, Key::Enter);
        settle(&mut rt);
        let stopped = crate::test_take_stopped();
        assert_eq!(stopped.len(), 1);
        let body: serde_json::Value = serde_json::from_str(&stopped[0]).unwrap();
        assert_eq!(body["k"], "movie|u|a", "take stops the holder of the refused pane's key");
        assert_eq!(rt.state.mv_holder, None, "taking it clears the holder card");
        assert_eq!(rt.state.multiview.as_ref().unwrap().panes.len(), 1, "the refused pane is added once stopped");
    }

    #[test]
    fn a_holder_rejection_can_be_left_from_the_chooser_card() {
        let phone = phone_layout();
        let max = crate::multiview::max_panes(phone);
        let mut rt = holder_chooser_runtime(phone, max);
        let holder = Holder { device: "d".into(), name: "Living room TV".into(), title: "Film".into(), detail: "Bedroom".into(), can_stop: true, ..Default::default() };
        crate::test_claim_reply(Ok(Claimed { rejected: vec![Rejected { id: "p0".into(), why: "holder".into(), holder: Some(holder.clone()) }], note: Some(holder.words()), ..Default::default() }));
        focus(&mut rt, "mv-chooser-row-0");
        press(&mut rt, Key::Enter);
        settle(&mut rt);
        assert!(has(&rt, "in-use-leave"));
        focus(&mut rt, "in-use-leave");
        press(&mut rt, Key::Enter);
        settle(&mut rt);
        assert!(rt.state.multiview.is_none() && rt.state.play.is_none(), "leaving the card closes this session");
    }

    #[test]
    fn play_pause_stays_in_multiview_when_the_phone_controls_are_hidden() {
        if on_tv() || !phone_layout() { return; }
        let (mut rt, probes) = mv_runtime(&["live|u|a", "live|u|b"], false);
        rt.update(|s, _| {
            if let Some(p) = &mut s.play { p.tv_controls_hidden = true; p.shown_until = 0.0; p.controls_pinned = false; }
        });
        settle(&mut rt);
        assert!(!rt.state.play.as_ref().unwrap().controls_shown(rt.state.clock, false), "the phone controls are hidden");
        assert!(has(&rt, "mv-actions"), "the Multiview bar is drawn");
        assert!(has(&rt, "pause"), "the centre play/pause stays over Multiview while the ordinary controls are hidden");
        let before = rt.state.play.as_ref().unwrap().playing();
        focus(&mut rt, "pause");
        press(&mut rt, Key::Enter);
        settle(&mut rt);
        assert_eq!(rt.state.play.as_ref().unwrap().playing(), !before, "the chosen pane pauses or resumes");
        assert_eq!(probes[0].playing.load(Ordering::Relaxed), !before, "the chosen pane's engine got the command");
    }

    #[test]
    fn the_chooser_offers_remembered_library_own_files_while_playback_polls() {
        let phone = phone_layout();
        let max = crate::multiview::max_panes(phone);
        let probe = Probe::new(false);
        let p = probe.clone();
        let page = TitlePage {
            card: ModelCard { key: "own-film".into(), title: "Own Film".into(), owned: true, ..Default::default() },
            own: vec![Episode { label: "My File".into(), media_key: "own:file1".into(), ..Default::default() }],
            ..Default::default()
        };
        let mut rt = runtime(size(), move |s| {
            crate::ui::live::remember_title_page(&page);
            s.multiview = Some(Multiview::new_for("s-title-chooser".into(), phone));
            s.mv_max = max;
            s.mv_seq = 0;
            s.mv_volume = 1.0;
            s.mv_chooser = true;
            let id = "p0".to_string();
            let item = Playing { title: "Playing".into(), media_key: "live|u|a".into(), ..Default::default() };
            crate::test_backend(Box::new(PaneProbe(p.clone())));
            s.open_claimed_pane(&Proposed::new(id.clone(), item), &Accepted { id, k: "live|u|a".into(), source: "login".into() });
            s.titles.clear();
        });
        assert!(has(&rt, "mv-chooser"));
        rt.update(|s, tx| { let now = s.clock + 0.05; crate::poll(s, now, tx); });
        settle(&mut rt);
        assert!(rt.state.titles.is_empty(), "polling cleared the title-page cache while something played");
        let rows = choices(&rt.state);
        assert!(rows.iter().any(|c| c.title == "Own Film · My File" && matches!(&c.pick, Pick::Item(p) if p.media_key == "own:file1")),
            "the remembered own file is still offered after polling");
        assert!(says(&rt, "Own Film · My File"), "the remembered own-file row is drawn in the chooser");
    }

    #[test]
    fn the_chooser_skips_the_library_scan_when_at_most_one_title_page_needs_ordering() {
        let card = |n: usize| ModelCard { key: format!("page-{n}"), title: format!("Title {n}"), ..Default::default() };
        let page = |n: usize| TitlePage {
            card: card(n),
            own: vec![Episode { label: "File".into(), media_key: format!("own:file-{n}"), ..Default::default() }],
            ..Default::default()
        };
        let mut rt = runtime(size(), move |s| {
            s.library = Some(Library {
                owned: (0..40).map(|i| ModelCard { key: format!("own-{i}"), title: format!("Own {i}"), owned: true, ..Default::default() }).collect(),
                watchlist: (0..40).map(|i| ModelCard { key: format!("saved-{i}"), title: format!("Saved {i}"), show: true, tmdb: Some(i), ..Default::default() }).collect(),
                ..Default::default()
            });
            s.multiview = Some(Multiview::new_for("s-page-cost".into(), phone_layout()));
            s.mv_max = crate::multiview::max_panes(phone_layout());
            s.mv_seq = 0;
            s.mv_volume = 1.0;
            s.mv_chooser = true;
        });
        let _ = take_library_cards_read();
        let _ = choices(&rt.state);
        assert_eq!(take_library_cards_read(), 0, "no cached title pages: nothing to order, so the library is not scanned");
        rt.update(|s, _| {
            let c = card(0);
            s.titles.push_back((0.0, crate::Open { card: c, page: Some(page(0)), season: 1, downloaded_only: false, guide: vec![], late: false, sources: None, person: None }));
        });
        let _ = take_library_cards_read();
        assert!(choices(&rt.state).iter().any(|c| c.title == "Title 0 · File"), "the one cached page is still offered");
        assert_eq!(take_library_cards_read(), 0, "one cached title page needs no ordering, so the library is not scanned");
        rt.update(|s, _| {
            let c = card(1);
            s.titles.push_back((0.0, crate::Open { card: c, page: Some(page(1)), season: 1, downloaded_only: false, guide: vec![], late: false, sources: None, person: None }));
        });
        let _ = take_library_cards_read();
        assert!(choices(&rt.state).iter().any(|c| c.title == "Title 1 · File"), "both cached pages are offered");
        assert_eq!(take_library_cards_read(), 80, "with pages to order, each library card is read once");
    }

    #[test]
    fn remembered_title_rows_are_built_once_not_on_every_chooser_frame() {
        let phone = phone_layout();
        let max = crate::multiview::max_panes(phone);
        let probe = Probe::new(false);
        let p = probe.clone();
        let page = TitlePage {
            card: ModelCard { key: "own-film".into(), title: "Own Film".into(), owned: true, ..Default::default() },
            copies: vec![crate::model::Copy { label: "HD".into(), media_key: "movie|u|1".into(), provider: "A".into(), ..Default::default() }],
            own: vec![Episode { label: "My File".into(), media_key: "own:file1".into(), ..Default::default() }],
            ..Default::default()
        };
        let mut rt = runtime(size(), move |s| {
            crate::ui::live::remember_title_page(&page);
            assert_eq!(crate::ui::live::take_title_rows_built(), 2, "a title page builds its chooser rows once when remembered");
            s.multiview = Some(Multiview::new_for("s-title-cost".into(), phone));
            s.mv_max = max;
            s.mv_seq = 0;
            s.mv_volume = 1.0;
            s.mv_chooser = true;
            let id = "p0".to_string();
            let item = Playing { title: "Playing".into(), media_key: "live|u|a".into(), ..Default::default() };
            crate::test_backend(Box::new(PaneProbe(p.clone())));
            s.open_claimed_pane(&Proposed::new(id.clone(), item), &Accepted { id, k: "live|u|a".into(), source: "login".into() });
            s.titles.clear();
        });
        assert_eq!(crate::ui::live::take_title_rows_built(), 0, "drawing the chooser does not rebuild remembered rows");
        for _ in 0..5 {
            let rows = choices(&rt.state);
            assert!(rows.iter().any(|c| c.title == "Own Film · My File"), "the remembered own file is still offered");
            assert!(rows.iter().any(|c| c.title == "Own Film · HD"), "the remembered copy is still offered");
        }
        assert_eq!(crate::ui::live::take_title_rows_built(), 0, "five chooser frames do not rebuild rows");
        rt.update(|s, tx| { let now = s.clock + 0.05; crate::poll(s, now, tx); });
        settle(&mut rt);
        assert!(rt.state.titles.is_empty(), "polling cleared the title-page cache while something played");
        assert!(choices(&rt.state).iter().any(|c| c.title == "Own Film · My File"));
        assert_eq!(crate::ui::live::take_title_rows_built(), 0, "polling does not rebuild remembered rows either");
        crate::ui::live::forget_title_streams();
    }

    #[test]
    fn the_chooser_offers_an_all_channels_entry_with_its_own_stream_key() {
        let phone = phone_layout();
        let max = crate::multiview::max_panes(phone);
        let mut rt = runtime(size(), move |s| {
            s.multiview = Some(Multiview::new_for("s-all-channels".into(), phone));
            s.mv_max = max;
            s.mv_seq = 0;
            s.mv_volume = 1.0;
            s.mv_chooser = true;
            s.live.test_multiview_browse_keys(&[("gb:other", "Other Channel", &["u|own-key"])]);
        });
        let rows = choices(&rt.state);
        let row = rows.iter().find(|c| c.title == "Other Channel").expect("the all-channels row is offered");
        assert!(matches!(&row.pick, Pick::Item(p) if p.media_key == "live|u|own-key"),
            "the row claims the card's own stream key, without the TV page or a channel page cached");
        assert!(says(&rt, "Other Channel"), "the all-channels row is drawn");
    }

    #[test]
    fn the_in_use_card_take_action_works_after_the_chooser_closes_on_one_pane() {
        let probe = Probe::new(false);
        let inside = vec![probe.clone()];
        let mut rt = runtime(size(), move |s| {
            panes_into(s, &["live|u|a"], &inside);
            s.mv_chooser = true;
            s.watching = vec![Watching { name: "Held".into(),
                play: Some(Playing { title: "Held".into(), subtitle: Some("Film".into()), media_key: "movie|u|b".into(), ..Default::default() }),
                ..Default::default() }];
        });
        let holder = Holder { device: "d".into(), name: "Living room TV".into(), title: "Film".into(), detail: "Bedroom".into(), can_stop: true, ..Default::default() };
        crate::test_claim_reply(Ok(Claimed { rejected: vec![Rejected { id: "p1".into(), why: "holder".into(), holder: Some(holder.clone()) }], note: Some(holder.words()), ..Default::default() }));
        focus(&mut rt, "mv-chooser-row-1");
        press(&mut rt, Key::Enter);
        settle(&mut rt);
        assert_eq!(rt.state.mv_holder, Some(holder.clone()));
        press(&mut rt, Key::Escape);
        settle(&mut rt);
        rt.update(|s, tx| { let now = s.clock + 0.05; crate::poll(s, now, tx); });
        settle(&mut rt);
        assert!(rt.state.multiview.is_some(), "one pane with a holder card stays in Multiview across a poll");
        assert_eq!(rt.state.mv_holder, Some(holder));
        assert!(has(&rt, "mv-holder") && has(&rt, "in-use-take") && has(&rt, "in-use-leave"), "the holder card and its actions stay");
        let added = Probe::new(false);
        crate::test_login_stop_reply(Ok(serde_json::json!({ "ok": true })));
        crate::test_claim_reply(Ok(Claimed { accepted: vec![Accepted { id: "p2".into(), k: "movie|u|b".into(), source: "login".into() }], ..Default::default() }));
        crate::test_backend(Box::new(PaneProbe(added)));
        focus(&mut rt, "in-use-take");
        press(&mut rt, Key::Enter);
        settle(&mut rt);
        let stopped = crate::test_take_stopped();
        assert_eq!(stopped.len(), 1);
        let body: serde_json::Value = serde_json::from_str(&stopped[0]).unwrap();
        assert_eq!(body["k"], "movie|u|b", "take stops the holder of the refused pane's key");
        assert_eq!(rt.state.mv_holder, None, "taking it clears the holder card");
        assert_eq!(rt.state.multiview.as_ref().unwrap().panes.len(), 2, "the refused pane is added once stopped");
    }

    #[test]
    fn the_in_use_card_stays_reachable_over_the_panes_after_the_chooser_closes() {
        let probes = vec![Probe::new(false)];
        let inside = probes.clone();
        let mut rt = runtime(size(), move |s| {
            panes_into(s, &["live|u|a"], &inside);
            s.mv_chooser = true;
            s.watching = vec![Watching { name: "Held".into(), play: Some(Playing { title: "Held".into(), media_key: "movie|u|a".into(), ..Default::default() }), ..Default::default() }];
        });
        let holder = Holder { device: "d".into(), name: "Living room TV".into(), title: "Film".into(), detail: "Bedroom".into(), can_stop: true, ..Default::default() };
        crate::test_claim_reply(Ok(Claimed { rejected: vec![Rejected { id: "p1".into(), why: "holder".into(), holder: Some(holder.clone()) }], note: Some(holder.words()), ..Default::default() }));
        focus(&mut rt, "mv-chooser-row-1");
        press(&mut rt, Key::Enter);
        settle(&mut rt);
        assert_eq!(rt.state.mv_holder, Some(holder));
        assert!(has(&rt, "in-use-take"), "the chooser shows the holder card");
        press(&mut rt, Key::Escape);
        settle(&mut rt);
        assert!(!rt.state.mv_chooser && rt.state.multiview.is_some(), "the session stays after closing the chooser");
        assert!(has(&rt, "mv-holder") && has(&rt, "in-use-take") && has(&rt, "in-use-leave"), "the holder card is still over the panes with both actions");
        focus(&mut rt, "in-use-leave");
        press(&mut rt, Key::Enter);
        settle(&mut rt);
        assert!(rt.state.multiview.is_none() && rt.state.play.is_none(), "leaving closes the session");
    }
}
