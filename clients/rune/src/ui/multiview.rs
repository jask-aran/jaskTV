//! Multiview on the screen: the panes, their focus ring and action bar, the note banner, and the chooser that adds
//! and removes streams. The pane rectangles come from `crate::multiview::Multiview::placed`, so Rune's quads and
//! Android's hosts use the same bounds. Every action is a focus stop on the computer, phone and TV.

use super::*;
use crate::multiview::{Arrangement, PaneState};
use crate::Playing;
use rune::{ScrollSpec, SurfaceFit};
use std::cell::Cell;

thread_local! { static FOCUSED_PANE: Cell<usize> = const { Cell::new(0) }; }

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
    if m.panes.is_empty() {
        let words = if p.video.is_none() { "This stream has no picture." } else { "No streams in this session." };
        return root.child(el().key("mv-missing").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center()
            .child(label(words, 15.0, 500.0, white(0.88)).wrap().align(Align::Center).max_w(480.0)));
    }
    let rects = m.placed(phone, w, h);
    let full = m.full.filter(|i| *i < m.panes.len());
    let mut order: Vec<usize> = (0..m.panes.len()).filter(|i| Some(*i) != full).collect();
    order.extend(full);
    for i in order {
        let pane = &m.panes[i];
        let [x, y, rw, rh] = rects.get(i).copied().unwrap_or([0.0, 0.0, w, h]);
        let chosen = i == m.chosen;
        let failed_now = pane.video.failed();
        let fail = match &pane.state {
            PaneState::Failed(why) => Some(if why.is_empty() { "This stream won't play.".to_string() } else { why.clone() }),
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
    root.child(bar)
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

/// What the chooser can toggle: this session's panes, then saved titles, free channels and what a title page has.
/// Nothing starts or asks anyone here; each row only calls the claim that `alongside_add` or `alongside_close` sends.
fn choices(s: &State) -> Vec<Choice> {
    let mut out = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    if let Some(m) = &s.multiview {
        for pane in &m.panes {
            seen.push(pane.item.media_key.clone());
            out.push(Choice {
                pick: Pick::Pane(pane.id.clone()), title: pane.item.title.clone(),
                detail: pane.item.subtitle.clone().unwrap_or_else(|| "In this session".into()), selected: true,
            });
        }
    }
    for p in &s.mv_pending {
        if seen.contains(&p.item.media_key) { continue; }
        seen.push(p.item.media_key.clone());
        out.push(Choice { pick: Pick::Pending, title: p.item.title.clone(), detail: "Adding…".into(), selected: true });
    }
    for w in &s.watching {
        let Some(play) = &w.play else { continue };
        if play.media_key.is_empty() || seen.contains(&play.media_key) { continue; }
        seen.push(play.media_key.clone());
        let title = if play.title.is_empty() { w.name.clone() } else { play.title.clone() };
        let detail = play.subtitle.clone().or_else(|| w.detail.clone()).unwrap_or_default();
        out.push(Choice { pick: Pick::Item(play.clone()), title, detail, selected: false });
        if out.len() >= 24 { break; }
    }
    if let Some(f) = &s.free {
        for c in &f.channels {
            if !c.key.starts_with("live|") || seen.contains(&c.key) { continue; }
            seen.push(c.key.clone());
            let detail = s.free_now.now.get(&c.key).cloned().filter(|t| !t.is_empty()).unwrap_or_else(|| c.what.clone());
            let play = Playing { title: c.name.clone(), subtitle: Some(detail.clone()).filter(|t| !t.is_empty()), media_key: c.key.clone(), ..Default::default() };
            out.push(Choice { pick: Pick::Item(play), title: c.name.clone(), detail, selected: false });
            if out.len() >= 40 { break; }
        }
    }
    if let Some(page) = s.open.last().and_then(|o| o.page.as_ref()) {
        for copy in &page.copies {
            if copy.media_key.is_empty() || seen.contains(&copy.media_key) { continue; }
            seen.push(copy.media_key.clone());
            let detail = if copy.version.is_empty() { copy.provider.clone() } else { copy.version.clone() };
            let play = Playing { title: page.card.title.clone(), subtitle: Some(copy.label.clone()).filter(|t| !t.is_empty()), media_key: copy.media_key.clone(), ..Default::default() };
            out.push(Choice { pick: Pick::Item(play), title: format!("{} · {}", page.card.title, copy.label), detail, selected: false });
        }
        for ep in &page.own {
            if ep.media_key.is_empty() || seen.contains(&ep.media_key) { continue; }
            seen.push(ep.media_key.clone());
            let play = Playing { title: page.card.title.clone(), subtitle: Some(ep.label.clone()), media_key: ep.media_key.clone(), ..Default::default() };
            out.push(Choice { pick: Pick::Item(play), title: format!("{} · {}", page.card.title, ep.label), detail: ep.name.clone().unwrap_or_default(), selected: false });
        }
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
    let note = s.multiview.as_ref().and_then(|m| m.note.clone())
        .or_else(|| s.mv_capacity.as_ref().and_then(|c| c.note.clone()))
        .or_else(|| s.mv_holder.as_ref().map(|h| h.words()));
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
        if i == 0 { r = r.autofocus(); }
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
    use crate::multiview::{Accepted, Capacity, Claimed, Limit, Multiview, Proposed};
    use rune::{Key, KeyEvent, NativeSurface};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    type Rt = rune::Runtime<State>;

    struct Probe {
        surface: NativeSurface,
        overlay: bool,
        unsupported: AtomicBool,
        playing: AtomicBool,
        log: Mutex<Vec<String>>,
    }

    impl Probe {
        fn new(overlay: bool) -> Arc<Probe> {
            Arc::new(Probe { surface: NativeSurface::new(), overlay, unsupported: AtomicBool::new(false),
                playing: AtomicBool::new(false), log: Mutex::new(Vec::new()) })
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
        fn time(&self) -> f64 { 0.0 }
        fn duration(&self) -> f64 { 0.0 }
        fn speed(&self) -> f64 { 1.0 }
        fn set_playing(&self, play: bool) { self.0.playing.store(play, Ordering::Relaxed); self.0.log.lock().unwrap().push(format!("playing:{play}")); }
        fn seek(&self, _: f64) {}
        fn set_speed(&self, _: f64) {}
        fn set_volume(&self, volume: f32) { self.0.log.lock().unwrap().push(format!("volume:{volume}")); }
        fn tracks(&self) -> Arc<[backend::Track]> { Arc::from(Vec::<backend::Track>::new()) }
        fn audio_track(&self) -> i32 { -1 }
        fn select_audio(&self, _: i32) {}
        fn subtitle_track(&self) -> i32 { -1 }
        fn select_subtitle(&self, _: i32) {}
        fn subtitles(&self, _: f64) -> crate::subs::Subtitles { Default::default() }
        fn set_subtitles(&self, _: crate::subs::How) {}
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
        s.mv_seq = 0;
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
        let mut rt = runtime(size(), move |s| {
            let item = Playing { title: "Film".into(), media_key: "movie|u|a".into(), ..Default::default() };
            let play = s.make_play(item, vec![], Box::new(PaneProbe(p.clone())), 0.0, false);
            s.play = Some(play);
        });
        if desktop_layout() && has(&rt, "player-alongside") {
            assert!(has(&rt, "player-alongside"), "the computer's toolbar has Watch alongside");
            return;
        }
        assert!(has(&rt, "player-more"), "the More pill is there to open the sheet");
        focus(&mut rt, "player-more");
        press(&mut rt, Key::Enter);
        assert!(has(&rt, "player-alongside"), "the More sheet has Watch alongside");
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
}
