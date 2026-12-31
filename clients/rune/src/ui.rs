//! The screens. Sizes and colours follow the Compose desktop app (desktop/…/DesktopChrome.kt, JaskDesktop.kt and the
//! shared SharedMediaHome.kt), so the two read the same side by side.

pub(crate) mod live;
pub(crate) mod settings;
mod small;
mod addons;
mod find_subs;
mod subs;
pub(crate) mod manage;
pub(crate) mod shortcuts;
#[cfg(test)]
mod parity;
#[cfg(test)]
mod a11y_tests;
#[cfg(test)]
mod i18n_tests;
pub(crate) mod anime;
pub(crate) mod setup;
pub(crate) mod import;
mod sign_in;
mod syncing;
pub(crate) mod downloads;
pub(crate) mod recordings;
mod free;
pub(crate) mod tv_metrics;
mod tv;
mod discovery;
pub(crate) mod rooms;
#[cfg(engine)]
pub(crate) mod multiview;

use rune::{
    col, el, icon, row, text, text_input, Align, Color, Cursor, Cx, El,
    ElementShader, GrowthSpec, ImageFilter, Phase, PixelsWrap, ScrollSpec, ShaderSpec, Side, SurfaceFit, TextStyle, Tx,
};
use std::borrow::Cow;

use crate::components::{
    carousel, carousel_at, carousel_at_keys, carousel_keys, carousel_keys_virtual, frost, frost_mark, held_strip, glass,
    glass_circle, glass_circle_in_page, glass_flat, glass_live, glass_live_art, glass_live_available,
    glass_menu, glass_sheet, grid, grid_columns, grid_row, hero_wash_with,
    carousel_round, shelf_goes_round, shelf_virtual_eligible, GLASS, GLASS_REDUCED_TRANSPARENCY,
};
use crate::haptics::{self, Feel, Feels};
use crate::icons;
use crate::in_use::On;
use crate::ProfileEdit;
use crate::model::Copy as MovieCopy;
use crate::model::*;
use crate::net;
use crate::PlayerMenu;
use crate::{Dest, PersonalCollection, Play, State};
#[cfg(engine)]
use crate::{StreamStats, TorrentStats};
pub(crate) use downloads::{download_frac, download_status_text};

/// Compose-style TV focus ring geometry at native scale (960x540pt, density 2): controls get a
/// `TV_FOCUS_RING_W` white ring `TV_FOCUS_RING_GAP` outside their box (extent 3.5pt, inside the
/// 5pt player gap and the 7pt segmented/keyboard gaps); card art gets a flush inner white band
/// plus an adjacent inner dark line, drawn on the art itself so it can never clip at a shelf
/// edge. Both are Rune focus rings: paint-only, keyboard-only, and rebuilt never — focus moves
/// repaint without a view rebuild, so the virtualized shelves keep their mounted windows.
pub(crate) const TV_FOCUS_RING_W: f32 = 2.5;
pub(crate) const TV_FOCUS_RING_GAP: f32 = 1.0;
/// Vertical padding a TV scroll row must reserve so an outside focus ring clears the
/// scroll viewport's clip edge: the ring extent (3.5pt) plus 1pt of slack, top and
/// bottom. Without it the viewport (exactly as tall as its chips) clips the ring's
/// top and bottom segments, leaving only the left and right bars painted.
pub(crate) const TV_RING_ROW_PY: f32 = TV_FOCUS_RING_GAP + TV_FOCUS_RING_W + 1.0;
/// Shared pill radius of the TV chips and the filter toggles beside them (STYLE: the
/// 41pt chip height is near-pill, so 20pt keeps the focused wash/ring concentric).
pub(crate) const TV_CHIP_RADIUS: f32 = 20.0;
pub(crate) const TV_CARD_RING_W: f32 = 3.0;
pub(crate) const TV_CARD_RING_DARK_W: f32 = 1.0;
/// Ring offset that puts a card ring's outer edge flush with the art box edge (inside it).
fn tv_card_ring_offset() -> f32 { -TV_CARD_RING_W }
/// Ring offset for the dark line just inside the white card band (its outer edge meets the
/// white band's inner edge: offset + width == `tv_card_ring_offset()`).
fn tv_card_dark_ring_offset() -> f32 { -(TV_CARD_RING_W + TV_CARD_RING_DARK_W) }

/// The least a finger is given to press, on a phone.
pub(crate) const TOUCH: f32 = 44.0;

/// Window size threshold below which the player's controls stay hidden (picture in picture).
const PLAYER_CONTROLS_MIN_W: f32 = 400.0;
const PLAYER_CONTROLS_MIN_H: f32 = 300.0;

fn player_controls_fit(w: f32, h: f32) -> bool {
    w >= PLAYER_CONTROLS_MIN_W || h >= PLAYER_CONTROLS_MIN_H
}

/// Last view's [`player_controls_fit`], read by `Play::controls_shown` (lib.rs).
/// How wide the window was at the last build, in points: what a page's hero will be asked for at.
static WINDOW_WIDTH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub(crate) fn window_width() -> f32 { f32::from_bits(WINDOW_WIDTH.load(std::sync::atomic::Ordering::Relaxed)) }

static PLAYER_WINDOW_FITS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

pub(crate) fn player_window_fits() -> bool {
    PLAYER_WINDOW_FITS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Set the process-wide Glass material from the saved/applied preference. Kept in one helper so
/// every path (startup, Settings change, account sync) clamps and publishes it together.
pub(crate) fn set_glass(setting: u8) {
    GLASS.store(setting.min(2), std::sync::atomic::Ordering::Relaxed);
}

/// Controls a keyboard or remote can reach: `tv` makes a control a focus stop (activatable by
/// Return/Space), `tv_scope` lets the arrow keys move focus to the nearest stop inside it, and
/// `tv_first` marks the cold-entry stop. These are unconditional now, not Android-only: Rune's
/// spatial engine (directional focus, auto-reveal, modal traps) runs on every platform, and mouse
/// hover/click are unaffected (the ring is keyboard-only). `on_tv()` still drives layout choices.
pub(crate) trait Tv {
    fn on_shown(self, f: impl Fn(&mut State, bool, &mut Tx) + 'static) -> Self;
    fn tv(self) -> Self;
    fn tv_inner_ring(self) -> Self;
    fn tv_scope(self) -> Self;
    fn tv_first(self) -> Self;
    fn tv_follow(self, card: &std::rc::Rc<Card>, line: Option<&str>, me: &str) -> Self;
    fn tv_context(self, card: &std::rc::Rc<Card>, watching: Option<&Watching>, me: &str) -> Self;
    fn row_entry(self, keys: Vec<String>, carousel: Option<String>, line: Option<String>) -> Self;
    fn tv_pointer_context(self, card: &std::rc::Rc<Card>, watching: Option<&Watching>, me: &str) -> Self;
}
impl Tv for El {
    /// `on_visible` for work the page itself does not show: asking for artwork or details, or a flag `poll`
    /// reads. Rune takes any other `on_visible` as a state change and reruns the whole view for it, which while
    /// scrolling is one full page rebuild per card that comes on screen (about 12 ms on a Galaxy S25). What the
    /// handler asks for redraws the page itself when it arrives. A handler that changes something `view` reads
    /// must use `on_visible`.
    fn on_shown(self, f: impl Fn(&mut State, bool, &mut Tx) + 'static) -> El {
        self.on_visible(move |s: &mut State, visible, tx: &mut Tx| {
            f(s, visible, tx);
            // `poll` schedules artwork retries and starts the waves; a poll alone rebuilds nothing.
            tx.wake_after(std::time::Duration::from_millis(16));
            // On the web an asked-for image is there at once, with no arrival to redraw the page.
            if !cfg!(target_arch = "wasm32") { tx.live_only(); }
        })
    }
    /// The backdrop and details that follow the pointer over a card follow the keyboard's focus too.
    /// In a row of cards (`line`), focus also brings the row up to a fixed line just under the bar, as the Compose
    /// app (and Netflix) does, so moving down the page always shows the focused row in the same place.
    /// Each row remembers its card (`me`): coming back to a row from another one lands on the card last used there,
    /// not on whichever card sits under the one left, as the Compose app's rows do.
    fn tv_follow(self, card: &std::rc::Rc<Card>, line: Option<&str>, me: &str) -> El {
        let follow = hover(card);
        let line = line.map(str::to_string);
        let me = me.to_string();
        // `view` reads `card_grow_focus` for nothing on TV (the hero's rings follow focus by
        // themselves and its wash is `hero_lit`), so a TV focus gain/loss must not rebuild the
        // page. The same holds on phones but for the hero's overlay; desktop's growth pad rebuilds.
        let hero = me.starts_with("hero-");
        self.on_focus_change(move |s: &mut State, on: bool, tx: &mut Tx| {
            follow(s, on, tx);
            // Grow the whole card and reserve slot room for it while it has keyboard focus.
            if on {
                s.card_grow_focus = Some(me.clone());
            } else if s.card_grow_focus.as_deref() == Some(me.as_str()) {
                s.card_grow_focus = None;
            }
            if hero && !me.ends_with(|c: char| !c.is_ascii_digit()) { s.hero_lit.set(if on { 1.0 } else { 0.0 }); }
            let live_only = still_slots() && (!hero || on_tv());
            let Some(l) = &line else {
                // A hero gain is an excursion out of the shelves (Up from a card
                // to the hero/nav, or Down from nav onto the hero): clearing
                // `last_card_row` makes the next lined landing count as an entry
                // from elsewhere, so it restores that row's remembered card
                // instead of wherever the geometric landing fell (R3-14:
                // wide-2 → Up → nav → Down hero → Down must land wide-2 again,
                // not the geometric wide-1). Focus *loss* alone does not clear:
                // heading-pill excursions are handled by `row_entry`'s skip flag.
                if on && hero {
                    s.last_card_row = None;
                    // Any hero focus ends a pending shelf-entry excursion: consume
                    // any keyed skip too (matching or stale) so a superseded explicit
                    // jump/restore cannot suppress the next shelf's remembered return.
                    s.skip_row_memory_once = None;
                }
                if live_only { tx.live_only(); }
                return;
            };
            if !on {
                // Keep `last_card_row` until a card in another row lands (or a hero
                // gain above clears it); merely losing focus must not make a
                // same-row continuation look like a fresh entry. (Reading the
                // successor focus path here proved unreliable during fast
                // horizontal moves and suppressed reveal; explicit nav jumps
                // clear the marker in lib.rs instead.)
                if live_only { tx.live_only(); }
                return;
            }
            let skip_memory = consume_skip_memory(&mut s.skip_row_memory_once, &me);
            let from_other_row = row_entry_redirect(skip_memory, s.last_card_row.as_deref(), l, tx.focus_visible());
            if from_other_row {
                if let Some(remembered) = s.row_focus.get(l).filter(|k| **k != me).cloned() {
                    // The remembered card can sit outside a virtualized shelf's mounted
                    // horizontal window: reveal it in the page scope first — that
                    // scrolls the page and the shelf's own strip as needed and mounts
                    // the card — then land on it. The deferred `focus_when_shown_in`
                    // waits through commits until the stop actually shows (an
                    // immediate `focus_in` searched only mounteds at handler time,
                    // before the reveal's mount landed, and silently missed).
                    // Reveal selector: the bare key here (not `discovery_reveal_key`'s
                    // row path) — focus just landed in this row, so its vertical row
                    // is already mounted and only the horizontal column (when present)
                    // can be missing; a remembered
                    // *episode* stop additionally reveals by its poster item key
                    // (`episode_poster_reveal_key`), since the episode stop is a
                    // descendant of that virtual item. If the pending ask is superseded
                    // (next key/pointer), focus simply stays on the card just landed on.
                    // TV always reveals (preserving existing behaviour including rotating
                    // rails); phone does so only while its vertical Discovery list is
                    // active. Pointer landings never reach here (`focus_visible` gate in
                    // `row_entry_redirect`): the clicked card is adopted below as the
                    // row's remembered card, as on the rotating rail.
                    if reveal_remembered_card(on_tv(), phone_layout(), rotation_carousels_on(s), phone_vertical_discovery_active(s)) {
                        tx.glide_into_view_in("page", episode_poster_reveal_key(&remembered));
                    }
                    // Eager shelves keep their col keyed `line` as the ancestor scope. The
                    // TV/phone vertical Discovery list replaces each row root's key with
                    // `"{line}-row"`, dropping the shelf's own `line` key, so scope to the
                    // row key there or the deferred focus can never match an ancestor.
                    let page = match s.dest {
                        Dest::Shows => Some(1usize),
                        Dest::Movies => Some(0usize),
                        Dest::Home if crate::stage_static_client() => Some(0usize),
                        _ => None,
                    };
                    let scope = remembered_focus_scope(
                        l,
                        page,
                        page.and_then(|i| s.homes.get(i)).and_then(Option::as_ref),
                        on_tv(),
                        phone_layout(),
                        rotation_carousels_on(s),
                    );
                    tx.focus_when_shown_in(scope, remembered, true);
                    // Nothing `view` reads changed. A card that isn't mounted yet still gets its commit: Rune
                    // runs one for a focus ask it can't settle on the page as it is.
                    if live_only { tx.live_only(); }
                    return;
                }
            }
            if s.last_card_row.as_deref() != Some(l.as_str()) { s.last_card_row = Some(l.clone()); }
            s.row_focus.insert(l.clone(), me.clone());
            // No unconditional scroll_key_to pinning: Rune's focus reveal already scrolls the
            // focused card into view minimally, and pinning the row on every focus gain made an
            // Up at the top of a page jump the viewport down to satisfy the pin.
            // A plain landing on TV changes nothing `view` reads, so skip the rebuild and
            // let Rune's paint-only growth + focus-reveal glide carry the move.
            if live_only { tx.live_only(); }
        })
    }
    /// A TV/keyboard focus stop. On TV it shows the explicit Compose-style white ring (plus the
    /// soft wash, which callers may still override per selected/enabled state); off TV it keeps
    /// the old wash-only treatment with no ring. The TV ring is `focus_ring_always`: modal
    /// initial focus inherits the current input modality, so a sheet opened by pointer (or
    /// autofocused dialog on a pointer-capable TV-layout surface) would otherwise hold focus
    /// invisibly — the ring shows in every modality on TV. Surfaces with their own focus
    /// treatment opt out explicitly: cards draw the ring on their art (see `media_card`;
    /// a later `no_focus_ring()` still suppresses, builders are order-independent), the TV
    /// nav tabs use the solid focused pill, player sliders grow their handle, and scrollable
    /// text stops show the caret.
    fn tv(self) -> El {
        let e = self.focusable(true).press_on_return().focus_fill(white(0.16));
        if on_tv() { e.focus_ring(TV_FOCUS_RING_W, TV_FOCUS_RING_GAP, Color::WHITE).focus_ring_always() } else { e.no_focus_ring() }
    }
    /// The same white ring flush *inside* the box, for controls whose box is flush with their
    /// panel's edges (player speed/tracks menus), where an outside ring would spill past the
    /// panel. Ring-only: call after `tv()` (or any focus-fill styling); off TV it restores the
    /// wash-only treatment. Always-visible on TV, like `tv()`'s ring.
    fn tv_inner_ring(self) -> El {
        if on_tv() { self.focus_ring(TV_FOCUS_RING_W, -TV_FOCUS_RING_W, Color::WHITE).focus_ring_always() } else { self.no_focus_ring() }
    }
    fn tv_first(self) -> El { self.tv().autofocus() }
    fn tv_scope(self) -> El { self.directional_focus() }
    /// Attaches the TV context menu target while this control has focus, without replacing the
    /// row-follow handler.
    fn tv_context(self, card: &std::rc::Rc<Card>, watching: Option<&Watching>, me: &str) -> El {
        let card = card.clone();
        let watching = watching.cloned();
        let me = me.to_string();
        self.chain_on_focus_change(move |s: &mut State, on, tx| {
            if on { s.set_card_context(&me, &card, watching.as_ref()); }
            // `tv_focus_ctx` is read at menu-open/event time, never by `view`, so on TV
            // this chained step (a phone's hero excepted, as in `tv_follow`) needs no rebuild.
            if still_slots() && (on_tv() || !me.starts_with("hero-")) { tx.live_only(); }
        })
    }
    /// Mouse/touch long-press (hold ~550 ms) or right-click on a card opens the same context menu
    /// as holding OK on TV, on every layout (desktop right-click is immediate). While the pointer
    /// is down the card's hold ring tracks the press progress (`tv_hold_ring`, drawn in `browse`).
    /// Pointer long-press suppresses the normal card press, as Rune does.
    fn tv_pointer_context(self, card: &std::rc::Rc<Card>, watching: Option<&Watching>, me: &str) -> El {
        // One Rc share: this is built per card per rebuild.
        let shared = std::rc::Rc::new((card.clone(), watching.cloned()));
        held_menu(self, me, move |s, me| s.set_card_context(me, &shared.0, shared.1.as_ref()))
    }
    /// Down from a shelf heading / View all enters the shelf at the card it currently sits on:
    /// a rotating carousel keeps its remembered active card (already at the fixed slot, so the
    /// rail does not jump), a non-rotating shelf keeps the card last used in its row. The
    /// carousel_active map is never reset here. `skip_row_memory_once` bypasses tv_follow's
    /// own row-memory redirect for this explicit entry, so focus lands exactly on `target`.
    fn row_entry(self, keys: Vec<String>, carousel: Option<String>, line: Option<String>) -> El {
        self.on_key(move |s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
            if !on_tv() || ev.key != rune::Key::Down || ev.mods.ctrl || ev.mods.cmd || ev.mods.alt || ev.mods.shift { return false; }
            if keys.is_empty() { return false; }
            let target = row_entry_target(s, &keys, carousel.as_deref(), line.as_deref());
            s.skip_row_memory_once = Some(target.clone());
            // A virtualized shelf (horizontal `virtual_cols`, or a Discovery shelf inside
            // the vertical `virtual_rows`) may not have `target` mounted yet: reveal it
            // in the page scope first (mounting the row/strip window that contains it,
            // the same glue the Discovery end cards use), then wait for focus on it.
            // The bare key works for both virtual kinds from here: this heading only
            // exists inside its (mounted) row, and the bare key is what the row's
            // `virtual_cols` item keys match — except an episode target, whose
            // reveal must name its poster item (`episode_poster_reveal_key`) while
            // focus (`focus_when_shown` below) still names the episode stop. On an
            // eager shelf this is the reveal focus would do anyway, a no-op here
            // because the heading's own row is already on screen.
            tx.glide_into_view_in("page", episode_poster_reveal_key(&target));
            tx.focus_when_shown(target, true);
            true
        })
    }
}

/// Holding `e` (its key is `me`) with a mouse or a finger, or a right click, opens the menu that holding OK or Menu opens on a
/// TV: `offer` says what is in it. While the pointer is down the hold ring follows it, and the press itself doesn't run.
fn held_menu(e: El, me: &str, offer: impl Fn(&mut State, &str) + 'static) -> El {
    let me: std::rc::Rc<str> = me.into();
    let open = std::rc::Rc::new({
        let me = me.clone();
        move |s: &mut State, x: f32, y: f32, tx: &mut Tx| {
            s.clear_pointer_hold();
            // Focused first (no ring for a pointer), so closing the menu comes back here though it wasn't focused before.
            tx.focus_when_shown(me.to_string(), false);
            offer(s, &me);
            s.open_context_menu_at(x, y);
            s.play_nav_sound(0);
            tx.instant();
        }
    });
    let mouse = open.clone();
    e.long_press_delay(std::time::Duration::from_millis(550))
        .on_pressing_change(move |s: &mut State, pressing: bool, tx: &mut Tx| s.pointer_hold(&me, pressing, tx))
        .on_long_press(move |s: &mut State, at: rune::PointerEvent, tx: &mut Tx| {
            open(s, at.window_x, at.window_y, tx);
            if at.touch() && s.tv_context.is_some() { haptics::say(Feel::Hold); }
        })
        .on_secondary_press(move |s: &mut State, at: rune::PointerPress, tx: &mut Tx| mouse(s, at.x, at.y, tx))
}

/// The reveal selector for a Continue card's episode stop: `"{wk}-episode"` is a
/// descendant of the virtual item keyed `"{wk}-poster"` (the pair form's poster
/// media card, and the only key the shelf key list / `virtual_cols` item keys
/// name), so a bare episode key matches no virtual item and reveals nothing.
/// Reveal by the poster form to mount the item, then focus the episode stop
/// itself once shown. Non-episode keys return unchanged, so eager/desktop
/// shelves (every card mounted, episode stop findable directly) keep working —
/// revealing the poster stop there scrolls to the same slot. Shared with lib.rs
/// `back()` focus restoration and the top-bar Down handler in `ui/tv.rs`, whose
/// callers must apply the same mapping to their reveal (focus stays bare).
pub(crate) fn episode_poster_reveal_key(key: &str) -> String {
    match key.strip_suffix("-episode") {
        Some(stem) if !stem.is_empty() => format!("{stem}-poster"),
        _ => key.to_string(),
    }
}

/// Whether the newly focused element's path is still inside the lined shelf
/// `line` (a sibling card or descendant stop of the same row). Path segments
/// keep keys verbatim unless they contain `/`, `#` or `%`; shelf line keys
/// are plain (`line-0-diag-wide`), so an exact segment match is sufficient.
/// `None` (blur or a programmatic focus with no resolved path yet) counts as
/// leaving the row. Pure so the loss transition is testable without a runtime.
fn focused_path_in_line(path: Option<&str>, line: &str) -> bool {
    path.is_some_and(|p| p.split('/').any(|seg| seg == line))
}

/// Whether a lined focus landing should redirect to its row's remembered card:
/// any keyboard entry to this row from elsewhere — another row, or no previous
/// row at all (cold entry, a route boundary, or a hero excursion that cleared
/// `last_card_row`) — unless the landing is an explicit entry that already
/// resolved its target (`skip_row_memory_once`, set by `row_entry`, top-bar
/// Down, end-card jumps). Same-row sequential moves (`last == line`) never
/// redirect. Pointer landings never redirect either (`focus_visible` false):
/// a clicked card is adopted as the row's remembered card, exactly as the
/// rotating rail treats pointer focus (`components.rs`) — otherwise a mouse
/// click after a hero excursion would have its clicked card hijacked to the
/// remembered one. The redirect itself still requires a remembered stop
/// different from the landing card, so a cold first landing with no history
/// is a no-op. Pure so the entry contract is testable without a `State`.
fn row_entry_redirect(skip_memory: bool, last_card_row: Option<&str>, line: &str, focus_visible: bool) -> bool {
    !skip_memory && focus_visible && last_card_row != Some(line)
}

/// Consume the keyed one-shot explicit-entry skip on a lined card gain. The
/// skip only applies when the landing key is the exact key the explicit entry
/// targeted; any gain consumes it, so a stale skip (e.g. the target never
/// mounted or focus went elsewhere) cannot suppress a later shelf's remembered
/// return. Pure so the one-shot contract is testable without a runtime.
fn consume_skip_memory(skip: &mut Option<String>, focused: &str) -> bool {
    skip.take().is_some_and(|k| k == focused)
}

/// The mounted ancestor key scoping a remembered-card focus request for lined shelf
/// `line`. Eager shelves keep their shelf column keyed `line` in the path (so duplicate
/// local keys stay scoped to their row); the TV/phone vertical Discovery `virtual_rows`
/// list replaces each row root's key with `"{line}-row"`, dropping the shelf's own `line`
/// key. `page`/`home` identify the Discovery home being rendered; `tv`/`phone`/`rotating`
/// mirror `home_page`'s `vertical_discovery` gate, and `server-recent` stays eager in Your
/// Content. Pure so the gate is testable without a `State`.
fn remembered_focus_scope(
    line: &str,
    page: Option<usize>,
    home: Option<&Home>,
    tv: bool,
    phone: bool,
    rotating: bool,
) -> String {
    let vertical_row = page.zip(home).is_some_and(|(page, home)| {
        (tv || phone)
            && !rotating
            && vertical_discovery_home(home)
            && home.shelves.iter().enumerate().any(|(i, shelf)| {
                shelf.id != "server-recent" && format!("line-{page}-{}", shelf.id) == line
            })
    });
    if vertical_row { format!("{line}-row") } else { line.to_string() }
}

/// Whether the remembered-card reveal in `tv_follow` runs on this platform/state.
/// TV always keeps its existing reveal (even with the rotating rail); phone only while
/// its vertical Discovery virtualization is active (horizontal phone virtualization is
/// disabled because non-TV slots have dynamic per-card growth padding). Pure so the
/// gating is testable without a runtime or `State`.
fn reveal_remembered_card(tv: bool, phone: bool, rotating: bool, vertical_discovery: bool) -> bool {
    tv || (phone && !rotating && vertical_discovery)
}

/// Whether `s`'s current home is using the vertical Discovery shelf list (the
/// virtualization that applies on phones). Mirrors the page/order selection in
/// `discovery_reveal_key`.
fn phone_vertical_discovery_active(s: &State) -> bool {
    if !phone_layout() || rotation_carousels_on(s) { return false; }
    let first = s.dest.home_index().or(if crate::stage_static_client() { Some(0) } else { None });
    first.and_then(|i| s.homes.get(i)).and_then(Option::as_ref).is_some_and(vertical_discovery_home)
}

/// Whether a remembered row-focus key (`row_focus[line]`, which may be an
/// episode stop) can land from a shelf entry whose `keys` name poster stops
/// only: the remembered key itself when listed, or its poster form when listed
/// (the episode stop then focuses inside that virtual item once revealed).
/// Pure so the entry contract is testable without a `State`.
fn remembered_focus_key<'a>(remembered: &'a str, keys: &[String]) -> Option<&'a str> {
    if keys.iter().any(|k| k == remembered) { return Some(remembered); }
    let poster = episode_poster_reveal_key(remembered);
    keys.iter().any(|k| k == &poster).then_some(remembered)
}

#[cfg(test)]
mod episode_reveal_tests {
    use super::{consume_skip_memory, episode_poster_reveal_key, focused_path_in_line, remembered_focus_key, row_entry_redirect};

    #[test]
    fn episode_reveal_maps_to_poster_item_key() {
        assert_eq!(episode_poster_reveal_key("watching-abc-episode"), "watching-abc-poster");
        assert_eq!(episode_poster_reveal_key("watching-abc-poster"), "watching-abc-poster");
        assert_eq!(episode_poster_reveal_key("trending-3"), "trending-3");
        assert_eq!(episode_poster_reveal_key("-episode"), "-episode", "no stem, no mapping");
        assert_eq!(episode_poster_reveal_key("a-episode-episode"), "a-episode-poster", "single suffix strip");
    }

    #[test]
    fn remembered_episode_is_accepted_when_its_poster_is_listed() {
        let keys: Vec<String> = ["wk1-poster", "wk2-poster", "watching-discovery-movies"].iter().map(|s| s.to_string()).collect();
        assert_eq!(remembered_focus_key("wk2-episode", &keys), Some("wk2-episode"));
        assert_eq!(remembered_focus_key("wk1-poster", &keys), Some("wk1-poster"));
        assert_eq!(remembered_focus_key("watching-discovery-movies", &keys), Some("watching-discovery-movies"));
        assert_eq!(remembered_focus_key("wk9-episode", &keys), None, "poster not in this shelf");
        assert_eq!(remembered_focus_key("hero-0", &keys), None);
    }

    #[test]
    fn row_entry_redirect_fires_on_entry_from_elsewhere_only() {
        // Same-row sequential moves never redirect (and never loop: the
        // redirecting landing itself stamps `last_card_row` before redirecting).
        assert!(!row_entry_redirect(false, Some("line-0-diag-wide"), "line-0-diag-wide", true));
        // Entry from another row redirects (the long-standing path).
        assert!(row_entry_redirect(false, Some("personal-watching-all"), "line-0-diag-wide", true));
        // No previous row — hero excursion cleared it (R3-14: wide-2 → Up → nav →
        // Down hero → Down must restore wide-2), cold entry, route boundaries.
        assert!(row_entry_redirect(false, None, "line-0-diag-wide", true));
        // Explicit entries (row_entry / top-bar Down / end-card jumps) never do.
        assert!(!row_entry_redirect(true, None, "line-0-diag-wide", true));
        assert!(!row_entry_redirect(true, Some("personal-watching-all"), "line-0-diag-wide", true));
        // Pointer landings never redirect, whatever the entry: the clicked card
        // is adopted as remembered instead (the rotating rail's rule).
        assert!(!row_entry_redirect(false, None, "line-0-diag-wide", false));
        assert!(!row_entry_redirect(false, Some("personal-watching-all"), "line-0-diag-wide", false));
    }

    #[test]
    fn keyed_skip_matches_target_once_and_clears_on_any_landing() {
        // Explicit origin restore skips the row-memory redirect only for the
        // exact target key, and only once.
        let mut skip = Some("diag-wide-2".to_string());
        assert!(consume_skip_memory(&mut skip, "diag-wide-2"));
        assert_eq!(skip, None, "consumed by its target");
        // Next landing (e.g. after returning from a title) is a normal row entry
        // and redirects to the remembered card again.
        assert!(!consume_skip_memory(&mut skip, "diag-wide-7"));
        assert!(row_entry_redirect(consume_skip_memory(&mut skip, "diag-wide-7"), None, "line-0-diag-wide", true));
        // A skip targeting a different card does not protect this landing.
        let mut skip = Some("diag-wide-2".to_string());
        assert!(!consume_skip_memory(&mut skip, "diag-wide-7"));
        assert_eq!(skip, None, "stale skip cleared by a different landing");
        // Hero-origin restore: the hero consumes its own keyed skip, leaving no
        // sticky skip for the next shelf remembered return.
        let mut skip = Some("hero-0".to_string());
        assert!(consume_skip_memory(&mut skip, "hero-0"));
        assert_eq!(skip, None);
        assert!(row_entry_redirect(consume_skip_memory(&mut skip, "diag-wide-2"), None, "line-0-diag-wide", true));
    }

    #[test]
    fn lined_focus_loss_clears_row_only_when_focus_leaves_the_line() {
        let line = "line-0-diag-wide";
        // Sequential Left/Right within the shelf keeps the row marker.
        assert!(focused_path_in_line(Some("browse/discovery/line-0-diag-wide/shelf/diag-wide-3"), line));
        assert!(focused_path_in_line(Some("line-0-diag-wide-row/line-0-diag-wide"), line));
        // Hero, top bar, another shelf and blur all end the row excursion, so
        // wide-2 → Up (hero/nav) → Down → wide-2 restores wide-2.
        assert!(!focused_path_in_line(Some("browse/discovery/hero-0"), line));
        assert!(!focused_path_in_line(Some("tv-topbar/nav-0"), line));
        assert!(!focused_path_in_line(Some("browse/line-0-trending/trending-2"), line));
        assert!(!focused_path_in_line(Some("line-0-diag-wide-row"), line), "row key is not the line key");
        assert!(!focused_path_in_line(None, line));
        // A cleared marker (None) is an entry, so the next keyboard landing in
        // the line redirects to its remembered card; a pointer landing does not.
        assert!(row_entry_redirect(false, None, line, true));
        assert!(!row_entry_redirect(false, None, line, false));
    }
}

/// The card index an explicit rotating-rail entry lands on: its remembered active card
/// when that index is in range, else the first card. Non-rotating shelves and single-card
/// shelves (which never use `rotating_carousel`) always land on index 0. Pure so the
/// explicit-entry target contract is testable without a `State`.
fn rotating_entry_index(rotation_on: bool, count: usize, active: Option<usize>) -> usize {
    if rotation_on && count > 1 {
        active.filter(|&a| a < count).unwrap_or(0)
    } else {
        0
    }
}

/// The card a shelf entry lands on, shared by `Tv::row_entry` (Down from the shelf's own
/// heading) and the TV top bar's Down (see `tv_topbar_down_target`): a rotating carousel
/// keeps its remembered active card, a non-rotating shelf keeps the card last used in its
/// row (`row_focus`), else the first card. `keys` must be non-empty.
fn row_entry_target(s: &State, keys: &[String], carousel: Option<&str>, line: Option<&str>) -> String {
    if carousel.is_some() && rotation_carousels_on(s) {
        let ck = carousel.unwrap_or_default();
        let idx = rotating_entry_index(true, keys.len(), s.carousel_active.get(ck).copied());
        keys[idx].clone()
    } else if let Some(l) = line {
        // `keys` name poster stops only, but the remembered stop may be the
        // episode half inside that poster item (`remembered_focus_key`).
        match s.row_focus.get(l).and_then(|r| remembered_focus_key(r, keys)) {
            Some(remembered) => remembered.to_string(),
            _ => keys[0].clone(),
        }
    } else {
        keys[0].clone()
    }
}

/// Lists a shelf as the page's next row for the TV D-pad (`nav_grid`). Called in page order, for every shelf,
/// mounted or not. `head` is its heading's button.
fn nav_row(s: &State, line: &str, stops: Vec<String>, head: Option<String>, carousel: &str) {
    if !on_tv() || stops.is_empty() { return; }
    s.nav_rows.borrow_mut().push(crate::nav_grid::Row {
        line: line.to_string(), stops, head, carousel: Some(carousel.to_string()), own_sideways: rotation_carousels_on(s), ..Default::default()
    });
}

/// Where the D-pad enters a row: in the column it is in, for a row that has them, else where the row was left. A shelf:
/// `row_entry_target`, as every other way in does.
pub(crate) fn nav_row_target(s: &State, row: &crate::nav_grid::Row) -> String {
    if let Some(n) = s.nav_x.and_then(|x| row.nearest(x)) { return row.stops[n].clone(); }
    if row.carousel.is_none() && !row.own_sideways {
        let left = s.row_focus.get(&row.line).filter(|k| row.stops.contains(k));
        return left.or(row.first.as_ref()).unwrap_or(&row.stops[0]).clone();
    }
    row_entry_target(s, &row.stops, row.carousel.as_deref(), Some(&row.line))
}

/// Whether the card holding `stop` is drawn, so focus can step onto it: a long shelf draws only the cards
/// near the screen. A card's poster and episode are two stops.
pub(crate) fn nav_stop_drawn(row: &crate::nav_grid::Row, stop: &str) -> bool {
    let Some(carousel) = &row.carousel else { return true };
    let card = episode_poster_reveal_key(stop);
    row.stops.iter().filter(|k| !k.ends_with("-episode")).position(|k| *k == card).is_none_or(|n| crate::components::shelf_draws(carousel, n))
}

/// The end-card jump target for `page`: the featured hero when one exists, else the
/// first non-`server-recent` Discovery shelf's card at `rotating_entry_index` (its
/// remembered rotating active card when the rail rotates, otherwise the first card).
/// Pure so the rotating end-card target contract is testable without a `State`;
/// `active_index` receives the shelf's carousel key (`shelf-{page}-{id}`).
fn discovery_end_target_with(page: usize, home: &Home, rotation_on: bool, active_index: impl Fn(&str) -> Option<usize>) -> Option<String> {
    if !home.featured.is_empty() { return Some(format!("hero-{page}")); }
    let shelf = home.shelves.iter().find(|sh| sh.id != "server-recent" && !sh.items.is_empty())?;
    let carousel = format!("shelf-{page}-{}", shelf.id);
    let idx = rotating_entry_index(rotation_on, shelf.items.len(), active_index(&carousel));
    Some(format!("{}-{idx}", shelf.id))
}

/// `discovery_end_target_with` for the live state (reads `rotation_carousels_on` and
/// `carousel_active`). Shared by `home_page`'s end cards and `tv_topbar_down_target`.
fn discovery_end_target(s: &State, page: usize) -> Option<String> {
    let home = s.homes.get(page).and_then(|h| h.as_ref())?;
    // With nothing added, Movies' Discovery is the free titles'.
    let free = || (page == 0 && s.hero_page() == Some(crate::FREE_HERO)).then(|| format!("hero-{}", crate::FREE_HERO));
    discovery_end_target_with(page, home, rotation_carousels_on(s), |carousel| s.carousel_active.get(carousel).copied()).or_else(free)
}

/// The personal shelves' entry target, mirroring `personal_sections`' key construction
/// exactly (Continue watching first, then Your watchlist, TV Discovery end card included
/// when `discovery`): `row_entry_target` over that shelf's keys.
fn personal_shelf_target(s: &State, kind: Option<bool>, discovery: bool) -> Option<(String, bool)> {
    let scope = match kind { None => "all", Some(false) => "movies", Some(true) => "shows" };
    let accepts = |card: &Card| kind.is_none_or(|show| show == card.show);
    let cont: Vec<_> = s.watching.iter().filter(|item| accepts(&item.card)).collect();
    if !cont.is_empty() {
        let mut keys: Vec<String> = cont.iter().enumerate().map(|(n, item)| format!("{}-poster", watching_key(item, n))).collect();
        if on_tv() && discovery { keys.push(format!("watching-discovery-{scope}")); }
        let carousel = format!("watching-shelf-{scope}");
        let line = format!("personal-watching-{scope}");
        return Some((row_entry_target(s, &keys, Some(&carousel), Some(&line)), true));
    }
    let lib = s.library.as_ref()?;
    let mine: Vec<_> = lib.watchlist.iter().filter(|card| accepts(card)).collect();
    if mine.is_empty() { return None; }
    let mut keys: Vec<String> = mine.iter().enumerate().map(|(n, card)| format!("saved-{}-{n}", card.key)).collect();
    if on_tv() && discovery { keys.push(format!("watchlist-discovery-{scope}")); }
    let carousel = format!("watchlist-shelf-{scope}");
    let line = format!("personal-watchlist-{scope}");
    Some((row_entry_target(s, &keys, Some(&carousel), Some(&line)), true))
}

/// The Library stop Down from the top bar lands on: its first filter chip (`type-0`, the
/// "All" count chip — always built, with that key, once the owned catalogue is non-empty;
/// an empty/unloaded library builds no chip row, so Down declines there). Entered only via
/// `tv_topbar_down_target`, whose caller reveals the chip in the page scope first: at a
/// restored deep `page_scroll` the chips sit above the viewport, and plain spatial Down
/// from the bar would land on a visible grid card instead, leaving the filter row
/// unreachable in the bar/content loop (Up from the chips still reaches the downloads
/// stops above them). Pure so the entry contract is testable without a `State`.
fn library_entry_focus(library: Option<&Library>) -> Option<&'static str> {
    library.filter(|l| !l.owned.is_empty()).map(|_| "type-0")
}

/// The Live stop Down from the top bar lands on: the tab that's showing (Sport, TV or
/// Guide), which each builds unconditionally as its top row (even while channels are
/// still loading). Plain spatial Down from the bar lands on a card instead, leaving
/// that row unreachable in the bar/content loop. Declines on a page inside a tab
/// (`tab` is None) and in Live search, whose first stops spatial Down already
/// reaches. Pure so the entry contract is testable without a `State`.
fn live_home_entry_focus(tab: Option<usize>, live_search_empty: bool) -> Option<&'static str> {
    if !live_search_empty { return None; }
    ["live-tab-0", "live-tab-1", "live-tab-2"].get(tab?).copied()
}

/// Whether `key` is a TV top-bar stop (`ui/tv.rs`'s `STOPS`): the five destination
/// tabs then Search / Downloads / Settings. Mirrored here for the page-exit scroll
/// hook in `browse` — keep the two lists in step (the desktop sidebar uses the same
/// `nav-{i}` keys but is excluded by that hook's `on_tv()` gate).
pub(crate) fn is_tv_nav_focus(key: Option<&str>) -> bool {
    matches!(key, Some("nav-0" | "nav-1" | "nav-2" | "nav-3" | "nav-4" | "nav-search" | "nav-syncing" | "nav-devices" | "nav-downloads" | "nav-settings"))
}

/// Whether focus leaving the page route for a TV nav stop should return the page
/// to the top (the `browse` route hook): only on the exit transition itself
/// (`within` true→false), only on TV, never on Live (it owns its scroll axes),
/// and only when the new focus is a nav stop — exits to sheets, the title Back
/// circle, or blur never scroll. Pure so the contract is testable without a State.
fn nav_exit_returns_to_top(within: bool, tv: bool, live_page: bool, focused: Option<&str>) -> bool {
    !within && tv && !live_page && is_tv_nav_focus(focused)
}

/// Where Down from the TV top bar lands: the first actionable stop of the first non-empty
/// shelf/content row on Home/Movies/Shows, at that shelf's remembered/current card (the
/// `Tv::row_entry` target). Down from the bar would otherwise be claimed geometrically by
/// the first shelf heading's "View all"/"See all" pill — the nearest focusable stop below
/// the bar — so cold entry took two Down presses to reach a card; the heading pills stay
/// focusable and are still reached deliberately with Up from the shelf's cards (their
/// `row_entry` Down back to the cards is unchanged). The bool is `true` for a shelf card
/// (the caller applies `skip_row_memory_once`, as `row_entry` does) and `false` for the
/// Discovery hero, whose `tv_follow` has no row to skip, for Library's filter chips,
/// and for Live's tabs.
/// Library enters at its first filter chip (see `library_entry_focus`): spatial Down there
/// strands the chips above a restored deep scroll. Live enters at the tab that's showing
/// (see `live_home_entry_focus`); a page inside a tab and Live search decline. `None` (Settings,
/// search, a collection or title page, an empty/loading Home) declines, so Down keeps
/// its spatial behaviour there — first-row controls such as a Settings segmented
/// control, with no heading pill to intercept. Key construction mirrors
/// `personal_sections`/`home_page`/`home_dest_page` here; keep the three in step.
pub(crate) fn tv_topbar_down_target(s: &State) -> Option<(String, bool)> {
    if !s.open.is_empty() || s.personal_collection.is_some() || !s.search_closed()
        || s.show_sign_in || s.welcome_shown() {
        return None;
    }
    if s.dest.is_live_page() {
        return live_home_entry_focus(s.live.tab_shown(), s.searched.is_empty()).map(|k| (k.to_string(), false));
    }
    // Movies/Shows, and the static-stage Home (which renders `home_page` like Movies).
    let movies_shows = match s.dest {
        Dest::Movies => Some(0),
        Dest::Shows => Some(1),
        Dest::Home if crate::stage_static_client() => Some(0),
        _ => None,
    };
    if let Some(i) = movies_shows {
        let home = s.homes.get(i).and_then(|h| h.as_ref());
        // Whether the personal shelves carry their TV Discovery end card (`home_page`'s
        // `discovery_target`): a featured hero, else the first Discovery shelf's entry card
        // (its remembered rotating active card when the rail rotates).
        let discovery = discovery_end_target(s, i).is_some();
        if let Some(t) = personal_shelf_target(s, Some(i == 1), discovery) { return Some(t); }
        if let Some(home) = home {
            // `server-recent` sits in Your Content, above Discovery (`home_page`).
            if let Some(shelf) = home.shelves.iter().find(|sh| sh.id == "server-recent") {
                let mut keys: Vec<String> = shelf.items.iter().enumerate().map(|(n, _)| format!("{}-{n}", shelf.id)).collect();
                if on_tv() && discovery { keys.push(format!("server-recent-discovery-{i}")); }
                if !keys.is_empty() {
                    let carousel = format!("shelf-{i}-{}", shelf.id);
                    let line = format!("line-{i}-{}", shelf.id);
                    return Some((row_entry_target(s, &keys, Some(&carousel), Some(&line)), true));
                }
            }
            if !home.featured.is_empty() { return Some((format!("hero-{i}"), false)); }
            if let Some(shelf) = home.shelves.iter().find(|sh| sh.id != "server-recent" && !sh.items.is_empty()) {
                let keys: Vec<String> = shelf.items.iter().enumerate().map(|(n, _)| format!("{}-{n}", shelf.id)).collect();
                let carousel = format!("shelf-{i}-{}", shelf.id);
                let line = format!("line-{i}-{}", shelf.id);
                return Some((row_entry_target(s, &keys, Some(&carousel), Some(&line)), true));
            }
        }
        return None;
    }
    if s.dest == Dest::Library {
        return library_entry_focus(s.library.as_ref()).map(|k| (k.to_string(), false));
    }
    if s.dest != Dest::Home { return None; }
    if let Some(t) = personal_shelf_target(s, None, false) { return Some(t); }
    let top = newest_owned(s);
    if top.is_empty() { return None; }
    let keys: Vec<String> = top.iter().enumerate().map(|(n, card)| format!("recent-{}-{n}", card.key)).collect();
    Some((row_entry_target(s, &keys, Some("recently-added"), Some("home-recent")), true))
}

/// Whether the experimental TV rotating-carousel mode is active (Settings switch + TV layout).
pub(crate) fn rotation_carousels_on(s: &State) -> bool { on_tv() && s.prefs.rotate_carousels }

/// The page ground every surface sits on: pure black (user call on TV home: black,
/// not the former warm grey #141312). Applied globally — browse root, topbar area,
/// hero fades, waves, welcome and sign-in all derive from this, so every page reads
/// on the same black ground and gradients into it stay seamless. Panels that need
/// separation carry their own fill/border (e.g. the Settings card's translucent
/// surface) rather than relying on a grey canvas behind them.
pub(crate) const CANVAS: u32 = 0x000000;
const INK: u32 = 0xF4F1ED;
const DIM: u32 = 0xA6A29E;
/// The star of what's on the watchlist: the gold of the scores under it.
const SAVED: u32 = 0xF5C518;
const SIDEBAR_W: f32 = 218.0;
/// On a Mac the window's own buttons stand over the start of the wordmark, on a small piece of glass: while the pointer is there, and for a
/// moment when the window opens. This far in from the sidebar's corner. A window's edges are rounder than a full screen's, so
/// what's in it keeps further from them (`Chrome::edge`).
#[cfg(target_os = "macos")]
const MAC_BUTTONS_AT: [f32; 2] = [22.0, 24.0];
/// How far under the sidebar's top the header stands, level with the wordmark.
const MAC_HEADER_IN: f32 = 9.0;
const MAC_EDGE: f32 = 20.0;
const MAC_SIDEBAR_W: f32 = 196.0;
/// The insets of the phone this stands in for, where it isn't one: the website's has an Android's bars and camera.
fn stood_in_insets(w: f32, h: f32) -> [f32; 4] {
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    { crate::demo::insets(w, h) }
    #[cfg(not(all(target_arch = "wasm32", feature = "demo")))]
    { let _ = (w, h); [0.0; 4] }
}
/// Whether this is a Mac's window. The website's computer is one (demo.rs), and draws the buttons itself.
pub(crate) fn mac() -> bool {
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    { crate::demo::layout() == Some(crate::demo::Layout::Desktop) }
    #[cfg(not(all(target_arch = "wasm32", feature = "demo")))]
    { cfg!(target_os = "macos") }
}
/// What this computer is called: a Mac, a PC, or a Linux computer. The website's drawn Mac is a Mac (`mac()`).
/// `cap`: at the start of a heading or a choice. Pure so every platform's name can be tested.
fn computer_name(mac: bool, linux: bool, cap: bool) -> &'static str {
    match (mac, linux, cap) {
        (true, _, false) => "this Mac", (true, _, true) => "This Mac",
        (_, true, false) => "this computer", (_, true, true) => "This computer",
        (_, _, false) => "this PC", (_, _, true) => "This PC",
    }
}
/// The one name for this computer wherever it is written.
pub(crate) fn this_computer(cap: bool) -> &'static str { computer_name(mac(), cfg!(target_os = "linux"), cap) }
const DESKTOP_HEADER: f32 = 86.0;
const GAP: f32 = 12.0;
/// Where pages start and how tall the bar over them is. The desktop keeps the sidebar on the left; on Android a TV
/// (or any wide screen) has tabs across the top, as the Compose app does, and a phone held upright has its tabs along
/// the bottom (`foot` keeps the pages clear of them).
#[derive(Clone, Copy)]
struct Chrome {
    start: f32,
    /// Height of the bar over the page (TV top bar / phone header / desktop header).
    header: f32,
    /// Top padding pages add *inside* their scroll content to clear an overlaying
    /// header: the header height where the content viewport starts at the window top
    /// (phone, TV title/person pages), else 0 where `browse` already pins the viewport
    /// below the header (desktop, TV browse pages — see `page_header`).
    page_top: f32,
    foot: f32,
    compact: bool,
    tv: bool,
    /// What one point of the TV's own sizes (`tv_metrics`) is on this page: more than one where the page is drawn smaller.
    unit: f32,
    /// Heights of the system's status and navigation bars the page draws under (0 where it doesn't). `header`,
    /// `page_top` and `foot` already include them; only something pinned to a screen edge adds them itself.
    bars: [f32; 2],
    /// How far the sidebar and the header keep from the window's edges.
    edge: f32,
}
/// TV safe inset and top navigation height (10-foot layout). 28pt (was 36): at the designed
/// 960dp width the top bar's intrinsic width (wordmark + tabs + buttons, see ui/tv.rs) needs
/// every point — 904pt available instead of 888 — and Fire TV's default overscan is off
/// (any device-reported safe area is already applied outside `browse`). Revert to 36 if a
/// given TV's overscan crops the edges; the bar then needs ~16pt more internal trim.
/// These are native logical points (see `tv_metrics`): TV renders 1:1 at the designed
/// 960x540 viewport with no zoom by default, and every TV size is an explicit token there.
pub(super) const TV_INSET: f32 = tv_metrics::PAGE_INSET;
/// Top padding inside the TV header height (total TV_BAR_H = TV_TOP_PAD + 78pt control row).
pub(super) const TV_TOP_PAD: f32 = tv_metrics::TOPBAR_TOP_PAD;
pub(super) const TV_BAR_H: f32 = tv_metrics::TOPBAR_BAR_H;
/// The experimental TV zoom for A/B comparison only (`JASKTV_TV_ZOOM`, forwarded from
/// the `debug.jasktv.tvzoom` Android property): an explicit numeric 0.75..=1.0, else
/// native 1.0. Unset on every normal build, so TV layout is deterministic native
/// 960x540pt and hit/focus rects rasterize 1:1 (see `tv_metrics::debug_zoom_value`).
pub(crate) fn tv_debug_zoom() -> f32 {
    static ZOOM: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *ZOOM.get_or_init(|| {
        std::env::var("JASKTV_TV_ZOOM").ok()
            .and_then(|v| tv_metrics::debug_zoom_value(&v))
            .unwrap_or(1.0)
    })
}
/// A window width/height in native points. TV used to convert out of the 0.85 zoomed
/// viewport; with native rendering the window size already is the design size, so this
/// is the identity on every platform (kept as the named seam for fluid formulas).
fn inner_w(w: f32) -> f32 { w }
fn inner_h(h: f32) -> f32 { h }
/// The content inset inside the page frame: the TV token on TV, 16pt elsewhere
/// (desktop sidebar pages and phones keep their existing inset).
pub(crate) fn content_inset() -> f32 { if on_tv() { tv_metrics::PAGE_CONTENT_INSET * unit() } else { 16.0 } }
/// See `Chrome::unit`.
fn unit() -> f32 { CHROME_STATE.with(|s| s.chrome.get().unit) }
/// One of Live TV's pages is what shows, with nothing over the whole window.
fn live_pages_shown(s: &State) -> bool {
    s.dest.is_live_page() && s.open.is_empty() && s.play.is_none() && !s.show_sign_in && !s.welcome_shown()
}
// One thread_local for the chrome cell and the waves shader spec (see the Android pthread-key
// note in components.rs): one key instead of two. The spec is built on first chrome access;
// it is a plain source holder, so that is not a measurable cost.
struct ChromeState {
    chrome: std::cell::Cell<Chrome>,
    initialized: std::cell::Cell<bool>,
    waves: ShaderSpec,
}

thread_local! {
    static CHROME_STATE: ChromeState = ChromeState {
        chrome: const { std::cell::Cell::new(Chrome { start: GAP + SIDEBAR_W, header: DESKTOP_HEADER, page_top: 0.0, foot: 0.0, compact: false, tv: false, unit: 1.0, bars: [0.0; 2], edge: GAP }) },
        initialized: const { std::cell::Cell::new(false) },
        waves: ShaderSpec::new(WAVES_WGSL),
    };
}
fn set_chrome(chrome: Chrome) {
    CHROME_STATE.with(|s| { s.chrome.set(chrome); s.initialized.set(true); });
}
/// How far the system's status bar reaches down over the page, and its navigation bar up.
pub(crate) fn status_bar() -> f32 { CHROME_STATE.with(|s| s.chrome.get().bars[0]) }
pub(crate) fn nav_bar() -> f32 { CHROME_STATE.with(|s| s.chrome.get().bars[1]) }
pub(crate) fn chrome_initialized() -> bool { CHROME_STATE.with(|s| s.initialized.get()) }
pub(crate) fn page_start() -> f32 { CHROME_STATE.with(|s| { let c = &s.chrome;  c.get().start }) }
/// Right page padding: the 16pt content inset everywhere, plus the TV safe inset on TV so
/// page text/cards stay out of the right overscan (the left already starts at TV_INSET).
pub(crate) fn right_pad() -> f32 { if on_tv() { tv_metrics::PAGE_RIGHT * unit() } else { 16.0 } }
/// Right page padding for a container whose off-TV inset is `nominal` (16pt, or 44pt on
/// desktop title pages): on TV every page's right inset is the safe one above.
fn page_right(nominal: f32) -> f32 { if on_tv() { right_pad() } else { nominal } }
/// Whether the window itself is in full screen, however it got there.
static WINDOW_FULL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(target_os = "macos")]
pub(crate) fn window_full() -> bool { WINDOW_FULL.load(std::sync::atomic::Ordering::Relaxed) }
/// The row of the wordmark in the window: `[left, top, width, height]`.
#[cfg(target_os = "macos")]
pub(crate) fn mac_brand() -> [f32; 4] { [edge(), edge(), page_start() - edge(), MAC_HEADER_IN + SEARCH_H + 8.0] }
fn edge() -> f32 { CHROME_STATE.with(|s| s.chrome.get().edge) }
fn header() -> f32 { CHROME_STATE.with(|s| { let c = &s.chrome;  c.get().header }) }
/// Desktop layout-test override: JASKTV_PHONE=1 makes a desktop/windowed build use the Android phone chrome
/// (top header row, bottom tab pill, no sidebar) so phone layout can be checked by resizing the window,
/// without an APK/emulator round-trip. Inert on Android (already phone/TV by width and touch).
pub(crate) fn forced_phone() -> bool {
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    if let Some(layout) = crate::demo::layout() { return layout == crate::demo::Layout::Phone; }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::launch_option("PHONE").is_some_and(|v| v != "0"))
}
/// Pure core of [`phone_layout`]: on Android, before the first view has installed
/// CHROME, the default `tv: false` is not evidence of a phone, so early warm/preload
/// callers keep the TV (conservative) rendition/count tier until the layout is known.
fn phone_layout_for(forced: bool, android: bool, initialized: bool, tv: bool) -> bool {
    forced || (android && initialized && !tv)
}
/// Phone browser layout: Android non-TV (phone/tablet) or the desktop phone preview.
/// Used for phone-only lazy mounting and artwork sizing; TV and desktop keep their existing paths.
/// For a test of something only a computer has: the tests run as a phone and a TV as well.
#[cfg(test)]
pub(crate) fn on_computer() -> bool { !forced_phone() && !on_tv() }
pub(crate) fn phone_layout() -> bool {
    phone_layout_for(forced_phone(), cfg!(target_os = "android"), chrome_initialized(), on_tv())
}
/// How much bigger one of the website's scenes is drawn than its device would (demo.rs); nothing anywhere else.
pub(crate) fn scene_zoom() -> Option<f32> {
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    { crate::demo::zoom() }
    #[cfg(not(all(target_arch = "wasm32", feature = "demo")))]
    { None }
}
/// The desktop layout: the sidebar, not TV and not the phone/tablet layout.
pub(crate) fn desktop_layout() -> bool {
    chrome_initialized() && !on_tv() && !phone_layout()
}
/// Desktop/tooling layout override: JASKTV_TV=1 renders the TV layout (top navigation bar, no
/// sidebar, TV keyboard/context model) in the normal window so it can be checked live.
fn forced_tv() -> bool {
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    if let Some(layout) = crate::demo::layout() { return layout == crate::demo::Layout::Tv; }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::launch_option("TV").is_some_and(|v| v != "0" && !v.is_empty()))
}
/// Top padding a page adds inside its scroll content to clear the header over it
/// (see `Chrome.page_top`): `browse` pins the content viewport at `header() - page_header()`.
fn page_header() -> f32 { CHROME_STATE.with(|s| { let c = &s.chrome;  c.get().page_top }) }
/// Y at which `browse` pins the content viewport: below the header by however much
/// the pages do not already pad for (`header - page_top`), except a desktop page,
/// which scrolls behind the header from the window top.
fn browse_viewport_top(header: f32, page_top: f32, under_header: bool) -> f32 {
    if under_header { 0.0 } else { header - page_top }
}
/// Top padding for a Live page that scrolls itself: a desktop one starts at the window top, behind the header.
fn live_page_top() -> f32 { if desktop_layout() { header() } else { page_header() } }
fn foot() -> f32 { CHROME_STATE.with(|s| { let c = &s.chrome;  c.get().foot }) }
pub(crate) fn compact() -> bool { CHROME_STATE.with(|s| { let c = &s.chrome;  c.get().compact }) }
/// A TV (no touch screen, or JASKTV_TV=1 in a desktop tooling build) rather than a phone,
/// tablet or desktop. Layout, keyboard, context-menu and player-TV behaviour hang off this.
#[cfg(target_os = "android")]
pub(crate) fn on_tv() -> bool { CHROME_STATE.with(|s| { let c = &s.chrome;  c.get().tv }) }
#[cfg(not(target_os = "android"))]
pub(crate) fn on_tv() -> bool { !forced_phone() && forced_tv() }
/// The same TV-mode switch for the key path (before the first view on Android, where CHROME has
/// not been initialised yet, fall back to the compile-time target).
pub(crate) fn tv_layout() -> bool {
    #[cfg(target_os = "android")]
    {
        if CHROME_STATE.with(|s| { let c = &s.chrome;  c.get().tv }) { return true; }
        // Before the first view on an Android TV, the frame that sets CHROME is about to run.
        // A touch phone never reaches the TV branch once CHROME is set; defaulting to false keeps
        // early keys on a phone from acting like a remote.
        false
    }
    #[cfg(not(target_os = "android"))]
    { on_tv() }
}
/// The top bar's height on a wide Android screen, and the header and bottom bar on an upright phone.
/// The phone header is 64pt so its 44pt glass circles sit with air around them; the foot reserve is
/// the 12pt bottom margin plus the 56pt pill plus 12pt of clearance above it.
const TOP_BAR: f32 = 68.0;
const PHONE_HEADER: f32 = 64.0;
const PHONE_FOOT: f32 = 80.0;

/// A person outline (Material "person", 24-unit grid) for the phone header's account circle, which
/// opens Settings (where Account and the server settings live). Local to this file because the
/// shared icon set has no person glyph; the wide/desktop header keeps its gear instead.
static PERSON: rune::Icon = rune::Icon {
    name: "jasktv-person",
    view: 24.0,
    body: r#"<circle cx="12" cy="8" r="3.5" stroke="currentColor" stroke-width="1.8" fill="none"/><path d="M5.5 20c1.1-3.4 3.6-5 6.5-5s5.4 1.6 6.5 5" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round"/>"#,
};

pub(crate) fn c(rgb: u32) -> Color { Color::srgb(rgb) }
pub(crate) fn white(a: f32) -> Color { Color::WHITE.alpha(a) }
pub(crate) fn black(a: f32) -> Color { Color::BLACK.alpha(a) }
pub(crate) fn label(s: impl Into<String>, size: f32, weight: f32, color: Color) -> El { text(s.into()).font(TextStyle::new(size, weight)).color(color) }

/// How much a hovered/focused card grows: the same percentage selector on every platform,
/// defaulting to 8% everywhere until the user picks one. No hidden extra offset. The slot
/// wrapper reserves the scaled card's margin so nothing clips.
fn card_grow(s: &State) -> f32 {
    (1.0 + s.prefs.card_grow_percent(on_tv()) as f32 / 100.0).clamp(1.0, 1.15)
}

/// Paint growth for a card of `width`: the selector growth everywhere except on a fixed
/// TV rail (non-rotating shelf/grid slot at ungrown width — `media_card`'s `pad_x == 0`
/// branch), where it caps at `tv_metrics::fixed_rail_grow_cap` so a wide card's centre
/// scale cannot paint over its neighbour. Rotating slots reserve the full grown width and
/// off-TV slots pad dynamically, so both keep the requested growth exactly; poster widths
/// never reach the cap on TV either.
fn card_paint_grow(s: &State, width: f32, rotating: bool) -> f32 {
    let grow = card_grow(s);
    if on_tv() && !rotating { grow.min(tv_metrics::fixed_rail_grow_cap(width)) } else { grow }
}

/// `card_paint_grow` with corner-badge overhangs: on a fixed TV rail the cap also
/// bounds the scaled badges (`media_card`'s rank circle / quality pill, hanging
/// `adorn.overhang` past the art), which the art-only cap ignores — a 264pt wide
/// card at the default 8% paints its pill ~17pt past the art edge, over the
/// neighbour across the 12pt gap. `left_gap`/`right_gap` are the art-edge
/// distances to the neighbouring art on each side (shelf gap, or the Continue
/// pair's inner gap on the touching sides). Off TV, and in rotating slots
/// (whose layout reserves the grown width), the requested growth is unchanged.
fn card_paint_grow_badged(s: &State, width: f32, rotating: bool, left_overhang: f32, right_overhang: f32, left_gap: f32, right_gap: f32) -> f32 {
    let grow = card_grow(s);
    if on_tv() && !rotating {
        grow.min(tv_metrics::badge_aware_grow_cap(width, left_overhang, right_overhang, left_gap, right_gap))
    } else { grow }
}

/// Focus/hover growth duration in seconds for cards and title pills: 60ms on TV
/// and desktop, the original 80ms on phone (`compact`). The TV key-repeat ramp
/// accepts a new step every ≥60ms (lib.rs arrow gate), so an 80ms ease-out is
/// still in flight when the next step lands — the ring has moved on but the
/// previous card is still growing and the new one has barely started, which
/// reads as lag/jitter on held arrows; desktop arrows are unthrottled at the
/// OS repeat rate, so the same lag applies there and the 20ms shortening costs
/// mouse hover nothing perceptible (hover retargets continuously anyway).
/// Mounted paint-only cards cannot branch on build-time repeat state (the curve
/// is baked into the mounted element), so the curve is simply shorter for every
/// step, taps included. Layout geometry is untouched: this curve drives the
/// `hover_motion` scale tracks (and, off TV, the growth slot's `frame_motion`
/// pad changes, which now run at the same 60ms on desktop — timing only, same
/// pad sizes); the slot layout springs stay 80ms everywhere. Phone keeps 80ms:
/// touch tap focus there is deliberate-paced, not a repeat ramp. Under Reduce
/// Motion the framework rewrites/snaps curves by property class regardless of
/// duration, so that path is unaffected.
fn card_grow_seconds(tv: bool, compact: bool) -> f32 { if tv || !compact { 0.06 } else { 0.08 } }

fn card_grow_curve_for(tv: bool, compact: bool) -> rune::Anim {
    rune::Anim::new(rune::Curve::tween(card_grow_seconds(tv, compact), rune::Easing::EASE_OUT))
}

fn card_grow_curve() -> rune::Anim { card_grow_curve_for(on_tv(), compact()) }

#[cfg(test)]
mod card_grow_tests {
    use super::{card_grow_curve_for, card_grow_seconds};

    #[test]
    fn tv_growth_settles_within_key_repeat_interval() {
        assert!(card_grow_seconds(true, false) <= 0.06);
        assert_eq!(card_grow_seconds(false, false), 0.06, "desktop shares the shorter curve");
        assert_eq!(card_grow_seconds(false, true), 0.08, "phone keeps the original curve");
        assert!(card_grow_curve_for(true, false).curve.logical_duration() <= 0.06);
        assert_eq!(card_grow_curve_for(false, true).curve.logical_duration(), 0.08);
    }
}


/// What the LAN remote devices should show for the TV keyboard, when it is open on TV:
/// (title, field hint/label, secure, current text for non-secure fields only).
pub(crate) fn tv_text_entry_presence(s: &State) -> Option<(String, String, bool, String)> {
    if !(on_tv() && s.tv_keys) { return None; }
    let key = s.tv_field_key;
    let hint = tv::field_hint(s, key).to_string();
    let secure = tv::secure_field(key);
    let title = if key == "search" { crate::t!("Search").to_string() } else { crate::t!("Edit field").to_string() };
    let text = if secure { String::new() } else { s.tv_field_text(key).to_string() };
    Some((title, hint, secure, text))
}

/// Maximum half-growth horizontal margin a card of `width` needs at the current setting.
fn card_grow_half(s: &State, width: f32) -> f32 { width * (card_grow(s) - 1.0) * 0.5 }

/// Whether a stored grow-focus key names `key` itself or one of its two press areas
/// (`{key}-poster` / `{key}-episode`). Suffix comparison, no allocation: the old
/// `format!` pair ran per card per rebuild, and almost every card is unfocused.
fn grow_key_matches(focus: &str, key: &str) -> bool {
    focus == key || focus.strip_suffix("-poster") == Some(key) || focus.strip_suffix("-episode") == Some(key)
}

fn card_grow_active(s: &State, key: &str) -> bool {
    let focused = s.card_grow_focus.as_deref().is_some_and(|f| grow_key_matches(f, key));
    focused || s.card_grow_hover.as_deref() == Some(key)
}

/// Whether the card/slot behind `key` holds keyboard focus (hover excluded). Off-TV growth
/// slots pad horizontally for focus, but for hover only on TV: off-TV a hover-driven layout
/// pad moves the hit rect out from under the pointer and oscillates, so hover growth there is
/// paint-only (scale) with neighbours unmoved. TV slots no longer consult this at all (their
/// geometry is focus-independent; see `media_card`), so on TV it only feeds the title-page
/// pills' constant pad — the function is kept for the off-TV dynamic pad.
fn card_grow_focused(s: &State, key: &str) -> bool {
    s.card_grow_focus.as_deref().is_some_and(|f| grow_key_matches(f, key))
}

/// Whether card slots keep one width whatever is focused or hovered (TV and phones): growth there is
/// paint-only, so a focus or hover change alters nothing `view` reads and shelves can mount lazily.
/// Desktop slots widen and push their neighbours aside.
pub(crate) fn still_slots() -> bool { on_tv() || phone_layout() }

/// The tallest caption a phone card draws: a title of two lines when `titles`, one or two lines of facts, the ratings.
fn phone_caption_h(titles: bool, facts: f32) -> f32 {
    let title = if titles { 5.0 + 2.0 * 14.0 * 1.35 } else { 0.0 };
    title + 5.0 + facts * 12.0 * 1.35 + 3.0 + 16.0
}

fn card_grow_pads(s: &State, key: &str) -> bool {
    card_grow_focused(s, key) || (on_tv() && card_grow_active(s, key))
}

/// AniList's own blue.
const ANILIST: u32 = 0x02A9FF;

/// A title's score in a line of facts: an anime's is AniList's where it has one.
fn score_words(s: &State, show: bool, tmdb: Option<i64>, tmdb_score: Option<f64>) -> Option<String> {
    let anilist = tmdb.and_then(|id| *s.anime_scores.get(&(show, id))?);
    anilist.map(|n| format!("AniList {n}%")).or_else(|| rating(tmdb_score))
}

fn rating(r: Option<f64>) -> Option<String> { r.filter(|r| *r > 0.0).map(|r| format!("★ {r:.1}")) }
fn quality(q: i64) -> Option<&'static str> { match q { q if q >= 500 => Some("8K"), q if q >= 400 => Some("4K"), q if q >= 350 => Some("1440p"), q if q >= 300 => Some("FHD"), q if q >= 200 => Some("HD"), q if q >= 100 => Some("SD"), _ => None } }
/// Unboxed resolution lettering, sized by its visible height rather than the icon's square canvas.
fn quality_wordmark(q: &str, height: f32) -> El {
    let (mark, aspect) = match q {
        "4K" => (&icons::QUALITY_4K, 181.269 / 53.34),
        "FHD" | "1080p" => (&icons::QUALITY_FHD, 176.0 / 54.0),
        "HD" | "720p" => (&icons::QUALITY_HD, 120.0 / 54.0),
        _ => return label(q, height + 2.0, 700.0, Color::WHITE),
    };
    let width = height * aspect;
    // Do not clip the wrapper: the icon itself is square (SVG fit centred inside it), shifted up
    // by its vertical padding to show just the wordmark. Clipping made sub-pixel rounding shave
    // the last stroke/edge of FHD at some UI scales.
    el().w(width).h(height).shrink()
        .child(icon(mark, width).color(Color::WHITE).pin(Some(0.0), Some((height - width) / 2.0), None, None))
}


/// An image filling its box (cropped to cover), or the box's own fill until it arrives.
/// The box reports its visibility to the image cache (`Images::set_visible`/`note_present`)
/// under a URL-derived owner, so a slot on screen is never pruned out from under it; the
/// eager `get` stays, so a slot lost before ownership registered still re-asks at build.
/// Callers whose element has a stable unique key and needs per-instance ownership use
/// `card_art`/`media_card`'s own tracking instead.
pub(crate) fn art(s: &State, src: Option<&str>, size: &str, b: El) -> El {
    let Some(src) = src.filter(|x| !x.is_empty()) else { return b };
    let url = net::image(src, size);
    let owner = format!("art-owned|{url}");
    s.images.note_present(&owner, &url);
    picture(b, s.images.get(&s.handle, &url))
        .on_shown(move |s: &mut State, visible, _| {
            s.images.set_visible(&s.handle, &owner, &url, visible);
        })
}

/// Art across a hero: full width at its own aspect, from the top, so a short hero crops the bottom and never the
/// top. The original rendition on wide windows (w1280 is soft past ~1400 points).
/// Reports visibility like `art` (owner keyed by the rendition URL): rotating the hero
/// swaps in a new keyed picture element, whose `on_visible` registers the new URL while
/// the stale-owner sweep releases the previous featured title's.
pub(crate) fn hero_url(src: &str, w: f32, phone: bool) -> String {
    if phone { net::image(src, "w780") } else { net::hero(src, w) }
}

/// `cover` fills the hero with the art, cropping its sides: a phone's hero is far taller than 16:9.
fn hero_art(s: &State, src: Option<&str>, w: f32, cover: bool) -> El {
    let url = src.filter(|x| !x.is_empty()).map(|u| if cover { net::image(u, "w1280") } else { hero_url(u, w, phone_layout()) });
    let image = url.as_ref().and_then(|u| s.images.get_focused(&s.handle, u));
    let owner = url.as_ref().map(|u| format!("hero-art|{u}"));
    if let (Some(owner), Some(url)) = (owner.as_ref(), url.as_ref()) { s.images.note_present(owner, url); }
    let base = match image {
        // Its height from its own shape at the window's width ([w]): left to the layout, the hero's height
        // stretched it to fill a short, wide window.
        Some(img) if cover => picture(el().w_full().h_full().clip_rounded(0.0), Some(img)),
        Some(img) => {
            let tall = img.size().map_or(w * 9.0 / 16.0, |[iw, ih]| w * ih as f32 / iw.max(1) as f32);
            el().w_full().h_full().clip_rounded(0.0)
                .child(el().key("picture").w_full().h(tall).pixels(img.pixels()).image_filter(ImageFilter::Linear).transition(rune::Transition::opacity()))
        }
        None => el().w_full().h_full(),
    };
    match (owner, url) {
        (Some(owner), Some(url)) => base.on_shown(move |s: &mut State, visible, _| {
            s.images.set_visible(&s.handle, &owner, &url, visible);
        }),
        _ => base,
    }
}

fn picture(b: El, image: Option<rune::Image>) -> El {
    match image {
        // Explicit Linear (bilinear + mips): Rune's default already, set here so card/hero
        // art sampling never drifts to nearest if that default changes.
        Some(img) => b.child(el().key("picture").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .pixels_fit(img.pixels(), SurfaceFit::Fill).image_filter(ImageFilter::Linear).transition(rune::Transition::opacity())),
        None => b,
    }
}

/// `picture` for a card (`Images::card_picture`): one still on its way is there already, empty, and fades in when it lands.
fn card_picture(b: El, image: Option<rune::Image>, filling: Option<crate::Filling>) -> El {
    let Some(pixels) = image.as_ref().map(|i| i.pixels().clone()).or_else(|| filling.as_ref().map(|f| f.pixels.clone())) else { return b };
    let mut shown = el().key("picture").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .pixels_fit(&pixels, SurfaceFit::Fill).image_filter(ImageFilter::Linear).transition(rune::Transition::opacity());
    if let Some(f) = filling { shown = shown.live_opacity(f.shown.smooth_with(rune::Curve::tween(0.2, rune::Easing::EASE))); }
    b.child(shown)
}

pub(crate) fn card_image(card: &Card, wide: bool) -> Option<String> {
    if wide { card.backdrop.as_ref().or(card.poster.as_ref()).map(|src| net::wide(src)) }
    else { card.poster.as_ref().map(|src| net::poster(src)).or_else(|| card.backdrop.as_ref().map(|src| net::wide(src))) }
}

/// A film without a poster has the middle of its wide picture for one, with its name on it as a poster has.
fn poster_from_still(card: &Card) -> bool { card.poster.is_none() && card.backdrop.is_some() }

/// The one construction for a card rendition's visible-owner/fallback base:
/// the shelf (element) key, the card's stable `card.key`, and the rendition
/// tag (`""` main art, `"poster"`/`"wide"` Continue halves, `"logo"`).
/// Registration appends `|{url}` to this base and the fallback lookup uses the
/// base itself, so `owner_base_of` in the stale-owner sweep and on completion
/// derives exactly the key the lookup stored under. The stable key matters
/// where the element key is only a shelf position (`{shelf.id}-{n}` on
/// Discovery/server-recent): a replacement listing putting a different title
/// in that slot gets a different base and cannot inherit the old title's art.
fn art_owner_base(owner: &str, card_key: &str, tag: &str) -> String {
    let mut base = owner.to_string();
    if !card_key.is_empty() { base.push('|'); base.push_str(card_key); }
    if !tag.is_empty() { base.push('|'); base.push_str(tag); }
    base
}

#[cfg(test)]
mod art_owner_tests {
    use super::art_owner_base;

    #[test]
    fn base_carries_shelf_key_stable_key_and_tag() {
        assert_eq!(art_owner_base("discover-0", "movie:42", ""), "discover-0|movie:42");
        assert_eq!(art_owner_base("discover-0", "movie:42", "poster"), "discover-0|movie:42|poster");
        assert_eq!(art_owner_base("discover-0", "movie:42", "wide"), "discover-0|movie:42|wide");
        assert_eq!(art_owner_base("discover-0", "movie:42", "logo"), "discover-0|movie:42|logo");
        // No stable key: the shelf key (and tag) alone, no empty segments.
        assert_eq!(art_owner_base("discover-0", "", ""), "discover-0");
        assert_eq!(art_owner_base("discover-0", "", "logo"), "discover-0|logo");
        // A replacement title at the same shelf position never shares a base.
        assert_ne!(art_owner_base("discover-0", "movie:42", "poster"), art_owner_base("discover-0", "movie:43", "poster"));
        // Renditions of one card never share a base.
        assert_ne!(art_owner_base("discover-0", "movie:42", "poster"), art_owner_base("discover-0", "movie:42", "wide"));
    }
}

#[cfg(test)]
mod library_entry_tests {
    use super::{library_entry_focus, live_home_entry_focus, Card, Library};

    fn lib_with(owned: usize) -> Library {
        Library {
            owned: (0..owned).map(|_| Card::default()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn library_entry_is_first_filter_chip_only_when_chips_exist() {
        // Unloaded or empty library: no chip row is built (`library_page` returns before
        // it), so Down from the bar must decline rather than focus a missing key.
        assert_eq!(library_entry_focus(None), None);
        assert_eq!(library_entry_focus(Some(&lib_with(0))), None);
        // With an owned catalogue the "All" chip is the deterministic Down-from-bar entry,
        // whatever the restored page scroll (the loop the deep-grid spatial landing broke).
        assert_eq!(library_entry_focus(Some(&lib_with(1))), Some("type-0"));
        assert_eq!(library_entry_focus(Some(&lib_with(400))), Some("type-0"));
    }

    #[test]
    fn live_entry_is_the_tab_only_on_a_tab() {
        // A tab (no Live search text): its own switch is built unconditionally in the
        // top row, so Down from the bar lands there instead of spatially on a card.
        assert_eq!(live_home_entry_focus(Some(0), true), Some("live-tab-0"));
        assert_eq!(live_home_entry_focus(Some(2), true), Some("live-tab-2"));
        // Pages inside a tab and Live search keep spatial Down (their own first stops).
        assert_eq!(live_home_entry_focus(None, true), None);
        assert_eq!(live_home_entry_focus(Some(0), false), None);
        assert_eq!(live_home_entry_focus(None, false), None);
    }
}

// Building an eager grid doesn't mean every poster in it is visible. `owner` is the
// card element's stable unique key (the media_card key, unique per shelf position);
// each rendition this card shows — main art and network logo — registers visible
// ownership under its own owner key (`art_owner_base` plus `|{url}`), and the build
// confirms owners still mounted via `note_present`. A visible-owned URL whose slot
// is gone is re-requested at build by `visible_image`, so a card that stays on screen
// recovers instead of sitting on the placeholder (its `on_visible` fired once, when
// it became visible).
fn card_art(s: &State, card: &Card, wide: bool, override_art: Option<&str>, b: El, owner: &str) -> El {
    let url = override_art.filter(|src| !src.is_empty()).map(net::wide).or_else(|| card_image(card, wide));
    let logo = card.network_logo.as_ref().filter(|l| !l.is_empty()).map(|l| net::image(l, "w154"));
    let main_base = art_owner_base(owner, &card.key, "");
    let owner_main = url.as_ref().map(|u| format!("{main_base}|{u}"));
    let owner_logo = logo.as_ref().map(|l| format!("{}|{l}", art_owner_base(owner, &card.key, "logo")));
    if let (Some(owner), Some(url)) = (owner_main.as_ref(), url.as_ref()) { s.images.note_present(owner, url); }
    if let (Some(owner), Some(logo)) = (owner_logo.as_ref(), logo.as_ref()) { s.images.note_present(owner, logo); }
    // Last-good fallback by owner base (the same base registration strips back
    // to): a URL change keeps showing the previous valid art until the new URL
    // loads, instead of flashing the placeholder.
    let (img, filling) = url.as_ref().map_or((None, None), |u| s.images.card_picture(&s.handle, &main_base, u));
    let surface = if img.is_some() {
        card_picture(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)), img, filling)
    } else {
        // Flat neutral placeholder (Compose's poster placeholder), no navy gradient.
        let empty = el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center()
            .fill(c(0x282522))
            .child(icon(if card.show { &icons::TV } else { &icons::MOVIE }, if wide { 36.0 } else { 29.0 }).color(white(0.25)));
        card_picture(empty, None, filling)
    };
    // A picture is asked for as its card comes on screen, which one there already doesn't do again: with another picture to
    // show (its own changed, or the size it is drawn at, `net::drawn_at`) it is another element.
    b.key(format!("art-{}-{}", card.key, url.as_deref().unwrap_or_default())).child(surface)
        .on_shown(move |s: &mut State, visible, _| {
            if let (Some(owner), Some(url)) = (owner_main.as_ref(), url.as_ref()) {
                s.images.set_visible(&s.handle, owner, url, visible);
            }
            if let (Some(owner), Some(logo)) = (owner_logo.as_ref(), logo.as_ref()) {
                s.images.set_visible(&s.handle, owner, logo, visible);
            }
        })
}

/// The next cards' artwork, asked for as each card of a row comes on screen. The URL list is shared across the row.
struct Lookahead { urls: std::rc::Rc<[Option<String>]>, count: usize }

fn lookahead(cards: &[Card], wide: bool, count: usize) -> Lookahead {
    Lookahead { urls: cards.iter().map(|c| card_image(c, wide)).collect(), count }
}

impl Lookahead {
    fn next(&self, i: usize) -> &[Option<String>] {
        let end = (i + 1 + self.count).min(self.urls.len());
        &self.urls[(i + 1).min(end)..end]
    }

    /// On a card that is built each time. A kept one takes it as it is built (`poster_card_in`): changed afterwards, it
    /// would count as a new card in every rebuild.
    fn on(&self, i: usize, e: El) -> El {
        let next: Vec<String> = self.next(i).iter().flatten().cloned().collect();
        e.on_shown(move |s: &mut State, visible, _| {
            if visible { for url in &next { s.images.request(&s.handle, url, true); } }
        })
    }
}

fn hover(card: &std::rc::Rc<Card>) -> impl Fn(&mut State, bool, &mut Tx) + 'static {
    // Rc share: this fires on every focus gain and pointer enter, so scheduling the
    // dwell prewarm must not deep-clone the card each time (poll clones once, when the
    // dwell actually expires and the title is prewarmed).
    let card = card.clone();
    move |s, entered, tx| {
        if entered { s.keys.lit = Some(card.clone()); } else if s.keys.lit.as_ref().is_some_and(|c| c.key == card.key) { s.keys.lit = None; }
        if entered && card.tmdb.is_some() {
            let due = tx.clock() + 0.15;
            s.hover = Some((due, card.clone()));
            tx.wake_at(due);
        } else if s.hover.as_ref().is_some_and(|(_, c)| c.key == card.key) {
            s.hover = None;
        }
    }
}

/// Diagnostic stage B page (temporary): the stock theme on a static page — waves backdrop when
/// the background pref/`JASKTV_WAVES` is not off, the wordmark, destination icons + labels at
/// several sizes/weights, and a glass panel (honouring the glass pref). No data, no artwork.
fn stage_b_page(s: &State, w: f32) -> El {
    let mut root = el().key("stage-b").w_full().h_full().fill(c(CANVAS));
    if s.waves_mode() != "off" { root = root.child(waves(s, w, 0.0).inert()); }
    let logo_w = 176.0;
    let logo_h = logo_w * icons::WORDMARK_TALL;
    let wordmark = el().w(logo_w).h(logo_h).clip_corners([0.0; 4])
        .child(icon(&icons::WORDMARK, logo_w).color(c(0xF4F4F4)).pin(Some(0.0), Some((logo_h - logo_w) / 2.0), None, None));
    let mut nav = col().gap(6.0);
    for (ic, name) in [(&icons::HOME, "Home"), (&icons::MOVIE, "Movies"), (&icons::TV, "Shows"), (&icons::LIVE, "Live TV"), (&icons::SERVER, "Library"), (&icons::GEAR, "Settings")] {
        nav = nav.child(row().h(36.0).px(12.0).gap(12.0).items_center().radius(11.0).fill(white(0.08))
            .child(icon(ic, 20.0).color(Color::WHITE))
            .child(label(name, 14.0, 600.0, Color::WHITE))
            .child(label("Diagnostic", 12.0, 400.0, c(DIM))));
    }
    let panel = glass(
        col().padding(20.0).gap(10.0).radius(20.0),
        40.0,
        0.58,
    )
    .child(label("Stage B", 28.0, 750.0, c(INK)))
    .child(label("Theme, fonts, icons and labels — no core, network or images.", 14.0, 400.0, c(DIM)).wrap())
    .child(label("The quick brown fox jumps over the lazy dog 0123456789", 13.0, 500.0, c(0xC8C8C8)).wrap())
    .child(nav);
    root.child(
        col().w_full().pt(48.0).px(32.0).gap(20.0)
            .child(wordmark)
            .child(el().w_full().max_w(560.0).child(panel)),
    )
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    // Astra P0 trace wrap (inert unless enabled): build duration on guard drop, plus the
    // visible-artwork estimate for this build.
    let _trace_guard = crate::trace::Guard::view();
    if crate::trace::enabled() {
        crate::trace::note_visible_bytes(s.images.visible_bytes());
    }
    let root = view_inner(s, cx);
    // An inherited language gives every text leaf a TextCold, defeats Rune's plain reuse and rebuilds every text on
    // each scroll frame. On a computer keep it for an active accessibility client; the textless drag strip carries the
    // tag for trees built without one and for the website, whose page language is on the document element.
    let root = if !cfg!(target_arch = "wasm32") && cx.a11y_active() { root.lang(crate::i18n::tag()) } else { root };
    let root = if !desktop_layout() { root } else {
        let list = s.keys.list.then(|| shortcuts::sheet(s, cx.window_size().0));
        root.children(list).on_any_press(|s: &mut State, button, _, tx| shortcuts::mouse(s, button, tx))
    };
    #[cfg(engine)]
    let root = { let (w, h) = cx.window_size(); root.children(multiview::chooser(s, w, h)) };
    root
}

/// One piece of the app by itself, for a scene of the website's (demo.rs): "sources", the copies of the film it is on, or
/// "watching", what to carry on with.
#[cfg(all(target_arch = "wasm32", feature = "demo"))]
fn scene_part(s: &State, part: &str, w: f32, h: f32) -> El {
    let ground = el().w_full().h_full().fill(c(CANVAS));
    match part {
        "sources" => match s.open.last().and_then(|o| Some((o, o.page.as_ref()?, o.sources?))) {
            Some((o, page, sheet)) => ground.child(sources_sheet(s, &o.card, page, sheet, w, h, 0.0, 0.0)),
            None => ground,
        },
        _ => ground.child(col().w_full().px(20.0).py(20.0).gap(12.0).children(s.watching.iter().take(5).enumerate().map(|(i, item)| keep_watching_row(s, item, i, w - 40.0)))),
    }
}

fn view_inner(s: &State, cx: &mut Cx<State>) -> El {
    s.enter();
    // One generation per build: the image cache stamps slots/visible owners with it, so
    // prune can tell this build's artwork from earlier ones and stale visible owners
    // (elements unmounted without an `on_visible(false)`) are released (see
    // `Images::begin_view`).
    s.images.begin_view();
    s.nav_rows.borrow_mut().clear();
    if s.library.is_some() { crate::startup::mark("app.home.built"); }
    // Cached for `Play::controls_shown` (lib.rs), which can run outside a view build.
    let (w, h) = cx.window_size();
    PLAYER_WINDOW_FITS.store(s.small || player_controls_fit(w, h), std::sync::atomic::Ordering::Relaxed);
    // Automatic Interface size is 100% on Android (phone and TV alike) and in the phone/TV
    // layout previews, matching real Fire TV at its designed 960x540dp: any fit-to-width
    // upscale (screen width / 1500 can be ~1.28 there, and the old forced TV 1.25x) shrinks
    // that viewport and clips the top bar, Settings rows and the sign-in page. An explicit
    // Interface size pref (100/115/130/150) still wins; plain desktop keeps its fit zoom.
    let zoom = if let Some(zoom) = scene_zoom() {
        zoom
    } else if s.prefs.size != 0 {
        s.prefs.size as f32 / 100.0
    } else if forced_phone() || cfg!(target_os = "android") || on_tv() {
        1.0
    } else {
        s.zoom
    };
    // TV renders at native scale: no content zoom by default, so the layout runs in the
    // designed 960x540pt viewport and text/glyphs rasterize 1:1 at density 2. The smaller
    // TV UI comes from the explicit `tv_metrics` tokens at the call sites instead. The
    // debug-only `JASKTV_TV_ZOOM` (0.75..=1.0) may still scale the whole layer for an
    // experimental A/B against the token layout; unset it is exactly 1.0 here. `on_tv()`
    // reads CHROME, which on Android is set below in this same call, so there also accept
    // the not-touch answer the CHROME branch itself uses, engaging from frame one.
    // What pictures are made for (`net::drawn_at`). The first build has the screen's scale without the zoom yet.
    net::set_scale(cx.env().scale.max(zoom));
    WINDOW_WIDTH.store(w.to_bits(), std::sync::atomic::Ordering::Relaxed);
    #[cfg(target_os = "android")]
    let tv_now = on_tv() || !cx.touch_controls();
    #[cfg(not(target_os = "android"))]
    let tv_now = on_tv();
    // Live TV's pages are the desktop's, smaller; the bar over them is drawn as much larger, so it stays as it is.
    let unit = if tv_now && live_pages_shown(s) { 1.0 / tv_metrics::LIVE_ZOOM } else { 1.0 };
    cx.zoom(if tv_now { zoom * tv_debug_zoom() / unit } else { zoom });
    // Focus reveal glides on every TV page, long lists included. Forcing reduced
    // motion on Settings/Library/title/search/personal pages (the old `tv_list`
    // trim) made their reveal instant — the viewport jumped instead of following
    // focus, which is the jank this removes. A held arrow cannot chase the glide
    // indefinitely any more: the arrow gate's repeat ramp in lib.rs spaces accepted
    // steps at ≥60 ms and Rune retargets an in-flight reveal glide per step, and TV
    // focus gains no longer rebuild/reflow the page behind the glide (see
    // `tv_follow`'s `live_only`). The saved Reduce-motion pref still lands
    // everything instantly, exactly as before; the waves read `prefs.reduce_motion`
    // separately in lib.rs, untouched by this.
    cx.reduced_motion(s.prefs.reduce_motion);
    // Arrows/Tab move a white ring between controls and Return presses the one it's on, on every
    // platform (the ring is keyboard-only, so mouse hover/click and touch are unaffected).
    cx.press_on_return();
    cx.focus_ring(2.0, 2.0, Color::WHITE);
    set_glass(s.prefs.glass);
    haptics::set(s.prefs.haptics);
    GLASS_REDUCED_TRANSPARENCY.store(cx.system_reduced_transparency(), std::sync::atomic::Ordering::Relaxed);
    cx.caption_color(Color::WHITE);
    // The desktop sidebar gets narrower as the viewport shrinks; page_start follows its width.
    #[cfg(not(target_os = "android"))]
    {
        // A TV's pages scroll up behind the bar, into its shade (`tv::shade`), and keep clear of it at the top. The bar is
        // drawn smaller where the page is; a title's page has none, and keeps the same room at its own size.
        let tv_page_top = if s.open.is_empty() { TV_BAR_H * unit } else { TV_BAR_H };
        if forced_phone() {
            let [t, _, b, _] = stood_in_insets(w, h);
            set_chrome(Chrome { start: 0.0, header: PHONE_HEADER + t, page_top: PHONE_HEADER + t, foot: PHONE_FOOT + b, compact: true, tv: false, unit: 1.0, bars: [t, b], edge: GAP });
        } else if forced_tv() {
            set_chrome(Chrome { start: TV_INSET * unit, header: TV_BAR_H * unit, page_top: tv_page_top, foot: 0.0, compact: false, tv: true, unit, bars: [0.0; 2], edge: GAP });
        } else {
            let sw = if w < 700.0 { 144.0 } else if w < 900.0 { 168.0 } else if w < 1150.0 || mac() { MAC_SIDEBAR_W } else { SIDEBAR_W };
            let full = s.fullscreen || cx.is_full_screen();
            WINDOW_FULL.store(cx.is_full_screen(), std::sync::atomic::Ordering::Relaxed);
            let edge = if mac() && !full && !cx.is_maximized() { MAC_EDGE } else { GAP };
            #[cfg(target_os = "macos")]
            {
                // A film in the window, and pages without the sidebar, have no wordmark to stand in for.
                let bare = s.play.is_some() || s.show_sign_in || s.welcome_shown();
                let shown = bare || s.mac_buttons.on || s.mac_buttons.fading;
                cx.set_titlebar(rune::Titlebar::new(40.0).traffic_lights(edge + MAC_BUTTONS_AT[0], edge + MAC_BUTTONS_AT[1]).controls(shown));
            }
            let header = if mac() { edge + MAC_HEADER_IN + SEARCH_H + 10.0 } else { DESKTOP_HEADER };
            set_chrome(Chrome { start: edge + sw, header, page_top: 0.0, foot: 0.0, compact: false, tv: false, unit: 1.0, bars: [0.0; 2], edge });
        }
    }
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    if let Some(part) = crate::demo::part() { return scene_part(s, &part, w, h); }
    // Diagnostic stages A/B (temporary): A is the empty CANVAS window only; B a static
    // theme/fonts/icons/labels/wordmark page. No core, network or data in either (see
    // `crate::stage`); C-H fall through to the normal pages below.
    match crate::stage() {
        'a' => return el().w_full().h_full().fill(c(CANVAS)),
        'b' => return stage_b_page(s, w),
        _ => {}
    }
    // A phone browses upright and turns on its side to play.
    #[cfg(target_os = "android")]
    crate::android::set_playing(s.play.is_some());
    if let Some(p) = &s.play {
        #[cfg(target_os = "android")]
        {
            // The player is laid out before the browse CHROME state below, so refresh the TV /
            // phone flags here first: `phone_layout()` / `on_tv()` must reflect this window
            // (Android phone/tablet vs TV, incl. first frame straight into playback).
            let [st, sr, sb, sl] = cx.safe_area();
            let tv = !cx.touch_controls();
            let compact_tv = !tv && (w - sl - sr) < 600.0;
            set_chrome(if compact_tv {
                Chrome { start: 0.0, header: PHONE_HEADER, page_top: PHONE_HEADER, foot: PHONE_FOOT, compact: true, tv, unit: 1.0, bars: [0.0; 2], edge: GAP }
            } else {
                Chrome {
                    start: if tv { TV_INSET } else { 16.0 },
                    header: if tv { TV_BAR_H } else { TOP_BAR },
                    page_top: if tv { TV_BAR_H } else { TOP_BAR },
                    foot: 0.0,
                    compact: false,
                    tv,
                    unit: 1.0,
                bars: [0.0; 2],
                edge: GAP,
            }
            });
        }
        #[cfg(target_os = "android")]
        let (safe, touch) = (cx.safe_area(), cx.touch_controls());
        #[cfg(not(target_os = "android"))]
        let (safe, touch) = (stood_in_insets(w, h), forced_phone());
        if s.small {
            // Nothing of Windows' over so small a picture: it has its own way back and out.
            cx.set_titlebar(rune::Titlebar::new(0.0).controls(false));
            return small::player(s, p, w, h).children(recordings::clash_card(s, w, h));
        }
        // A room has a part of the window of its own, and everything of the player's goes by what is left.
        let (whole, [w, h]) = ([w, h], rooms::picture_room(s, w, h).unwrap_or([w, h]));
        #[cfg(engine)]
        multiview::give_room(s, w / whole[0].max(1.0), h / whole[1].max(1.0));
        let root = player(s, p, w, h, safe, touch).children(if p.streams_open { live::sheet(s, w, h) } else { None }).children(live::banner(s, w))
            .children(recordings::clash_card(s, w, h))
            .children(rooms::bubble(s, safe));
        #[cfg(linked)]
        let root = root.children(s.devices.open.then(|| crate::devices::sheet(s, h, w))).children(typing_popup(s, w));
        // The TV keyboard sits over the room, as it does over any sheet.
        // What a phone's keyboard covers is no place to write in.
        #[cfg(target_os = "android")]
        let below = [safe[0], safe[1], safe[2].max(cx.keyboard_inset()), safe[3]];
        #[cfg(not(target_os = "android"))]
        let below = safe;
        let root = match rooms::side(s, whole[0], whole[1], below) {
            Some(side) => el().key("player-and-room").w_full().h_full().child(el().pin(Some(0.0), Some(0.0), None, None).size(w, h).clip_x().child(root)).child(side),
            None => root,
        };
        let w = whole[0];
        return if s.tv_typing() && on_tv() { root.child(tv::tv_keyboard(s, w)) } else { root };
    }
    #[cfg(target_os = "android")]
    if s.scanning_qr {
        // The camera page keeps the same safe-area insets as the browsed pages (it used to
        // bypass them, so its centred column could sit under a cutout/system bar).
        let [t, r, b, l] = cx.safe_area();
        return el().w_full().h_full().fill(c(0x08080A)).pt(t).pr(r).pb(b).pl(l)
            .child(scan_overlay(s, w - l - r, h - t - b));
    }
    // A phone keeps the pages clear of its camera cutout and system bars (the player still fills the screen).
    #[cfg(target_os = "android")]
    {
        let [t, r, b, l] = cx.safe_area();
        // The keyboard's overlap is measured from the window bottom, so it covers the navigation bar too. While it is
        // up the page ends above it; otherwise a phone's page runs to the bottom edge, under that bar.
        let keyboard = cx.keyboard_inset();
        let (b, below) = if keyboard > b { (0.0, keyboard) } else { (b, 0.0) };
        // Upright on a phone, tabs go along the bottom; on a TV or a wide screen, across the top. A TV is the one
        // without a touch screen, and keeps a wider margin for overscan.
        let tv = !cx.touch_controls();
        // As in the desktop-TV branch above.
        let tv_page_top = if !tv { TOP_BAR } else if s.open.is_empty() { TV_BAR_H * unit } else { TV_BAR_H };
        let mut chrome = if !tv && w - l - r < 600.0 {
            Chrome {
                start: 0.0,
                header: PHONE_HEADER,
                page_top: PHONE_HEADER,
                foot: PHONE_FOOT,
                compact: true,
                tv,
                unit: 1.0,
                bars: [0.0; 2],
                edge: GAP,
            }
        } else {
            Chrome {
                start: if tv { TV_INSET * unit } else { 16.0 },
                header: if tv { TV_BAR_H * unit } else { TOP_BAR },
                page_top: tv_page_top,
                foot: 0.0,
                compact: false,
                tv,
                unit,
                bars: [0.0; 2],
                edge: GAP,
            }
        };
        // Edge to edge, as the Compose app: a phone's pages draw under the status and navigation bars and its own bars
        // move clear of them. A TV reports no bars; any inset it does report stays a plain margin.
        let (top, bottom) = if tv { (t, b + below) } else {
            chrome.bars = [t, b];
            chrome.header += t;
            chrome.page_top += t;
            chrome.foot += b;
            (0.0, below)
        };
        set_chrome(chrome);
        if top + r + bottom + l > 0.0 {
            return el().w_full().h_full().fill(c(CANVAS)).pt(top).pr(r).pb(bottom).pl(l)
                .child(browse(s, w - l - r, (h - top - bottom).max(0.0)));
        }
    }
    browse(s, w, h)
}

/// The shading along the top of a phone or tablet page, so the clock and the header read over a bright poster.
/// `header`: the header is showing, so it runs down behind the wordmark and buttons too (the Compose app's header
/// band). A title's page has no header and only shades the status bar (Compose's `JaskBarScrim`).
fn top_shade(header: bool) -> El {
    let (ink, h, top) = if header { (Color::BLACK, status_bar() + if compact() { 112.0 } else { 88.0 }, 0.9) }
        else { (Color::BLACK, status_bar() + 20.0, 0.82) };
    col().key("top-shade").pin(Some(0.0), Some(0.0), Some(0.0), None).inert()
        .child(el().w_full().h(h / 2.0).gradient(ink.alpha(top), ink.alpha(0.55)))
        .child(el().w_full().h(h / 2.0).gradient(ink.alpha(0.55), ink.alpha(0.0)))
}

/// The top of a page, which moves the window. Over the page, which would otherwise take the press.
fn drag_strip(left: f32) -> El {
    // A textless leaf: carrying the language here leaves every text node plain. The root adds it again when accessibility is active.
    el().key("drag").lang(crate::i18n::tag()).pin(Some(left), Some(0.0), Some(140.0), None).h(header()).window_drag()
}

/// A TV asks for text (devices/view/typing.rs). It goes over every page: while it's up the keys are its own.
fn typing_popup(s: &State, w: f32) -> Option<El> {
    #[cfg(linked)]
    return crate::devices::popup(s, w);
    #[cfg(not(linked))]
    { let _ = (s, w); None }
}

fn browse(s: &State, w: f32, h: f32) -> El {
    // Signing in is optional: the sign-in page only opens on purpose (welcome / Settings), and the
    // welcome only until something is configured (see State::welcome_shown).
    // The height left between the system's bars, which is what a sheet or dialog may fill.
    let clear_h = (h - status_bar() - nav_bar()).max(0.0);
    if s.show_sign_in {
        let page = sign_in::page(s, w, h).tv_scope().child(
            glass_circle(&icons::BACK, &shortcuts::hint(crate::t!("Back"), shortcuts::Do::Close), if on_tv() { 39.0 } else { 46.0 })
                .key("signin-back")
                .absolute(if on_tv() { TV_INSET } else { 20.0 }, if on_tv() { TV_TOP_PAD } else { status_bar() + 20.0 })
                .tv()
                .on_press(|s: &mut State, tx: &mut Tx| s.sign_in_back(tx)),
        ).children(typing_popup(s, w));
        // Its fields are typed with the same keyboard as a page's.
        return if s.tv_keys && on_tv() { page.child(tv::tv_keyboard(s, w)) } else { page };
    }
    if s.welcome_shown() {
        let page = setup::page(s, w, h).children(desktop_layout().then(|| drag_strip(0.0))).tv_scope().children(typing_popup(s, w));
        return if s.tv_keys && on_tv() { page.child(tv::tv_keyboard(s, w)) } else { page };
    }
    // Desktop pages scroll behind the header, all but the Live guide, whose controls and time ruler stay put below it.
    settings::lay_out(w);
    let under_header = desktop_layout() && !s.live_guide_shown();
    let header_height = header();
    // A title's picture begins at the window's top, behind the header.
    let title_open = s.open.last().is_some_and(|o| o.person.is_none());
    // The content viewport starts below whatever header overlays it (`page_header()`
    // is the padding pages add inside their content for that same header, so the two
    // sum to the header height). Only the Live guide on a computer starts below it.
    let viewport_top = browse_viewport_top(header_height, page_header(), under_header);
    let page_height = (h - viewport_top).max(0.0);
    let page = if let Some(open) = s.open.last() {
        match &open.person {
            Some((_, p)) => person_page(s, &open.card, p.as_ref(), w),
            None => title_page(s, open, w, h),
        }
    } else if tv_finding(s) {
        search_page(s, w - tv::FIND_KEYS_W)
    } else if searching(s) {
        search_page(s, w)
    } else if let Some(collection) = s.personal_collection {
        personal_collection_page(s, collection, w)
    } else {
        match s.dest {
            // Diagnostic static stages: Home shows the fixture catalogue page, like Movies/Shows.
            Dest::Home if crate::stage_static_client() => home_page(s, 0, w, h),
            Dest::Home => home_dest_page(s, w, page_height),
            Dest::Movies | Dest::Shows => {
                home_page(s, if s.dest == Dest::Shows { 1 } else { 0 }, w, h)
            }
            Dest::Library => library_page(s, w),
            Dest::Live => live::page(s, w, page_height),
            Dest::Settings => settings::page(s, w),
        }
    };
    let page_dest = s.dest;
    let page_collection = s.personal_collection;
    let page_slot = s.scroll_slot();
    let save_scroll = s.open.is_empty() && s.search_closed();
    let content = if s.dest.is_live_page() && s.open.is_empty() && !searching(s) {
        page // Live owns both scroll axes and keeps its toolbar outside the viewport;
             // wrapping it in the page scroll too would double-scroll the guide (and duplicate
             // the "page" key its own pages carry).
    } else {
        col()
            .key("page")
            .w_full()
            .h_full()
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            // What's gone to stops clear of the header over the page.
            .scroll_margin(header() + 8.0)
            .on_scroll_offset_state(move |s: &mut State, pos, tx| {
                tx.live_only();
                // Scrolling fades the desktop title block; TV bar dimming is computed in
                // lib.rs, and phone headers stay at full opacity so glass is never isolated
                // with no backing shade at the top edge. Unconditional here, even when this
                // route no longer saves scroll.
                s.set_tv_scroll(pos.offset[1]);
                // Ignore a final offset from a route which has just been unmounted.
                if save_scroll && s.open.is_empty() && s.search_closed()
                    && s.dest == page_dest && s.personal_collection == page_collection && s.scroll_slot() == page_slot {
                    if page_collection.is_some() { s.personal_scroll = pos.offset[1]; }
                    else { s.page_scroll[page_slot] = pos.offset[1]; }
                }
            })
            .child(if under_header && !title_open { col().w_full().pt(header_height).child(page) } else { page })
    };
    // Pages keep clear of the phone bottom bar (foot is 0 on desktop/TV/wide layouts).
    let content = content.pb(foot());
    let content = if tv_finding(s) {
        row().w_full().h_full().child(tv::find_keys(s)).child(el().grow(1.0).shrink().min_w(0.0).h_full().child(content))
    } else { content };
    // Settings keeps its list of pages beside the one that's open.
    let content = if s.dest == Dest::Settings && s.open.is_empty() && s.search_closed() && s.personal_collection.is_none() && settings::beside() {
        row().w_full().h_full().child(settings::list(s, header_height, under_header)).child(el().grow(1.0).shrink().min_w(0.0).h_full().child(content))
    } else { content };
    // Keep chrome and the background mounted across navigation. A route owns its whole
    // viewport, so keys reused in other pages cannot spring into unrelated elements.
    let route = if let Some(open) = s.open.last() {
        format!("title-{}", open.card.key)
    } else if searching(s) {
        // Not the field's own key, which is what is gone to by name.
        "search-page".to_string()
    } else if s.dest.is_live_page() {
        format!("live-{}", s.live.route())
    } else if let Some(collection) = s.personal_collection {
        format!("{:?}-{collection:?}", s.dest)
    } else if s.dest == Dest::Settings && !settings::beside() {
        format!("Settings-{:?}", s.settings_page)
    } else {
        format!("{:?}", s.dest)
    };
    // Each routed page is its own directional scope inside the root: arrows search page
    // controls first and only fall out to the top bar/sidebar at a page edge (or from the bar
    // down into the page). This is the explicit page scope that replaces accidental geometry.
    // Focus leaving the page for the TV top bar (Up from the last page stop) returns the
    // page fully to the top: stepwise Up reveal only scrolls far enough to show the
    // focused stop, which can leave the page offset part-way (first row visible, hero
    // and page heading above the fold), and the bar itself sits outside the `"page"`
    // scroll so Rune's focus reveal has nothing to scroll there. One continuous glide
    // to 0 per exit (`scroll_to_glide` with `pre_jump(false)` — `scroll_to_y` would
    // jump instantly and stop any glide; the x is 0 and ignored because `"page"` is
    // vertical-only) — no refire while focus stays in the bar, so no jitter loop —
    // and the offset reports during the glide save into `page_scroll` like any scroll.
    // Re-entering the content (Down reveal) retargets the in-flight glide keeping its
    // speed, and wheel/fling take over from the displayed offset, so the return never
    // fights the user; an instant request (e.g. lib.rs `select` restoring a dest's
    // saved offset) stops the glide and wins, which is the correct precedence.
    // Reduced-motion and instant/settled frames jump directly, by framework design.
    // Exits to anything else (title Back circle, sheets/menus, blur) are not nav
    // stops and never scroll; Live owns its own scroll axes and is skipped.
    let content = el().key(route).pin(Some(0.0), Some(viewport_top), Some(0.0), Some(0.0))
        .transition(rune::Transition::none()).mount_whole().directional_focus()
        .chain_on_focus_within_change(|s: &mut State, within, tx| {
            if nav_exit_returns_to_top(within, on_tv(), s.dest.is_live_page(), tx.focused()) {
                tx.scroll_to_glide("page", 0.0, 0.0, rune::ScrollGlide::new().pre_jump(false));
            } else { tx.live_only(); }
        })
        .child(content);
    #[cfg(not(target_os = "android"))]
    let content = content.clip_rounded(0.0);
    let mut root = el().w_full().h_full().fill(c(CANVAS)).tv_scope();
    if page_waves(s) { root = root.child(waves(s, w, h).live_opacity(&s.waves_opacity).inert()); }
    let mut root = root.child(content);
    if phone_layout() && !on_tv() {
        let header = s.open.is_empty();
        if header || status_bar() > 0.0 { root = root.child(if header && s.dest.is_live_page() { live::top_shade() } else { top_shade(header) }); }
    }
    if nav_bar() > 0.0 {
        root = root.child(el().key("nav-shade").pin(Some(0.0), None, Some(0.0), Some(0.0)).h(nav_bar() + 20.0)
            .gradient(black(0.0), black(0.6)).inert());
    }
    // The top strip moves the window (Windows' caption buttons sit over its right end).
    let mut root = root.child(drag_strip(page_start()));
    #[cfg(not(target_os = "android"))]
    let mut root = if forced_phone() {
        // Phone-layout test override (JASKTV_PHONE=1): same bars() chrome as Android, no sidebar.
        if s.open.is_empty() { bars(s, w, root) } else { root }
    } else if on_tv() {
        // TV layout: top navigation, no sidebar; hidden over a title (it keeps its own Back button).
        if s.open.is_empty() { tv::tv_bars(s, w, root) } else { root }
    } else {
        root.child(desktop_header(s, w)).child(sidebar(s, h))
    };
    #[cfg(target_os = "android")]
    let mut root = if s.open.is_empty() {
        if on_tv() { tv::tv_bars(s, w, root) } else { bars(s, w, root) }
    } else {
        root
    };
    if s.open.is_empty() {
        if let Some(note) = &s.watchlist_note {
            let bottom = 24.0 + foot();
            let notice_base = row().key("watchlist-notice").pin(None, None, Some(20.0), Some(bottom)).gap(12.0)
                .items_center().radius(14.0).px(16.0).py(10.0);
            // Phone live glass; desktop/TV keep the shared neutral glass material.
            let notice = if phone_layout() && !on_tv() && glass_live_available() {
                glass_live(notice_base, 20.0, 0.55)
            } else {
                glass(notice_base, 20.0, if on_tv() { 0.85 } else { 0.55 })
            };
            let notice = notice
                .child(label(note.clone(), 14.0, 500.0, c(INK)).wrap().max_w(260.0))
                // 44pt hit area around the small visual circle (touch/keyboard alike).
                .child(el().key("watchlist-notice-close").size(44.0, 44.0).radius(22.0).center().cursor(Cursor::Pointer)
                    .help("Dismiss").tv().on_press(|s: &mut State| s.watchlist_note = None)
                    .child(el().size(28.0, 28.0).radius(14.0).center().fill(white(0.14)).border(1.0, white(0.2))
                        .child(icon(&icons::CLOSE, 13.0).color(Color::WHITE))));
            root = root.child(notice);
        }
    }
    if !s.open.is_empty() && (cfg!(target_os = "android") || forced_phone() || on_tv()) {
        root = root.child(
            glass_circle(&icons::BACK, &shortcuts::hint(crate::t!("Back"), shortcuts::Do::Close), if on_tv() { tv_metrics::BACK_CIRCLE } else { 46.0 })
                .key(if on_tv() { "title-back" } else { "back" })
                .absolute(page_start() + if on_tv() { tv_metrics::PAGE_CONTENT_INSET } else { 20.0 }, if on_tv() { 24.0 } else { status_bar() + 20.0 })
                .tv()
                .on_press(|s: &mut State, tx: &mut Tx| s.back(tx)),
        );
    }
    if let Some(m) = s.menu {
        // A press anywhere else closes the dropdown.
        root = root
            .child(
                el().key("menu-catch")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .on_press(|s: &mut State| s.menu = None),
            )
            .child(menu(s, m));
    }
    if s.downloads_open {
        let small_layout = cfg!(target_os = "android") || forced_phone() || on_tv();
        // On mobile/TV the trigger only exists while the top/bottom bars are mounted (not over a title page).
        if !small_layout || s.open.is_empty() {
            let width = if on_tv() { tv_metrics::DOWNLOADS_W } else if small_layout { (w - 24.0).clamp(260.0, 460.0) } else { 460.0 };
            root = root
                .child(el().key("downloads-catch").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .on_press(State::close_downloads))
                .child(downloads::panel(s, width, h));
        }
    }
    // Its anchor on a phone or TV is in a header a title's page doesn't have.
    if s.syncing_open && (desktop_layout() || s.open.is_empty()) {
        root = root.child(el().key("syncing-catch").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).on_press(|s: &mut State| s.syncing_open = false))
            .child(syncing::panel(s));
    }
    if s.account_open && (desktop_layout() || s.open.is_empty()) { root = root.child(account_menu(s)); }
    if let Some(p) = manage::files_panel(s, w) { root = root.child(p); }
    if let Some(n) = manage::notice(s, w) { root = root.child(n); }
    if import::is_open(s) { root = root.child(import::panel(s, w, h)); }
    // The show-wide Sources overview sits under the per-episode sheet: shown only while that sheet
    // is closed, so picking an episode (or dismissing its sheet) moves between the two. The season
    // download picker is a mode of this same dialog (`show_season_download_open`), not a second one.
    if let Some(o) = s.open.last() {
        if s.show_sources_open && o.sources.is_none() {
            root = root.child(show_sources_dialog(s, o, w, clear_h, page_start()));
        }
    }
    if let Some(o) = s.open.last() {
        if let (Some(page), Some(sheet)) = (&o.page, o.sources) {
            root = root.child(sources_sheet(s, &o.card, page, sheet, w, clear_h, page_start(), 0.0));
        }
    }
    if let Some(e) = &s.pin_entry {
        root = root.child(pin_pad(e, w));
    }
    if s.asking() { root = root.child(ask_card(s, w)); }
    if let Some(anchor) = &s.tv_hold_ring {
        root = root.child(tv::hold_progress_overlay(anchor, &s.tv_hold_progress));
    }
    if s.tv_context.is_some() {
        root = root.child(if desktop_layout() { context_menu(s) } else { tv::tv_context_menu(s, w, h) });
    }
    // A channel among a search's results lists its streams too, whichever page it was asked from.
    if (s.dest.is_live_page() || searching(s)) && s.open.is_empty() { root = root.children(live::sheet(s, w, clear_h)); }
    root = root.children(live::banner(s, w));
    root = root.children(recordings::clash_card(s, w, h));
    root = root.children(taken_card(s, w));
    #[cfg(linked)]
    let root = root.children(s.devices.open.then(|| crate::devices::sheet(s, clear_h, w))).children(typing_popup(s, w));
    // The room's layer sits over the page and its panels; the TV keyboard stays above the room.
    if s.tv_typing() && on_tv() {
        root.children(rooms::room_layer(s, w, h)).child(tv::tv_keyboard(s, w))
    } else {
        root.children(rooms::room_layer(s, w, h))
    }
}

// ---- family PIN --------------------------------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
pub(crate) enum PinStep { Unlock, New, Confirm(String) }

pub(crate) struct PinEntry { pub step: PinStep, pub digits: String, pub wrong: bool }

impl PinEntry {
    fn open(step: PinStep) -> Option<PinEntry> { Some(PinEntry { step, digits: String::new(), wrong: false }) }
}

/// A digit (or None for delete) from the PIN pad. Four digits finish the step.
fn pin_key(s: &mut State, digit: Option<char>, tx: &mut Tx) {
    let Some(e) = &mut s.pin_entry else { return };
    match digit {
        None => { e.digits.pop(); return; }
        Some(d) if e.digits.len() < 4 => e.digits.push(d),
        Some(_) => {}
    }
    if e.digits.len() < 4 { return; }
    let digits = std::mem::take(&mut e.digits);
    let step = e.step.clone();
    let saved = s.prefs.pin.clone();
    match step {
        PinStep::Unlock if crate::prefs::pin_hash(&digits) == saved => { s.parental_ok = true; s.pin_entry = None; haptics::say(Feel::Done); }
        PinStep::Unlock => { haptics::say(Feel::Refused); if let Some(e) = &mut s.pin_entry { e.wrong = true; } }
        PinStep::New => { if let Some(e) = &mut s.pin_entry { e.step = PinStep::Confirm(digits); e.wrong = false; } }
        PinStep::Confirm(first) if first == digits => {
            s.pin_entry = None;
            s.parental_ok = true;
            s.set_prefs(|p| p.pin = crate::prefs::pin_hash(&digits), tx);
            haptics::say(Feel::Done);
        }
        PinStep::Confirm(_) => { haptics::say(Feel::Refused); if let Some(e) = &mut s.pin_entry { e.step = PinStep::New; e.wrong = true; } }
    }
}

/// Someone is signing in to this account on another device: whoever is here picks the number it shows, which lets it in.
fn ask_card(s: &State, w: f32) -> El {
    let tv = on_tv();
    let inner = (w - if tv { 78.0 } else { 92.0 }).min(if tv { 300.0 } else { 340.0 });
    let words = |t: &str| label(t, if tv { 12.0 } else { 14.0 }, 400.0, c(0xB4B4B4)).wrap().max_w(inner).align(Align::Center);
    let title = |t: String| label(t, if tv { 15.5 } else { 18.0 }, 700.0, c(INK)).wrap().max_w(inner).align(Align::Center);
    let body = col().key("ask-card").w(inner + if tv { 48.0 } else { 56.0 }).padding(if tv { 24.0 } else { 28.0 }).gap(if tv { 14.0 } else { 16.0 }).radius(if tv { 19.0 } else { 22.0 }).items_center();
    // A sheet's dark inside hides the frosting over a dark page, and this one is small enough to do without it.
    let panel = if tv { glass_sheet(body, 32.0, 0.6) } else { crate::components::glass_sidebar(body, 32.0) }.role("dialog");
    let panel = match (&s.ask_note, s.asks.first()) {
        (Some(note), _) => panel.label(crate::t!("Signing in")).lang(crate::i18n::tag()).modal(true, |s: &mut State| s.ask_note = None).child(title(note.clone()))
            .child(main_button("ask-done", crate::t!("OK"), |s, _| s.ask_note = None).tv_first()),
        (None, Some(ask)) => {
            let numbers = row().gap(if tv { 9.0 } else { 10.0 }).children(ask.choices.iter().enumerate().map(|(n, number)| {
                let picked = number.clone();
                el().key(format!("ask-{n}")).w((inner - 20.0) / 3.0).h(if tv { 48.0 } else { 56.0 }).radius(if tv { 12.0 } else { 14.0 }).center().fill(white(0.1)).hover_fill(white(0.22)).cursor(Cursor::Pointer).tv()
                    .on_press(move |s: &mut State, _: &mut Tx| s.answer_ask(Some(picked.clone())))
                    .child(label(format!("{} {}", &number[..3.min(number.len())], &number[3.min(number.len())..]), if tv { 15.0 } else { 17.0 }, 600.0, Color::WHITE))
            }).collect::<Vec<_>>());
            // Closing it answers nothing: it's asked again when the app is next opened, until it runs out.
            panel.label(crate::t!("Signing in")).lang(crate::i18n::tag()).modal(true, |s: &mut State| { s.asks.remove(0); })
                .child(title(crate::tf!("chrome.signInToAccount", "name" => ask.name))).child(words(crate::t!("If that’s you, pick the number it’s showing."))).child(numbers)
                // A stray OK on a remote lets nobody in.
                .child(button("ask-no", crate::t!("It isn’t me"), |s, _| s.answer_ask(None)).tv_first())
        }
        _ => return el(),
    };
    el().key("ask-shade").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(black(0.35)).instant_entrances().center()
        .on_press(|_: &mut State| {}).child(panel.tv_scope())
}

/// A number pad for the PIN: works with a remote's arrows as well as touch, unlike a text field.
/// Keys shrink to the window (a portrait phone at 150% interface size is narrower than the pad).
fn pin_pad(e: &PinEntry, w: f32) -> El {
    // Native TV tokens (was 44..72pt keys, 56pt tall, at the preview scale).
    let tv = on_tv();
    let key_w = if tv { ((w - 78.0) / 3.0).clamp(37.0, 61.0) } else { ((w - 92.0) / 3.0).clamp(44.0, 72.0) };
    let title = match e.step {
        PinStep::Unlock => crate::t!("Enter the family PIN"),
        PinStep::New => crate::t!("Choose a four-digit PIN"),
        PinStep::Confirm(_) => crate::t!("Enter it again"),
    };
    let note = match (&e.step, e.wrong) {
        (PinStep::Unlock, true) => crate::t!("That PIN isn't right. Try again."),
        (PinStep::New, true) => crate::t!("Those didn't match. Choose it again."),
        _ => "",
    };
    let mut dots = row().gap(if tv { 12.0 } else { 14.0 }).h(if tv { 17.0 } else { 20.0 }).items_center();
    for i in 0..4 {
        dots = dots.child(
            el().size(if tv { 12.0 } else { 14.0 }, if tv { 12.0 } else { 14.0 })
                .radius(if tv { 6.0 } else { 7.0 })
                .fill(if i < e.digits.len() {
                    Color::WHITE
                } else {
                    white(0.2)
                }),
        );
    }
    let key = |k: &str, id: String| {
        el().key(id)
            .size(key_w, if tv { 48.0 } else { 56.0 })
            .radius(if tv { 12.0 } else { 14.0 })
            .center()
            .fill(white(0.1))
            .hover_fill(white(0.22))
            .cursor(Cursor::Pointer)
            .child(label(k, if tv { 19.0 } else { 22.0 }, 600.0, Color::WHITE)).feels_down(Feel::Key)
    };
    let mut grid = col().gap(if tv { 9.0 } else { 10.0 });
    for r in 0..4 {
        let mut line = row().gap(if tv { 9.0 } else { 10.0 });
        for c in 0..3 {
            let n = r * 3 + c;
            let b = match n {
                0..=8 => {
                    let d = char::from(b'1' + n as u8);
                    let b = key(&d.to_string(), format!("pin-{d}"))
                        .tv()
                        .on_press(move |s: &mut State, tx: &mut Tx| pin_key(s, Some(d), tx));
                    if n == 0 {
                        b.tv_first()
                    } else {
                        b
                    }
                }
                9 => key(crate::t!("Cancel"), "pin-cancel".into())
                    .tv()
                    .on_press(|s: &mut State| s.pin_entry = None),
                10 => key("0", "pin-0".into())
                    .tv()
                    .on_press(|s: &mut State, tx: &mut Tx| pin_key(s, Some('0'), tx)),
                _ => key("⌫", "pin-back".into())
                    .tv()
                    .on_press(|s: &mut State, tx: &mut Tx| pin_key(s, None, tx)),
            };
            line = line.child(b);
        }
        grid = grid.child(line);
    }
    let panel = glass_sheet(
        col()
            .key("pin-pad")
            .padding(if tv { 24.0 } else { 28.0 })
            .gap(if tv { 14.0 } else { 16.0 })
            .radius(if tv { 19.0 } else { 22.0 })
            .items_center(),
        32.0,
        if tv { 0.6 } else { 0.48 },
    )
    // A modal trap (digit 1 autofocuses via tv_first): arrows cycle the pad, Escape/an outside
    // press cancels entry, and focus returns to whatever opened it.
    .role("dialog").label(crate::t!("Family PIN")).lang(crate::i18n::tag()).modal(true, |s: &mut State| s.pin_entry = None)
    .child(label(title, if tv { 15.5 } else { 18.0 }, 700.0, c(INK)))
    .child(dots)
    .child(label(note, if tv { 11.0 } else { 13.0 }, 500.0, c(0xFF8A8F)).h(if tv { 15.0 } else { 18.0 }))
    .child(grid);
    // Generic sheet scrim: Compose's black .35 (TV keeps its glass tint fallback on the panel).
    el().key("pin-shade")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(black(0.35))
        .instant_entrances()
        .center()
        .on_press(|_: &mut State| {})
        .child(panel.tv_scope())
}

fn parental_rows(s: &State) -> Vec<El> {
    let p = &s.prefs;
    let set = !p.pin.is_empty();
    if set && !s.parental_ok {
        return vec![setting(
            "Locked",
            Some("Enter the family PIN to change these settings"),
            button("parental-unlock", "Unlock", |s, _| {
                s.pin_entry = PinEntry::open(PinStep::Unlock)
            }),
        )];
    }
    let mut pin_buttons = row().gap(8.0).flex_wrap().shrink().child(button(
        "pin-set",
        if set { "Change PIN" } else { "Set PIN" },
        |s, _| s.pin_entry = PinEntry::open(PinStep::New),
    ));
    if set {
        pin_buttons = pin_buttons.child(button("pin-remove", "Remove PIN", |s, tx| {
            s.set_prefs(|p| p.pin.clear(), tx)
        }));
    }
    let mut rows = vec![
        setting_choice(
            "Family PIN",
            Some(if set {
                "A PIN is set. Hidden channels and this section need it."
            } else {
                "Locks hidden channels and this section"
            }),
            pin_buttons,
        ),
        setting(
            "Show hidden channels",
            Some("Hidden categories come back in Live TV until you turn this off"),
            toggle("hidden-unlocked", "Show hidden channels", p.hidden_unlocked, |s, tx| {
                s.set_prefs(|p| p.hidden_unlocked = !p.hidden_unlocked, tx)
            }),
        ),
    ];
    let categories = s.live.categories.clone();
    if categories.is_empty() {
        rows.push(setting(
            "Hidden categories",
            Some("Your playlist’s live categories show here"),
            el().size(1.0, 1.0).on_shown(|s: &mut State, on, _| if on { s.load_categories(); }),
        ));
    }
    for (i, name) in categories.into_iter().enumerate() {
        let on = p.hidden.contains(&name);
        let flip = name.clone();
        let t = el()
            .key(format!("toggle-hide-{i}"))
            .label(format!("Hide {name}"))
            .w(44.0)
            .h(26.0)
            .radius(13.0)
            .cursor(Cursor::Pointer)
            .fill(if on { white(0.9) } else { white(0.14) })
            .border(1.0, white(0.12))
            .tv().focus_fill(if on { black(0.18) } else { white(0.16) })
            .on_press(move |s: &mut State, tx: &mut Tx| {
                let name = flip.clone();
                s.set_prefs(
                    move |p| {
                        if let Some(at) = p.hidden.iter().position(|n| *n == name) {
                            p.hidden.remove(at);
                        } else {
                            p.hidden.push(name);
                        }
                    },
                    tx,
                );
            })
            .child(
                el().size(20.0, 20.0)
                    .radius(10.0)
                    .absolute(if on { 21.0 } else { 3.0 }, 3.0)
                    .fill(if on { c(0x111111) } else { white(0.85) }),
            );
        rows.push(setting(&format!("Hide {name}"), None, t));
    }
    rows
}

// ---- TV keyboard -------------------------------------------------------------------------------------------------

/// One flat colour per 2 px cell (behind a page section, which is how a page uses it), so Rune runs it once a cell and
/// only when it moves.
const WAVES_WGSL: &str = r#"
// rune-cells: 2
fn bayer2(a0: vec2<f32>) -> f32 { let a = floor(a0); return fract(a.x / 2.0 + a.y * a.y * 0.75); }
fn bayer8(a: vec2<f32>) -> f32 { return bayer2(0.25 * a) * 0.0625 + bayer2(0.5 * a) * 0.25 + bayer2(a); }
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let xy = in.uv * u_rune.size * u_rune.scale;
    // Behind one section of a page (params[0].z, the window's height) the pattern keeps the window's scale however
    // tall the section is, and has no foot of its own to dim towards.
    let section = u_rune.params[0].z;
    var view = u_rune.size * u_rune.scale;
    if (section > 0.0) { view = vec2<f32>(view.x, section * u_rune.scale); }
    var time = u_rune.params[0].x;
    if (time < 0.0) { time = u_rune.time; }
    let cell = floor(xy / 2.0);
    let p = cell * 2.0 / view.y;
    let q = p * 2.2 + 0.45 * vec2<f32>(sin(p.y * 2.6 + time * 0.2), cos(p.x * 2.1 - time * 0.16));
    let field = sin(q.x * 1.9 + time * 0.12) + sin(q.y * 2.7 - time * 0.1) + sin((q.x + q.y) * 1.3 + time * 0.07)
        + sin(length(q - vec2<f32>(1.6, 0.9)) * 3.1 - time * 0.17);
    let tone = min(3.0, floor(clamp(field * 0.125 + 0.5, 0.0, 1.0) * 3.0 + bayer8(cell)));
    var ink = u_rune.params[1];
    if (tone >= 0.5) { ink = u_rune.params[2]; }
    if (tone >= 1.5) { ink = u_rune.params[3]; }
    if (tone >= 2.5) { ink = u_rune.params[4]; }
    var dim = 0.0;
    if (section <= 0.0) { dim = 0.6 * smoothstep(0.25, 1.0, xy.y / view.y); }
    return rune_from_srgb(vec4<f32>(ink.rgb * u_rune.params[0].y * (1.0 - dim), 1.0));
}
"#;

/// Whether the waves take the low-resolution CPU-tile path instead of the WGSL element
/// shader: TV layouts and Android arm32 (Fire TV). There the element shader isolates its
/// subtree into a viewport-sized offscreen target, shades it, and composites it back —
/// three fullscreen passes per tick, the middle one running 5 trigs + length + bayer8 +
/// a per-channel pow (sRGB targets blend in linear light) over every visible pixel on a
/// weak GPU. The tile path (lib.rs `waves_tile_bytes`) computes one 480x270 frame on the
/// CPU (~4 device px per texel) and shows it mirror-wrapped with nearest sampling, so a
/// tick is one image upload plus the ordinary flat scene draw. Desktop and arm64 Android
/// keep the original shader and look exactly as before. Off is unaffected (flat canvas,
/// no tile is ever generated or shown).
pub(crate) fn waves_pixels_path() -> bool {
    (on_tv() || tv_layout() || cfg!(all(target_os = "android", target_arch = "arm"))) && !forced_phone()
}

/// `JASKTV_WAVES` (off, still, clock or live) overrides the Animated background setting, for measuring.
pub fn waves_env() -> Option<&'static str> {
    static MODE: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| {
        #[cfg(not(target_arch = "wasm32"))]
        let env = std::env::var("JASKTV_WAVES").ok();
        #[cfg(target_arch = "wasm32")]
        let env: Option<String> = None;
        env.and_then(|m| ["off", "still", "clock", "live"].into_iter().find(|k| *k == m))
    })
}

// ---- glass ----------------------------------------------------------------------------------------------------


/// The desktop app's moving background: dithered waves in four tones of the current art's colour.
/// `w` is the window width in points, used only to size one tile of the TV/arm32 CPU-tile path.
/// `section` is the window's height when the waves fill one section of a page, or 0 when they fill the window.
fn waves(s: &State, w: f32, section: f32) -> El {
    let mode = s.waves_mode();
    // Off: the plain page canvas, not pure black, so the background reads clean.
    if mode == "off" { return el().key("waves").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(c(CANVAS)); }
    // TV / Android arm32: no shader is compiled or loaded at all. One 480x270 tile,
    // mirror-wrapped over the element in screenful-sized tiles (16:9, matching the tile)
    // and sampled nearest-neighbour, so the 4 device-px texels stay crisp blocks and the
    // 4-tone dither quantization survives (bilinear would blend tones into a gradient).
    // Mirroring keeps the pattern continuous across tile seams with no period math.
    // poll() regenerates the tile at a capped cadence via `Pixels::set` (no tree rebuild).
    // Stage B keeps the shader: its poll returns before any tile generation runs, and it
    // is a static diagnostic page rather than the path being measured on the real pages.
    if waves_pixels_path() && crate::stage() != 'b' {
        let tile_w = if w.is_finite() && w > 0.0 { w } else { 1067.0 };
        return el().key("waves").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(c(CANVAS))
            .pixels_wrap(&s.waves_pixels, [0.0, 0.0, tile_w, tile_w * 9.0 / 16.0], PixelsWrap::Mirror)
            .image_filter(ImageFilter::Nearest);
    }
    let shader = CHROME_STATE.with(|s| { let spec = &s.waves;  ElementShader::new(spec) });
    // Reduce motion: never take the frame-clock path — `with_clock` feeds `u_rune.time` (the
    // `-1.0` sentinel in the shader), which advances regardless of `waves_time`. Use the
    // `waves_time` live value instead, which lib.rs holds still under Reduce motion.
    let shader = if mode == "clock" && !s.prefs.reduce_motion { shader.with_clock().uniform_f32(-1.0) } else { shader.live_f32(&s.waves_time) };
    let gain = 0.72;
    let shader = shader.uniform_f32(gain).uniform_f32(section).uniform_f32(0.0)
        .live_vec4(&s.inks[0]).live_vec4(&s.inks[1]).live_vec4(&s.inks[2]).live_vec4(&s.inks[3]);
    el().key("waves").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(Color::BLACK).shader(shader)
}

/// The open dropdown, under its button. The genre menu is multi-select (it stays open while
/// genres are toggled; "All genres" clears and closes) and scrolls when it would overflow.
fn menu(s: &State, m: &'static str) -> El {
    let slot = s.filter_slot();
    let options: Vec<(String, Option<usize>, bool)> = match m {
        "sort" => (0..4).map(|i| (sort_label(i).to_string(), None, s.cur_sort() == i as u8)).collect(),
        _ => {
            // The cached filterable pass (State::genre_menu) serves both the total and the
            // per-genre counts; toggling a genre above does not rebuild it (counts are
            // pre-genre-filter), so the open menu re-renders from the cache.
            let (total, counts) = s.genre_menu();
            std::iter::once((crate::t!("All genres").to_string(), Some(total), s.cur_genres().is_empty()))
                .chain(counts.iter().map(|(g, n)| { let on = s.cur_genres().contains(g); (g.clone(), Some(*n), on) })).collect()
        }
    };
    let width = if m == "sort" { 220.0 } else { 248.0 };
    let any_on = options.iter().any(|(_, _, on)| *on);
    // A modal anchored popover: focus traps inside while it is open, Escape/outside-press dismisses
    // (clearing `s.menu`), and opening puts focus on the selected option (or the first) so a remote
    // lands in the menu and dismissal restores focus to the dropdown button.
    glass_menu(col().key(format!("menu-{m}")).anchored(format!("dd-{m}"), Side::Bottom, Align::Start, 6.0).w(if on_tv() { width + tv_metrics::MENU_EXTRA_W } else { width }).max_h(if on_tv() { tv_metrics::MENU_MAX_H } else { 380.0 })
        .scroll(ScrollSpec::default()).padding(6.0).radius(14.0), 24.0, if on_tv() { 0.86 } else { 0.55 }).box_shadow(rune::Shadow::core_animation(0.0, 10.0, 15.0, black(0.45)))
        .role("menu").modal(true, |s: &mut State| s.menu = None).directional_focus()
        .children(options.into_iter().enumerate().map(move |(i, (l, count, on))| {
            // The genre this row toggles is its own label (options are built in genre-counts
            // order above); capture it instead of recomputing the genre counts on every press.
            let genre = l.clone();
            let mut row_el = row().key(format!("opt-{m}-{i}")).w_full().h(if on_tv() { tv_metrics::MENU_ROW_H } else if compact() { TOUCH } else { 34.0 }).px(12.0).radius(if on_tv() { 10.0 } else { 9.0 }).items_center().gap(if on_tv() { 7.0 } else { 8.0 }).cursor(Cursor::Pointer)
                .fill(if on { white(0.14) } else { white(0.0) }).hover_fill(white(0.1))
                // Inner ring: the rows are flush-stacked inside the panel, like the
                // player speed/tracks rows, so an outside ring would spill over
                // the neighbouring rows and the panel edge.
                .tv().tv_inner_ring().on_choose(move |s: &mut State| {
                    if m == "sort" { s.sorts[slot] = i as u8; s.menu = None; }
                    else if i == 0 { s.genres[slot].clear(); s.menu = None; }
                    else {
                        match s.genres[slot].iter().position(|x| x == &genre) {
                            Some(pos) => { s.genres[slot].remove(pos); }
                            None => s.genres[slot].push(genre.clone()),
                        }
                        s.menu = Some("genre");
                    }
                });
            row_el = row_el.child(label(l, if on_tv() { tv_metrics::CHIP_LABEL } else { 13.0 }, if on { 600.0 } else { 500.0 }, Color::WHITE).grow(1.0).shrink());
            if let Some(n) = count { row_el = row_el.child(label(n.to_string(), if on_tv() { tv_metrics::CONTROL_LABEL_SM } else { 11.0 }, 500.0, white(0.55)).shrink()); }
            if on { row_el = row_el.child(icon(&icons::CHECK, if on_tv() { 12.0 } else { 14.0 }).color(Color::WHITE)); }
            if on || (!any_on && i == 0) { row_el = row_el.autofocus(); }
            row_el
        }))
}

/// A card's or an episode's menu on a computer: at the pointer, or under it when a key opened it. A TV and a phone have
/// [`tv::tv_context_menu`].
fn context_menu(s: &State) -> El {
    let Some(ctx) = s.tv_context.as_ref().filter(|c| !c.actions.is_empty()) else { return el() };
    let menu = col().key("context-menu").w(CONTEXT_MENU_W).padding(6.0).radius(12.0);
    let menu = match ctx.at {
        Some([x, y]) => menu.anchored_rect([x, y, 0.0, 0.0], Side::Bottom, Align::Start, 2.0),
        None => menu.anchored(ctx.trigger.clone(), Side::Bottom, Align::Start, 6.0),
    };
    glass_menu(menu, 24.0, 0.55).box_shadow(rune::Shadow::core_animation(0.0, 10.0, 15.0, black(0.45)))
        .role("menu").modal(true, |s: &mut State| s.dismiss_tv_context()).directional_focus()
        .children(ctx.actions.iter().enumerate().map(|(i, action)| {
            let (glyph, caption) = tv::context_action(s, action);
            let act = action.clone();
            let line = row().key(format!("ctx-{i}")).w_full().h(32.0).px(10.0).gap(10.0).radius(8.0).items_center().cursor(Cursor::Pointer)
                .fill(white(0.0)).hover_fill(white(0.12)).tv().tv_inner_ring()
                .on_press(move |s: &mut State, tx: &mut Tx| s.activate_tv_context(act.clone(), tx))
                .child(icon(glyph, 15.0).color(white(0.8)))
                .child(label(caption, 13.0, 500.0, Color::WHITE).truncate().shrink());
            if i == 0 { line.autofocus() } else { line }
        }))
}
const CONTEXT_MENU_W: f32 = 240.0;

fn sort_label(i: usize) -> &'static str { match i { 0 => crate::t!("Recently added"), 1 => crate::t!("A–Z"), 2 => crate::t!("Newest"), _ => crate::t!("Top rated") } }

// The filterable/sorted listings behind the genre menu, the Library grid, search and the
// personal collections are cached in `State` (see `ListingCache` and the `compute_*` passes
// in lib.rs): a rebuild reuses the last listing's `Rc` payload, and the pure passes there
// reproduce the old per-build filter/sort/count passes exactly (pinned by lib.rs tests).
// Every input (source revision, scope, type, toggles, genres, sort, genre-match pref) is
// part of the cache key, read fresh from `State` each build, so a change recomputes once
// and no view can go stale.

/// The genre dropdown's button text: all, the one genre, or the first plus how many more.
fn genre_button_label(s: &State) -> String {
    let selected = s.cur_genres();
    match selected.len() {
        0 => crate::t!("All genres").to_string(),
        1 => selected[0].clone(),
        n => format!("{} +{}", selected[0], n - 1),
    }
}

/// A chip that opens a dropdown. The sort chip carries the sort icon; the genre chip says it multi-selects.
fn dropdown(s: &State, m: &'static str, text_: String) -> El {
    let open = s.menu == Some(m);
    let mut btn = row().key(format!("dd-{m}")).h(if on_tv() { tv_metrics::DROPDOWN_H } else if compact() { TOUCH } else { 32.0 }).pl(if on_tv() { 15.0 } else { 14.0 }).pr(if on_tv() { 12.0 } else { 10.0 }).gap(if on_tv() { 4.0 } else { 5.0 }).radius(if on_tv() { 20.0 } else if compact() { TOUCH / 2.0 } else { 16.0 }).items_center().cursor(Cursor::Pointer)
        .fill(if open { white(0.2) } else { white(0.1) }).hover_fill(white(0.18))
        .help(if m == "sort" { crate::t!("Sort") } else { crate::t!("Filter by genre (several selected)") }).label(if m == "sort" { crate::t!("Sort") } else { crate::t!("Filter by genre (several selected)") }).role("button")
        .tv().on_press(move |s: &mut State| s.menu = if s.menu == Some(m) { None } else { Some(m) });
    if m == "sort" { btn = btn.child(icon(&icons::SORT, if on_tv() { 13.0 } else { 15.0 }).color(Color::WHITE)); }
    btn.child(label(text_, if on_tv() { tv_metrics::CHIP_LABEL } else { 13.0 }, 600.0, Color::WHITE).truncate().shrink()).child(label("▾", if on_tv() { tv_metrics::CONTROL_LABEL_SM } else { 11.0 }, 600.0, white(0.8)))
}

fn message(m: &str) -> El {
    col().w_full().h(600.0).center().child(label(m, 16.0, 400.0, c(DIM)).wrap().max_w(340.0))
}

// ---- sidebar --------------------------------------------------------------------------------------------------

const SEARCH_H: f32 = 42.0;
/// The room Live TV's title takes in the desktop header, before its tabs.
const LIVE_TITLE: f32 = 150.0;
/// How far left those tabs go to be where the title was: over it and the gap after it.
pub(crate) const LIVE_TABS_SLIDE: f32 = LIVE_TITLE + 16.0;
/// Whether the header has Live TV's tabs now.
pub(crate) fn live_header_tabs(s: &State) -> bool { live::header_tabs(s) }
const WATCH_H: f32 = 58.0;

#[cfg(not(target_os = "android"))]
fn desktop_header(s: &State, w: f32) -> El {
    // No wordmark here: it lives at the top of the glass sidebar (see `sidebar`).
    let tabs = live::header_tabs(s);
    let title = row().shrink().min_w(0.0).items_center().gap(12.0);
    let mut title = if tabs { title.w(LIVE_TITLE) } else { title.grow(1.0) };
    let searching = searching(s);
    if !s.open.is_empty() || searching || s.personal_collection.is_some() {
        title = title.child(glass_circle(&icons::BACK, &shortcuts::hint(crate::t!("Back"), shortcuts::Do::Close), 36.0).key("header-back")
            .focusable(true).press_on_return().on_press(move |s: &mut State, tx: &mut Tx| {
                shortcuts::step_back(s, tx);
            }));
    }
    let heading = if let Some(open) = s.open.last() { open.card.title.as_str() }
        else if searching { crate::t!("Search") }
        else if let Some(collection) = s.personal_collection { collection.label() }
        else { s.dest.label() };
    // Destination pages carry their nav icon beside the title; title/search/collection pages don't.
    let dest_page = s.open.is_empty() && !searching && s.personal_collection.is_none();
    // A title's own page has its name in the picture.
    if dest_page {
        title = title.child(dest_heading(dest_icon(s.dest), s.dest.label()));
    } else if s.open.last().is_none_or(|o| o.person.is_some()) {
        title = title.child(page_heading(heading).truncate().shrink());
    }
    let available = (w - page_start() - 32.0).max(0.0);
    // Less the account and downloads buttons, which came later: in a small window search gives way to them, not the title.
    let search_width = (available * 0.43 - 2.0 * (SEARCH_H + 10.0)).clamp(110.0, 400.0);
    // The sidebar has the places to go to; here is what can be done anywhere, and what is going on.
    // Devices, downloads and whoever watches are always there, in that order, as on a phone and a TV.
    let going_on: Vec<El> = [syncing::button(s, SEARCH_H), header_streaming(s)].into_iter().flatten().collect();
    let buttons_w = 52.0 + 2.0 * (SEARCH_H + 10.0) + going_on.len() as f32 * 90.0;
    let mut tools = row().gap(10.0).items_center().child(el().w(search_width).shrink().child(search_field(s, search_width))).children(going_on);
    #[cfg(linked)]
    if crate::devices::linked() && crate::stage() == 'h' {
        tools = tools.child(crate::components::glass_circle_around(icon(&icons::DEVICES, SEARCH_H * 0.48).color(c(0xF4F1ED)).live_opacity(&s.desktop_header_opacity), &shortcuts::hint(crate::t!("Devices"), shortcuts::Do::Devices), SEARCH_H, true).label(crate::t!("Devices")).key("nav-devices")
            .focusable(true).press_on_return().on_press(|s: &mut State| crate::devices::show(s, None))
            .children(devices_badge(s)));
    }
    tools = tools.child(header_downloads(s)).child(account_button(s, SEARCH_H));
    // Scrolling down fades the destination title/back block fully to 0 (see
    // `sync_desktop_header`); search and the buttons beside it only dim, and of those only what is on the
    // glass: glass that is seen through a little has its blur seen through as well, and the page is sharp behind it.
    // At exact 0 Rune's own hit/focus gates ignore the faded subtree, so the invisible
    // back circle cannot intercept clicks and focus skips it; no rebuild/inert needed.
    // The sidebar stays opaque glass, and `window_drag` on the row still moves the window.
    // Live TV's tabs are beside the title, and take its place as it goes (`sync_header_opacity`), or where a small window
    // has no room for both. They dim with search, except under the pointer.
    let titled = !tabs || available - search_width - buttons_w >= LIVE_TITLE + 16.0 + 210.0 + 16.0;
    let tabs = tabs.then(|| {
        let t = live::tabs(s, 17.0, 12.0, SEARCH_H).live_opacity(&s.live_tabs_opacity)
            .on_hover_change(|s: &mut State, on: bool, tx: &mut Tx| { s.live.tabs_over = on; s.sync_desktop_header(); tx.live_only(); });
        // Words alone can't be read over a photo. Beside them, not round them: their opacity would be a layer with no page to blur.
        let glass = glass_live(el().pin(Some(-5.0), Some(0.0), Some(-5.0), Some(0.0)).radius(SEARCH_H / 2.0), 16.0, 0.55).live_opacity(&s.live_tabs_glass).inert();
        let t = el().h(SEARCH_H).child(glass).child(t);
        if titled { t.live_offset(s.live_tabs_offset.smooth(rune::Spring::new(0.28, 0.0))) } else { t }
    });
    let spare = tabs.is_some().then(|| el().grow(1.0));
    let bar = row().key("desktop-header").pin(Some(page_start() + content_inset()), Some(if mac() { edge() + MAC_HEADER_IN } else { 38.0 }), Some(if mac() { edge().max(16.0) } else { 16.0 }), None).h(SEARCH_H)
        .items_center().gap(16.0).window_drag().directional_focus()
        .children(titled.then(|| title.h(SEARCH_H).live_opacity(&s.desktop_header_title_opacity)))
        .children(tabs).children(spare)
        .child(tools.h(SEARCH_H));
    el().key("desktop-header-layer").pin(Some(0.0), Some(0.0), Some(0.0), None).h(header() + 18.0)
        .child(bar)
}

#[cfg(not(target_os = "android"))]
fn sidebar(s: &State, h: f32) -> El {
    const SPACE: f32 = 4.0;
    const HEADING: f32 = 34.0;
    // The brand block at the surface's top, centred on the header row's height (38 + SEARCH_H / 2
    // once the top padding is in); its height comes off the available space before anything else.
    let brand_h = if mac() { MAC_HEADER_IN + SEARCH_H + 8.0 } else { 64.0 };
    let gap = edge();
    let available = (h - edge() - gap - brand_h - SPACE).max(0.0);
    // Fit algebra (available already excludes the brand block): the five nav rows and the
    // footer Settings row (same `nav` height) are core and must always fit; the Keep watching
    // heading/rows take only what is left, and the vertical padding shrinks with the slack
    // instead of being spent twice. `core` is every other height: 6 list spacers and the footer's gap.
    let core = SPACE * 6.0 + SPACE;
    let nav = ((available - core - 16.0) / 7.0).clamp(20.0, 44.0);
    let fixed = 7.0 * nav + core;
    let pad = ((available - fixed) / 4.0).clamp(0.0, 14.0);
    let room = available - fixed - 2.0 * pad;
    let mut bar = crate::components::glass_sidebar(col().key("sidebar").pin(Some(gap), Some(edge()), None, Some(gap)).w(page_start() - gap).radius(20.0), 24.0)
        .px(10.0).pb(pad).pt(if mac() { 0.0 } else { pad }).directional_focus();
    let logo_width = (page_start() - gap - 32.0).clamp(96.0, if mac() { icons::WORDMARK_W[0] } else { 140.0 });
    let logo_height = logo_width * icons::WORDMARK_TALL;
    let logo = el().w(logo_width).h(logo_height).clip_corners([0.0; 4])
        .child(icon(&icons::WORDMARK, logo_width).color(c(0xF4F4F4))
            .pin(Some(0.0), Some((logo_height - logo_width) / 2.0), None, None));
    let buttons = mac() && s.mac_buttons.on && !s.fullscreen;
    let glass = buttons.then(|| glass_live(el().key("buttons-glass").pin(Some(0.0), Some(MAC_HEADER_IN + (SEARCH_H - 34.0) / 2.0), None, None).w(80.0).h(34.0).radius(17.0), 7.0, 0.4).inert());
    let brand = row().key("sidebar-brand").w_full().h(brand_h).center().child(logo).children(glass)
        // Only that it came: on a button the pointer is the system's, and looks gone from here (`State::poll_mac_buttons`).
        .on_hover_change(|s: &mut State, on: bool, tx: &mut Tx| { if on && cfg!(target_os = "macos") { s.mac_buttons.show(tx); } });
    bar = bar.child(if mac() { brand.pt(MAC_HEADER_IN).pb(8.0).window_drag() } else { brand }).child(el().h(SPACE));
    for (i, d) in Dest::ALL.iter().copied().enumerate() {
        let selected = d == s.dest && s.search_closed() && s.open.is_empty();
        // Greyed out where there's nothing in it and nothing can be added here. On a computer, this is where it's added.
        let greyed = d == Dest::Library && !s.library_available() && !s.keeps_library();
        let ic = match d { Dest::Home => &icons::HOME, Dest::Movies => &icons::MOVIE, Dest::Shows => &icons::TV, Dest::Live => &icons::LIVE, Dest::Library => &icons::SERVER, Dest::Settings => &icons::GEAR };
        let mut nav = row().key(format!("nav-{i}")).w_full().h(nav).radius(11.0).px(10.0).gap(10.0).items_center()
            .fill(if selected { white(0.15) } else { white(0.0) })
            .hover_fill(if greyed { white(0.0) } else if selected { white(0.17) } else { white(0.08) })
            .cursor(if greyed { Cursor::Default } else { Cursor::Pointer })
            .help(if greyed { crate::t!("No media server available").to_string() } else { shortcuts::key_of(shortcuts::Do::Page(d)) })
            .child(icon(ic, 20.0).color(if greyed { white(0.35) } else if selected { Color::WHITE } else { c(0xB0B0B0) }))
            .child(label(d.label(), 14.0, if selected { 650.0 } else { 500.0 }, if greyed { white(0.4) } else if selected { Color::WHITE } else { c(0xC8C8C8) }).truncate().shrink());
        if !greyed {
            // Cold-entry focus is asked for once at startup (ready.update); no autofocus here,
            // or any focus loss inside the page would recapture the next arrow into the sidebar.
            nav = nav.tv().on_press(move |s: &mut State, tx: &mut Tx| s.select(d, tx));
        }
        bar = bar.child(nav).child(el().h(SPACE));
    }
    // Keep playback within reach on every destination, including Home.
    if !s.watching.is_empty() && room >= HEADING {
        // Pictures where at least one fits, as wide as the sidebar; a small window has rows.
        let across = page_start() - gap - 20.0;
        let picture_h = across * 9.0 / 16.0;
        let pictures = across >= 140.0 && room - HEADING >= picture_h;
        let (each, between) = if pictures { (picture_h, 10.0) } else { (WATCH_H, SPACE) };
        let fits = ((room - HEADING + between) / (each + between)).floor().max(0.0) as usize;
        let mut heading = row().w_full().h(HEADING).pl(12.0).items_center().justify_between()
            .child(label(crate::t!("Continue watching"), 12.5, 600.0, white(0.6)).truncate().shrink());
        if s.watching.len() > fits {
            let more = s.watching.len() - fits;
            heading = heading.child(el().key("watching-more").h(28.0).px(10.0).radius(14.0).center()
                .fill(white(0.08)).hover_fill(white(0.16)).cursor(Cursor::Pointer).no_focus_ring().focus_fill(white(0.16))
                .help(crate::t!("Continue watching on Home")).label(crate::t!("Continue watching on Home")).focusable(true).press_on_return()
                .tv().on_press(move |s: &mut State, tx: &mut Tx| {
                    s.select(Dest::Home, tx);
                    s.open_personal_collection(PersonalCollection::Watching, tx);
                })
                .child(label(crate::tp!("chrome.moreCount", more as u64), 12.0, 600.0, c(0xE8E8E8))));
        }
        bar = bar.child(heading);
        for (i, w) in s.watching.iter().take(fits).enumerate() {
            if i > 0 { bar = bar.child(el().h(between)); }
            bar = bar.child(if pictures { keep_watching_picture(s, w, i, across) } else { keep_watching_row(s, w, i, across) });
        }
    }
    let on = s.dest == Dest::Settings && s.search_closed() && s.open.is_empty();
    let settings_row = row().key("nav-settings").w_full().h(nav).radius(11.0).px(10.0).gap(10.0).items_center()
        .fill(if on { white(0.17) } else { white(0.0) }).hover_fill(if on { white(0.17) } else { white(0.08) }).cursor(Cursor::Pointer)
        .help(shortcuts::key_of(shortcuts::Do::Page(Dest::Settings))).on_press(|s: &mut State, tx: &mut Tx| s.select(Dest::Settings, tx))
        .child(icon(&icons::GEAR, 20.0).color(if on { Color::WHITE } else { c(0xB0B0B0) }))
        .child(label(crate::t!("Settings"), 14.0, if on { 600.0 } else { 500.0 }, if on { Color::WHITE } else { c(0xC8C8C8) }).grow(1.0))
        .children(s.updates.newer().is_some().then(update_dot));
    bar.child(el().grow(1.0)).child(settings_row.tv())
}

/// The dot on the header's Devices: green while the other devices can play from this PC, or this one has a home server;
/// orange when that one turned it away, which the list says more of.
pub(crate) fn server_dot(s: &State) -> Option<u32> {
    let shared = s.keeps_library() && s.pc.as_ref().is_some_and(|p| p["shared"] == true && p["account"] == true);
    match s.server {
        ServerState::Refused(_) => Some(0xF2A65A),
        ServerState::Connected(_) => Some(0x7BD88F),
        _ => shared.then_some(0x7BD88F),
    }
}

/// What Devices' button wears: the face of whoever watches on another device, else how the server is.
#[cfg(linked)]
pub(super) fn devices_badge(s: &State) -> Option<El> {
    if let Some(on) = crate::devices::elsewhere(s) {
        let me = s.profile().filter(|_| on.mine);
        return Some(el().key("devices-watching").pin(None, Some(-4.0), Some(-4.0), None).size(22.0, 22.0).radius(11.0).center().fill(c(CANVAS))
            .child(profile_face(me.map_or(on.name.as_deref().unwrap_or(""), |p| &p.name), me.map_or(on.colour, |p| p.colour), 18.0)));
    }
    server_dot(s).map(|hue| el().pin(None, Some(1.0), Some(1.0), None).size(10.0, 10.0).radius(5.0).fill(c(hue)).border(2.0, c(CANVAS)))
}

/// Colours a profile can have. White reads on all of them.
const PROFILE_COLOURS: [u32; 8] = [0xB4533E, 0x3F6BB0, 0x3E7D5A, 0x7A57B4, 0xA3742A, 0x2C7D88, 0xAE4973, 0x5F6672];

/// A profile's mark: the first letter of its name on its colour.
pub(crate) fn profile_face(name: &str, colour: usize, size: f32) -> El {
    let face = el().size(size, size).radius(size / 2.0).center().fill(c(PROFILE_COLOURS[colour % PROFILE_COLOURS.len()]));
    match name.trim().chars().next() {
        Some(l) => face.child(label(l.to_uppercase().to_string(), size * 0.46, 700.0, Color::WHITE)),
        None => face.child(icon(&PERSON, size * 0.56).color(Color::WHITE)),
    }
}

/// Who is watching, and the way to the account. Its gold ring is Premium's. On a phone and a TV it is the way to Settings
/// too, in the place the gear had, and goes by its key.
fn account_button(s: &State, size: f32) -> El {
    let face = match s.profile().filter(|p| !p.name.is_empty() || s.profiles.len() > 1) {
        Some(p) => profile_face(&p.name, p.colour, size - 12.0),
        None => icon(&PERSON, size * 0.5).color(c(0xF4F1ED)),
    };
    let (key, help) = if desktop_layout() { ("nav-account", crate::t!("Profiles and account")) } else { ("nav-settings", crate::t!("Profiles and settings")) };
    // A phone's help ghosted after a tap.
    let button = crate::components::glass_circle_around(face.live_opacity(&s.desktop_header_opacity), &if compact() { String::new() } else { shortcuts::hint(help, shortcuts::Do::Account) }, size, true).label(help).key(key)
        .on_press(|s: &mut State, tx: &mut Tx| { s.account_open = !s.account_open; s.profile_edit = None; if s.account_open { s.load_account_devices(); s.load_profiles(); } tx.instant(); });
    // On a computer Settings has a line of its own, which says it.
    let button = button.children((!desktop_layout() && s.updates.newer().is_some()).then(|| update_dot().pin(None, Some(1.0), Some(1.0), None)));
    if s.premium() { button.border(2.0, c(PREMIUM)) } else { button }
}

/// There's a newer version (Settings, About).
pub(super) fn update_dot() -> El { el().size(8.0, 8.0).radius(4.0).fill(c(0x7BD88F)) }

/// What it opens: the profiles, one of them being changed, or the account they're in.
fn account_menu(s: &State) -> El {
    let (tv, anchor) = (on_tv(), if desktop_layout() { "nav-account" } else { "nav-settings" });
    let to_page = |s: &mut State, tx: &mut Tx| { s.account_open = false; s.open_settings(settings::Page::Account, tx); };
    let menu = glass_menu(col().key("account-menu").anchored_fit(anchor, Side::Bottom, Align::End, 10.0).anchored_margin(12.0).w(300.0).padding(8.0).gap(2.0).radius(18.0).min_h(0.0).scroll(ScrollSpec::default()), 32.0, if tv { 0.92 } else { 0.55 })
        .role("dialog").label(crate::t!("Profiles and account")).lang(crate::i18n::tag()).modal(true, |s: &mut State| if s.profile_edit.take().is_none() { s.account_open = false; }).directional_focus().on_background_press(|_: &mut State| {});
    if let Some(e) = &s.profile_edit { return menu.child(profile_form(s, e)); }
    let line = |key: String| row().key(key).w_full().h(if tv { 40.0 } else { 46.0 }).px(10.0).gap(12.0).radius(12.0).items_center().cursor(Cursor::Pointer).hover_fill(white(0.09)).tv().tv_inner_ring().focus_fill(white(0.09));
    let mut out = menu;
    for (n, p) in s.profiles.iter().enumerate() {
        let (id, name, active) = (p.id.clone(), p.name.clone(), p.active);
        let nameless = name.is_empty();
        let edit = move |s: &mut State, tx: &mut Tx| { s.profile_edit = s.profiles.get(n).map(|p| ProfileEdit::new(Some(p), 0)); tx.focus_when_shown("profile-name", true); tx.instant(); };
        let row = line(format!("profile-{n}"));
        out = out.child(if tv && active { row.autofocus() } else { row }
            .on_press(move |s: &mut State, tx: &mut Tx| if active { if nameless { edit(s, tx) } else { s.account_open = false } } else { s.change_profile(serde_json::json!({ "use": id })) })
            .child(profile_face(&name, p.colour, 30.0))
            .child(label(if nameless { if s.profiles.len() > 1 { crate::t!("First profile").to_string() } else { crate::t!("Add your name").to_string() } } else { name }, 14.0, if active { 600.0 } else { 500.0 }, c(INK)).truncate().grow(1.0).shrink())
            .children(active.then(|| icon(&icons::CHECK, 16.0).color(c(INK))))
            .child(el().key(format!("profile-edit-{n}")).size(30.0, 30.0).radius(15.0).center().cursor(Cursor::Pointer).hover_fill(white(0.14)).help(crate::t!("Change")).label(crate::t!("Change")).tv().focus_fill(white(0.14))
                .on_press(edit).child(icon(&icons::PENCIL, 15.0).color(c(0xA8A8A8)))));
    }
    if !s.profiles.is_empty() {
        let next = s.profiles.len();
        out = out.child(line("profile-new".into())
            .on_press(move |s: &mut State, tx: &mut Tx| { s.profile_edit = Some(ProfileEdit::new(None, next)); tx.focus_when_shown("profile-name", true); tx.instant(); })
            .child(el().size(30.0, 30.0).radius(15.0).center().fill(white(0.1)).child(icon(&icons::PLUS, 15.0).color(c(INK))))
            .child(label(crate::t!("New profile"), 14.0, 500.0, c(INK))))
            .child(el().w_full().h(1.0).my(6.0).fill(white(0.09)));
    }
    let plain = |key: &str, glyph: &'static rune::Icon, word: &str| line(key.into())
        .child(el().size(30.0, 30.0).center().child(icon(glyph, 18.0).color(c(0xC8C8C8)))).child(label(word, 14.0, 500.0, c(INK)).truncate());
    // A computer has it in its sidebar.
    if !desktop_layout() {
        out = out.child(plain("account-settings", &icons::GEAR, crate::t!("Settings")).on_press(|s: &mut State, tx: &mut Tx| { s.account_open = false; s.select(Dest::Settings, tx); }));
    }
    if desktop_layout() {
        out = out.child(plain("account-shortcuts", &icons::MENU, crate::t!("Keyboard shortcuts")).on_press(|s: &mut State| { s.account_open = false; s.keys.list = true; })
            .child(el().grow(1.0)).child(label(shortcuts::key_of(shortcuts::Do::List), 12.0, 400.0, c(DIM))));
    }
    let (head, sub) = if s.in_account() { (settings::email(s).unwrap_or(crate::t!("Signed in")), crate::t!("Account and devices")) } else { (crate::t!("Log in or sign up"), crate::t!("Everything works without one")) };
    out.child(line("account-page".into()).h(if tv { 48.0 } else { 54.0 }).on_press(to_page)
        .child(el().size(30.0, 30.0).center().child(icon(if desktop_layout() { &icons::GEAR } else { &PERSON }, 18.0).color(c(0xC8C8C8))))
        .child(col().grow(1.0).shrink().min_w(0.0).gap(2.0).items_start().child(label(head, 13.5, 500.0, c(INK)).truncate().w_full()).child(label(sub, 12.0, 400.0, c(DIM)).truncate()))
        .children(s.premium().then(|| premium_pill(10.0))))
}

fn profile_form(s: &State, e: &ProfileEdit) -> El {
    let button = |key: &str, text_: &str, main: bool| el().key(key.to_string()).h(34.0).px(15.0).radius(17.0).center().cursor(Cursor::Pointer).fill(if main { white(0.92) } else { white(0.12) }).hover_fill(if main { Color::WHITE } else { white(0.2) })
        .tv().focus_fill(if main { Color::WHITE } else { white(0.2) }).child(label(text_, 13.0, 600.0, if main { c(0x111111) } else { Color::WHITE }));
    let named = !e.name.text.trim().is_empty();
    let mut form = col().w_full().padding(10.0).gap(14.0).items_start()
        .child(row().w_full().gap(12.0).items_center().child(profile_face(&e.name.text, e.colour, 44.0))
            .child(text_field(&e.name, "profile-name", crate::t!("Name"), |s| match &mut s.profile_edit { Some(e) => &mut e.name, None => &mut s.query })))
        .child(row().w_full().justify_between().children((0..PROFILE_COLOURS.len()).map(|n| {
            let on = n == e.colour % PROFILE_COLOURS.len();
            el().key(format!("profile-colour-{n}")).size(28.0, 28.0).radius(14.0).center().cursor(Cursor::Pointer).tv().hover_fill(white(0.14))
                .on_choose(move |s: &mut State| if let Some(e) = &mut s.profile_edit { e.colour = n; })
                .child(el().size(20.0, 20.0).radius(10.0).fill(c(PROFILE_COLOURS[n]))).border(2.0, if on { Color::WHITE } else { white(0.0) })
        })));
    if let Some(id) = e.id.clone().filter(|_| e.sure) {
        return form.child(label(crate::tf!("chrome.deleteProfile", "name" => e.name.text.trim()), 13.0, 400.0, c(0xDADADA)).wrap())
            .children(e.note.as_ref().map(|n| label(n.clone(), 12.5, 500.0, c(0xFF9A8A)).wrap()))
            .child(row().gap(8.0).child(button("profile-keep", crate::t!("Keep"), true).on_press(|s: &mut State| if let Some(e) = &mut s.profile_edit { e.sure = false; }))
                .child(button("profile-delete-sure", crate::t!("Delete"), false).on_press(move |s: &mut State| s.change_profile(serde_json::json!({ "remove": id })))));
    }
    if e.id.is_none() { form = form.child(label(crate::t!("With its own history, watchlist and My TV"), 12.5, 400.0, c(DIM)).wrap()); }
    form.children(e.note.as_ref().map(|n| label(n.clone(), 12.5, 500.0, c(0xFF9A8A)).wrap()))
        .child(row().w_full().gap(8.0).items_center()
            .child(button("profile-save", if e.id.is_none() { crate::t!("Create") } else { crate::t!("Save") }, true).opacity(if named && !e.busy { 1.0 } else { 0.45 }).on_press(|s: &mut State| s.save_profile()))
            .child(button("profile-cancel", crate::t!("Cancel"), false).on_press(|s: &mut State| s.profile_edit = None))
            .child(el().grow(1.0))
            .children(e.id.as_ref().filter(|id| *id != "main" && s.profiles.len() > 1).map(|_| button("profile-delete", crate::t!("Delete"), false).on_press(|s: &mut State| if let Some(e) = &mut s.profile_edit { e.sure = true; }))))
}

/// While this PC sends something to another device: which, in the header. It opens Devices, which says what.
#[cfg(not(any(target_os = "android", linked)))]
fn header_streaming(_: &State) -> Option<El> { None }
#[cfg(all(not(target_os = "android"), linked))]
fn header_streaming(s: &State) -> Option<El> {
    let to = s.pc.as_ref()?["streaming"].as_array().filter(|a| !a.is_empty())?;
    // Two of a kind have a few letters more, which only a list needs.
    let word = match to.as_slice() { [one] => one["on"].as_str().unwrap_or("Another device").split(" · ").next().unwrap_or("").to_string(), all => format!("{} devices", all.len()) };
    Some(glass_live(row().key("nav-streaming").h(SEARCH_H).max_w(190.0).px(14.0).gap(8.0).radius(SEARCH_H / 2.0).items_center(), 16.0, 0.55)
        .hover_fill(white(0.2)).cursor(Cursor::Pointer).help(format!("Streaming from {}", this_computer(false)))
        .focusable(true).press_on_return().tv().on_press(|s: &mut State| crate::devices::show(s, None))
        .child(icon(&icons::DEVICES, 17.0).color(c(0x7BD88F)).live_opacity(&s.desktop_header_opacity))
        .child(label(word, 13.0, 600.0, c(0xF4F1ED)).truncate().shrink().live_opacity(&s.desktop_header_opacity)))
}

/// The header's downloads on a computer: there while something is being copied, or its list is open. On a phone and a TV
/// the button is always there, as the only way to the list.
#[cfg(not(target_os = "android"))]
fn header_downloads(s: &State) -> El {
    let of = |state: &str| s.downloads.iter().filter(|d| d.state == state).collect::<Vec<_>>();
    let (running, failed) = (of("running"), of("failed").len());
    let pending = s.downloads.iter().any(|d| !matches!(d.state.as_str(), "done" | "paused"));
    if !pending {
        return crate::components::glass_circle_around(icon(&icons::DOWNLOAD, SEARCH_H * 0.44).color(c(0xF4F1ED)).live_opacity(&s.desktop_header_opacity), &shortcuts::hint(crate::t!("Downloads"), shortcuts::Do::Downloads), SEARCH_H, true).label(crate::t!("Downloads")).key("nav-downloads")
            .focusable(true).press_on_return().on_press(|s: &mut State| s.toggle_downloads());
    }
    let (got, size) = running.iter().filter(|d| d.size > 0.0).fold((0.0, 0.0), |(g, z), d| (g + d.got, z + d.size));
    let word = if size > 0.0 { format!("{:.0}%", (got / size * 100.0).clamp(0.0, 100.0)) }
        else if !running.is_empty() { crate::t!("Starting").into() } else if failed > 0 { crate::tf!("chrome.failedCount", "count" => failed) } else if pending { crate::t!("Waiting").into() } else { crate::t!("Done").into() };
    glass_live(row().key("nav-downloads").h(SEARCH_H).px(14.0).gap(8.0).radius(SEARCH_H / 2.0).items_center(), 16.0, 0.55)
        .hover_fill(white(0.2)).cursor(Cursor::Pointer).help(shortcuts::hint(crate::t!("Downloads"), shortcuts::Do::Downloads)).label(crate::t!("Downloads")).focusable(true).press_on_return().tv().on_press(|s: &mut State| s.toggle_downloads())
        .child(icon(&icons::DOWNLOAD, 16.0).color(c(0xF4F1ED)).live_opacity(&s.desktop_header_opacity))
        .child(label(word, 13.0, 600.0, if running.is_empty() && failed > 0 { c(0xFF9A8A) } else { c(0xF4F1ED) }).live_opacity(&s.desktop_header_opacity))
}

/// The last 24 aggregate download-speed samples (MB/s, `State::download_hist`) as tiny bars, most recent at
/// the right, scaled to their peak (at least 1 MB/s so a slow trickle still reads): the stream-info graph in
/// miniature. Slots before sampling started sit on the baseline.
#[cfg(not(target_os = "android"))]
fn download_speed_bars(s: &State, height: f32) -> El {
    let height = height.max(1.0);
    let peak = s.download_hist.iter().copied().fold(1.0f32, f32::max);
    let start = s.download_hist.len().saturating_sub(24);
    let mut bars = row().w_full().h(height).gap(1.0).items_end();
    for i in 0..24 {
        bars = match s.download_hist.get(start + i) {
            Some(v) => bars.child(
                el().grow(1.0)
                    .h((*v / peak * height).clamp(1.0, height))
                    .radius(1.0)
                    .fill(c(0x7FB3FF).alpha(0.85)),
            ),
            None => bars.child(el().grow(1.0).h(1.0).fill(white(0.08))),
        };
    }
    bars
}

/// Android's bars, as the Compose app has them. On a TV or wide screen: the wordmark, a glass pill of tabs with
/// search beside it, and Devices and Settings on the right, across the top. On an upright phone: the wordmark, search
/// and the buttons along the top, and the tabs in a pill along the bottom. (Compiled on desktop too, for the
/// JASKTV_PHONE phone-layout test override in forced_phone().)
fn bars(s: &State, w: f32, root: El) -> El {
    let small = compact();
    let on = |d: Dest| d == s.dest && s.search_closed() && s.open.is_empty();
    // Live glass; Rune blurs the page once for all the pills and circles side by side.
    let mut tabs = glass_live(row().key("tabs").h(if small { 56.0 } else { 54.0 }).radius(if small { 28.0 } else { 27.0 }).padding(4.0).gap(2.0).items_center(), 36.0, 0.42)
        .directional_focus();
    for (i, d) in Dest::ALL.iter().copied().enumerate() {
        let sel = on(d);
        let ic = match d { Dest::Home => &icons::HOME, Dest::Movies => &icons::MOVIE, Dest::Shows => &icons::TV, Dest::Live => &icons::LIVE, Dest::Library => &icons::SERVER, Dest::Settings => &icons::GEAR };
        // Phone: no hover help — a tapped tab's tooltip ghosted over the page after the press;
        // the explicit label keeps the tab's accessible name without it. Wide/TV keeps help.
        let tab = row().key(format!("nav-{i}")).h(if small { 48.0 } else { 46.0 }).radius(if small { 24.0 } else { 23.0 }).gap(8.0).center()
            .fill(if sel { white(0.19) } else { white(0.0) }).hover_fill(if sel { white(0.19) } else { white(0.1) })
            .cursor(Cursor::Pointer).help(if small { "" } else { d.label() }).label(d.label())
            .on_choose(move |s: &mut State, tx: &mut Tx| s.select(d, tx))
            .child(icon(ic, 22.0).color(if sel { Color::WHITE } else { c(0xB0B0B0) }));
        // Cold-entry focus is asked for once at startup, not via autofocus on the selected tab.
        let tab = tab.tv();
        // Icons only, as in the Compose app: four labels, search and the buttons don't fit across a TV.
        tabs = tabs.child(if small { tab.grow(1.0) } else { tab.w(66.0) });
    }
    // Phone circles are 44pt (the touch floor) so wordmark + three actions fit a 360pt screen:
    // 128 + 12 + 3*44 + 2*8 + 2*16 = 320. Wide layouts keep the roomier 48pt.
    let size = if small { 44.0 } else { 48.0 };
    let inset = page_start() + content_inset();
    // What the wide header must fit: the tab pill (66pt tabs, gaps and its padding), the
    // buttons actually rendered (Devices joins Downloads/Settings in embedded builds) and
    // the row's five 14pt gaps. Search takes the rest, down to 84pt; a landscape phone
    // (~914pt) would still overflow, so there the wordmark gives way instead.
    let tabs_w = Dest::ALL.len() as f32 * 66.0 + (Dest::ALL.len() - 1) as f32 * 2.0 + 8.0;
    let mut buttons_w = 2.0 * size + 10.0;
    #[cfg(engine)]
    if net::embedded() { buttons_w += size + 10.0; }
    let wordmark_w = if small { icons::WORDMARK_W[2] }
        else if w - 2.0 * inset - 128.0 - tabs_w - buttons_w - 5.0 * 14.0 >= 150.0 { icons::WORDMARK_W[2] }
        else { 0.0 };
    let wordmark = el().w(wordmark_w).h(22.0).shrink().clip_corners([0.0; 4])
        .child(icon(&icons::WORDMARK, wordmark_w.max(1.0)).color(c(0xF4F4F4)).pin(Some(0.0), Some((22.0 - wordmark_w) / 2.0), None, None));
    // A phone's Live TV has its tabs there, and no room for another.
    let mut buttons = row().gap(if small { 8.0 } else { 10.0 }).items_center().children(syncing::button(s, size).filter(|_| !(small && live::header_tabs(s))));
    #[cfg(linked)]
    if crate::devices::linked() {
        buttons = buttons.child(glass_circle(&icons::DEVICES, crate::t!("Devices"), size).help(if small { "" } else { crate::t!("Devices") }).label(crate::t!("Devices")).key("nav-devices").tv().on_press(|s: &mut State| crate::devices::show(s, None))
            .children(devices_badge(s)));
    }
    // Downloads toggles the reusable popover (anchored to `nav-downloads` in `browse`), not the Library page;
    // a border marks it while a copy is pending or the popover is open. `glass_circle` carries
    // the help text, cleared on a phone (where it ghosted after a tap; the label keeps the name).
    // On a phone a pending copy also gets the small green sync dot at the circle's foot (the
    // server row's status-dot pattern), so activity reads at a glance over bright art.
    let downloads_pending = s.downloads.iter().any(|d| !matches!(d.state.as_str(), "done" | "paused"));
    let mut downloads_button = glass_circle(&icons::DOWNLOAD, crate::t!("Downloads"), size).help(if small { "" } else { crate::t!("Downloads") }).label(crate::t!("Downloads")).key("nav-downloads").tv()
        .on_press(|s: &mut State| s.toggle_downloads());
    if downloads_pending && small {
        downloads_button = downloads_button.child(
            el().pin(None, None, Some(3.0), Some(3.0)).size(9.0, 9.0).radius(4.5)
                .fill(c(0x7BD88F)).border(1.5, c(CANVAS)),
        );
    }
    buttons = buttons.child(if downloads_pending || s.downloads_open {
        downloads_button.border(2.0, white(0.6))
    } else {
        downloads_button
    });
    let settings = account_button(s, size);
    buttons = buttons.child(if on(Dest::Settings) { settings.border(2.0, white(0.7)) } else { settings });
    // Search takes what's left across a narrow screen (a phone on its side), up to 260.
    let search_w = (w - 2.0 * inset - wordmark_w - tabs_w - buttons_w - 5.0 * 14.0).clamp(84.0, 260.0);
    if small {
        // Phone: wordmark + buttons up top (no search field); search is a circle beside the bottom
        // pill, opening to a field pill + close circle (as the Compose app's bottom bar). Both
        // circles clear glass_circle's help (it ghosted after a tap); the label keeps the name.
        let search_circle = glass_circle(&icons::SEARCH, crate::t!("Search"), 56.0).help("").label(crate::t!("Search")).key("nav-search")
            .tv().on_press(|s: &mut State, tx: &mut Tx| {
                s.begin_search();
                // Land keyboard focus in the field that just mounted (the circle's own focus
                // stop unmounts with it), so typing works immediately on keyboard/D-pad too.
                tx.focus_when_shown("search", true);
            });
        let close_circle = glass_circle(&icons::CLOSE, crate::t!("Close search"), 56.0).help("").label(crate::t!("Close search")).key("nav-search-close")
            .tv().on_press(|s: &mut State, tx: &mut Tx| s.close_search(tx));
        let bottom = if s.search_open {
            let placeholder = search_words();
            let field = text_input(&s.query, TextStyle::new(15.0, 400.0))
                .key("search").single_line().label(placeholder).placeholder(placeholder, c(0xB0B0B0))
                .color(Color::WHITE).grow(1.0).shrink().on_edit(|s: &mut State| &mut s.query)
                .on_focus_change(|s: &mut State, on, _| { s.search_focus = on; s.sync_desktop_header(); });
            // The search pill replaces the bottom tab bar while searching, so it takes the
            // same single persistent live blur and 16.7pt phone recipe as the tabs; the
            // search/close circles are live glass too.
            let pill = glass_live(row().role("textbox").h(56.0).radius(28.0).px(16.0).gap(9.0).items_center(), 36.0, 0.42)
                .child(icon(&icons::SEARCH, 21.0).color(Color::WHITE)).child(field);
            row().w_full().gap(10.0).items_center().child(pill.grow(1.0).shrink()).child(close_circle)
        } else {
            row().w_full().gap(10.0).items_center().child(tabs.grow(1.0).shrink()).child(search_circle)
        };
        // Live TV has its tabs where the other pages have the wordmark: this header stays put, so they're always in reach.
        let tabs = live::header_tabs(s).then(|| live::tabs(s, if w < 380.0 { 18.0 } else { 20.0 }, 8.0, 44.0).ml(-8.0));
        let wordmark = tabs.is_none().then_some(wordmark);
        root.child(row().key("header").pin(Some(inset), Some(status_bar()), Some(inset), None).h(header() - status_bar()).items_center()
                .children(tabs).children(wordmark).child(el().grow(1.0)).child(buttons))
            // 12pt side insets on a phone: every point counts for the five icon tabs
            // (about 51pt each at 360pt wide once the search circle and gaps are paid for).
            .child(el().pin(Some(12.0), None, Some(12.0), Some(12.0 + nav_bar())).child(bottom))
    } else {
        root.child(row().key("header").pin(Some(inset), Some(status_bar()), Some(inset), None).h(header() - status_bar()).gap(14.0).items_center()
                .child(wordmark).child(el().grow(1.0))
                .child(tabs).child(el().w(search_w).shrink().child(search_field(s, search_w)))
                .child(el().grow(1.0)).child(buttons))
    }
}

const PREMIUM: u32 = 0xF2C265;

/// The same in words, on the account's page and in its menu.
fn premium_pill(text: f32) -> El {
    row().key("premium-pill").h(text + 9.0).px(text * 0.75).gap(text * 0.35).radius((text + 9.0) / 2.0).items_center().fill(c(PREMIUM))
        .child(icon(&icons::STAR_FILLED, text * 0.95).color(c(0x1A1406))).child(label(crate::t!("Premium"), text, 700.0, c(0x1A1406)))
}

/// Open details when metadata exists, or resume the unmatched provider item directly.
fn open_watching(s: &mut State, item: &Watching, tx: &mut Tx) {
    if item.card.tmdb.is_none() {
        if let Some(mut play) = item.play.clone() {
            stamp_identity(&mut play, &item.card, item.season.zip(item.episode));
            haptics::say(Feel::Press); s.play(play.clone(), play.next);
            return;
        }
    }
    s.open_card(item.card.clone(), tx);
}

/// Continue watching as one combined card (poster left, episode right), or the older separate
/// poster + episode pair when chosen in Settings. Two focus stops either way, so the title page
/// and resuming playback are each one step from the other.
fn continue_card(s: &State, item: &Watching, width: f32, key: String, line: Option<&str>, rotating: bool) -> El {
    // The pair form is only impossible inside a rotating carousel (one fixed focus slot per
    // card), so the gate is per shelf: a non-rotating grid on TV honours Poster + episode.
    if s.prefs.continue_pair && !rotating {
        // poster_w (ep_h/1.5) + 12 gap + ep_w must fit `width` (poster is 0.375×ep_w above the
        // 110pt height floor), so solve ep_w from the available width instead of capping at 280;
        // when the floor binds, ep_w gets whatever width remains.
        let pair_gap = if on_tv() { tv_metrics::PAIR_GAP } else { 12.0 };
        let mut ep_w = ((width - pair_gap) / 1.375).min(if on_tv() { tv_metrics::PAIR_EP_MAX_W } else { 280.0 }).max(0.0);
        let pair_floor = if on_tv() { tv_metrics::PAIR_H_FLOOR } else { 110.0 };
        let mut ep_h = (ep_w * 9.0 / 16.0).max(pair_floor);
        if ep_w + pair_gap + ep_h / 1.5 > width {
            ep_w = (width - pair_gap - ep_h / 1.5).max(0.0);
            ep_h = (ep_w * 9.0 / 16.0).max(pair_floor);
        }
        let poster_w = ep_h / 1.5;
        return row().key(format!("{key}-pair")).gap(pair_gap).items_start()
            .child(media_card(s, &item.card, poster_w, format!("{key}-poster"), line, CardOpts {
                kind: CardKind::PosterBare,
                adorn: Adorn { rank: false, ..Adorn::default() },
                caption: None, rotating: false,
            }))
            .child(media_card(s, &item.card, ep_w, format!("{key}-episode"), line, CardOpts {
                kind: CardKind::Watching(item),
                adorn: Adorn { rank: false, owned: false, progress: Some(item.progress), ..Adorn::default() },
                caption: None, rotating: false,
            }));
    }
    let logo = item.card.network_logo.as_deref().filter(|l| !l.is_empty()).map(|l| net::image(l, "w154"));
    // The Continue card's logo rendition gets its own visible owner under the
    // shared `art_owner_base` (built before the key moves into `media_card`,
    // whose pill lookup derives the same base).
    let logo_owner = logo.as_ref().map(|url| format!("{}|{url}", art_owner_base(&key, &item.card.key, "logo")));
    let card = media_card(s, &item.card, width, key, line, CardOpts {
        kind: CardKind::Continue(item),
        adorn: Adorn { rank: false, progress: Some(item.progress), ..Adorn::default() },
        caption: None, rotating,
    });
    match (logo, logo_owner) {
        (Some(url), Some(owner)) => {
            s.images.note_present(&owner, &url);
            card.on_shown(move |s: &mut State, visible, _| {
                s.images.set_visible(&s.handle, &owner, &url, visible);
            })
        }
        _ => card,
    }
}

fn watchlist_card(s: &State, card: &Card, width: f32, key: String, line: Option<&str>, rotating: bool) -> El {
    let progress = card.activity.as_ref().filter(|a| a.progress > 0.0 && !a.completed).map(|a| a.progress);
    let (detail, status) = match &card.activity {
        Some(a) if a.completed => (a.detail.clone().filter(|d| !d.is_empty()).or_else(|| card.year.map(|y| y.to_string())).unwrap_or_default(), if card.show { "Caught up".into() } else { "Watched".into() }),
        Some(a) => (a.detail.clone().filter(|d| !d.is_empty()).or_else(|| card.year.map(|y| y.to_string())).unwrap_or_default(), if a.new_episode { "New episode".into() } else if a.up_next { "Up next".into() } else { a.left.clone().unwrap_or_else(|| "In progress".into()) }),
        None => (card.year.map(|y| y.to_string()).unwrap_or_default(), String::new()),
    };
    media_card(s, card, width, key, line, CardOpts {
        kind: CardKind::Poster,
        adorn: Adorn { rank: false, progress, watching: card.activity.as_ref().is_some_and(|a| !a.completed), ..Adorn::default() },
        caption: Some((detail, status)), rotating,
    })
}

/// What the search box says while it's empty: one search, the same from every page.
fn search_words() -> &'static str { crate::t!("Movies, shows, channels, games") }

/// A search's results are up, whichever page it was asked from.
pub(crate) fn searching(s: &State) -> bool { s.open.is_empty() && (!s.search_closed() || tv_finding(s)) }

/// A TV's search is what shows: its keys at the left, and beside them what they find.
pub(crate) fn tv_finding(s: &State) -> bool {
    on_tv() && s.open.is_empty() && !s.show_sign_in && !s.welcome_shown() && !s.tv_typing() && (s.tv_keys || s.results.is_some() || !s.searched.is_empty())
}

/// The first thing found, for a remote to land on: of the kind that is shown first.
pub(crate) fn first_found(s: &State) -> Option<String> {
    let row = |kind: &str| match kind {
        "games" if !s.found.games.is_empty() => Some("found-game-0".to_string()),
        "channels" if !s.found.channels.is_empty() => Some("found-channel-0".to_string()),
        "people" if !s.found.people.is_empty() => Some("cast-0".to_string()),
        _ => None,
    };
    let title = || s.search_going().first().map(|w| format!("{}-episode", watching_key(w, 0)))
        .or_else(|| s.search_listing(1, false).first().map(|x| format!("search-0-{}", x.key)));
    match s.search_type {
        FIND_CHANNELS => row("channels"), FIND_GAMES => row("games"), FIND_PEOPLE => row("people"),
        FIND_ALL if s.search_scope == 0 => search_order(s).into_iter().find_map(|k| if k == "titles" { title() } else { row(k) }),
        _ => title(),
    }.or_else(|| search_order(s).into_iter().find_map(|k| if k == "titles" { s.search_listing_in(2, FIND_ALL, 1, false).first().map(|x| format!("search-else-0-{}", x.key)) } else { row(k) }))
}

/// The kinds found, in the order they're shown: as core says, but channels and games first where someone was in Live TV.
fn search_order(s: &State) -> Vec<&str> {
    // Core hasn't said yet which kind comes first.
    let unsaid = !s.found.order.iter().any(|k| k == "titles");
    let mut all: Vec<&str> = unsaid.then_some("titles").into_iter().chain(s.found.order.iter().map(String::as_str)).chain(["people"]).collect();
    if s.dest.is_live_page() { all.sort_by_key(|k| match *k { "channels" => 0, "games" => 1, _ => 2 }); }
    all
}

/// Whether posters have their titles under them: always among a search's results, which are read rather than recognised.
fn titles_under(s: &State) -> bool { searching(s) || s.prefs.show_card_titles(on_tv()) }

/// `wide`: how much room it has, in points. A field too narrow for its words would set them on several lines.
fn search_field(s: &State, wide: f32) -> El {
    if on_tv() {
        let typed = if s.query.text.is_empty() {
            search_words().to_string()
        } else {
            s.query.text.clone()
        };
        return row()
            .key("search")
            .w_full()
            .h(tv_metrics::SEARCH_H)
            .radius(18.0)
            .px(12.0)
            .gap(8.0)
            .items_center()
            .fill(white(0.07))
            .hover_fill(white(0.16))
            .border(1.0, white(0.1))
            .cursor(Cursor::Pointer)
            .tv()
            .on_press(|s: &mut State, tx: &mut Tx| s.open_tv_search(tx))
            .child(icon(&icons::SEARCH, 15.0).color(c(0xD8D8D8)))
            .child(
                label(
                    typed,
                    tv_metrics::BODY,
                    400.0,
                    if s.query.text.is_empty() {
                        c(0xA8A8A8)
                    } else {
                        c(0xF5F5F5)
                    },
                )
                .truncate()
                .shrink(),
            );
    }
    let placeholder = if wide < 260.0 { crate::t!("Search") } else { search_words() };
    let field = text_input(&s.query, TextStyle::new(14.0, 400.0))
        .key("search")
        .single_line()
        .label(placeholder)
        .placeholder(placeholder, c(0xA8A8A8))
        .color(c(0xF5F5F5))
        .grow(1.0)
        .shrink()
        .on_edit(|s: &mut State| &mut s.query)
        // Asked for by a press, or by typing (`poll`), never by the focus alone: when what was pressed leaves with its page,
        // Rune hands the focus to the next thing in the order, which can be this field.
        .on_any_press(|s: &mut State, button, p, _: &mut Tx| if button == rune::PointerButton::Primary && p.x >= 0.0 && p.y >= 0.0 && p.x <= p.w && p.y <= p.h { s.begin_search(); })
        .on_focus_change(|s: &mut State, on, _: &mut Tx| { s.search_focus = on; s.sync_desktop_header(); });
    let r = row()
        .role("textbox")
        .w_full()
        .h(SEARCH_H)
        .radius(21.0)
        .px(14.0)
        .gap(9.0)
        .items_center();
    // On desktop, the same glass as the Devices circle beside it.
    let r = if desktop_layout() { glass_live(r, 16.0, 0.55) }
        else { r.fill(white(0.07)).border(1.0, white(0.1)) };
    let mut r = r
        .hover_fill(white(0.1))
        .cursor(Cursor::Text)
        .child(icon(&icons::SEARCH, 18.0).color(c(0xD8D8D8)).live_opacity(&s.desktop_header_opacity))
        .child(field.live_opacity(&s.desktop_header_opacity));
    if s.search_open || !s.query.text.is_empty() {
        r = r.child(
            el().key("search-close").size(24.0, 24.0)
                .radius(12.0)
                .center()
                .cursor(Cursor::Pointer)
                .hover_fill(white(0.1))
                .help(crate::t!("Close search")).label(crate::t!("Close search")).role("button")
                .tv()
                .on_press(|s: &mut State, tx: &mut Tx| s.close_search(tx))
                .child(icon(&icons::CLOSE, 14.0).color(c(0xD0D0D0))),
        );
    } else if wide >= 275.0 && !cfg!(target_os = "android") && !forced_phone() {
        r = r.child(label(shortcuts::key_of(shortcuts::Do::Search), 11.0, 400.0, c(0x8A8A8A)).live_opacity(&s.desktop_header_opacity));
    }
    r
}

/// Something to go on with, in the sidebar: its picture, with its name and what is left of it over the foot.
fn keep_watching_picture(s: &State, w: &Watching, i: usize, wide: f32) -> El {
    let high = wide * 9.0 / 16.0;
    let shared = std::rc::Rc::new(w.card.clone());
    let (me, item) = (format!("kw-{i}"), w.clone());
    let detail = [w.up_next.then(|| "Up next".to_string()), w.detail.clone(), w.left.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let play = w.play.as_ref().map(|play| { let mut play = play.clone(); stamp_identity(&mut play, &w.card, w.season.zip(w.episode)); play });
    let words = col().pin(Some(11.0), None, Some(if play.is_some() { 48.0 } else { 11.0 }), Some(11.0)).gap(1.0)
        .child(label(w.name.clone(), 14.0, 700.0, Color::WHITE).truncate()).child(label(detail, 11.5, 500.0, white(0.78)).truncate());
    let open = art(s, w.art.as_deref().or(w.card.backdrop.as_deref()).or(w.card.poster.as_deref()), "w780", el().key(me.clone()).w(wide).h(high).radius(12.0).clip_rounded(12.0).fill(c(0x1B2635)))
        .cursor(Cursor::Pointer).on_hover_change(hover(&shared)).tv_follow(&shared, None, &me).tv_context(&shared, Some(w), &me).tv_pointer_context(&shared, Some(w), &me)
        .label(format!("{}, open", w.name)).tv().on_press(move |s: &mut State, tx: &mut Tx| open_watching(s, &item, tx))
        .child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(high * 0.72).linear_gradient(std::f32::consts::PI, [(0.0, black(0.0)), (0.55, black(0.6)), (1.0, black(0.9))]).inert())
        .child(words)
        .children((w.progress > 0.0).then(|| el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(3.0).fill(white(0.3)).child(el().h_full().w(wide * (w.progress as f32).clamp(0.0, 1.0)).fill(Color::WHITE))));
    el().w(wide).h(high).child(open).children(play.map(|play| el().key(format!("kw-play-{i}")).pin(None, None, Some(10.0), Some(12.0)).size(30.0, 30.0).radius(15.0).center()
        .fill(Color::WHITE).hover_fill(white(0.85)).cursor(Cursor::Pointer).help(if w.up_next { "Play next episode" } else { "Resume" }).tv()
        .on_act(move |s: &mut State| s.play(play.clone(), play.next.clone())).child(icon(&icons::PLAY, 15.0).color(Color::BLACK))))
}

/// `room`: how wide it can be.
fn keep_watching_row(s: &State, w: &Watching, i: usize, room: f32) -> El {
    // The sidebar narrows to 144-196pt: at those widths the 64pt thumb plus the 30pt play
    // button left the title ~2-50pt. Shed the play button first, then the thumb, so the
    // text keeps a readable share at every width (inner width = sidebar minus its px(10)).
    let inner_w = room.max(0.0);
    let thumb_w = if inner_w >= 170.0 { Some(64.0) } else if inner_w >= 140.0 { Some(48.0) } else { None };
    let show_play = inner_w >= 140.0;
    let thumb = thumb_w.map(|tw| {
        art(s, w.art.as_deref().or(w.card.poster.as_deref()), "w300", el().w(tw).h(tw * 9.0 / 16.0).radius(7.0).clip_rounded(7.0).fill(c(0x1B2635)))
            .child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(3.0).fill(black(0.45))
                .child(el().h_full().w(tw * (w.progress as f32).clamp(0.0, 1.0)).fill(Color::WHITE)))
    });
    let detail = [w.up_next.then(|| "Up next".to_string()), w.detail.clone(), w.episode_name.clone(), w.left.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let item = w.clone();
    // One shared surface for the whole row (thumb + text + play button); the open press and the
    // play press stay on sibling elements inside it, so neither triggers the other.
    let shared = std::rc::Rc::new(w.card.clone());
    let mut open = row().key(format!("kw-{i}")).grow(1.0).shrink().gap(8.0).items_center().cursor(Cursor::Pointer)
        .on_hover_change(hover(&shared)).tv_follow(&shared, None, &format!("kw-{i}"))
        .tv_context(&shared, Some(w), &format!("kw-{i}")).tv_pointer_context(&shared, Some(w), &format!("kw-{i}"))
        .help("Open title")
        .tv().on_press(move |s: &mut State, tx: &mut Tx| {
            if item.card.tmdb.is_none() {
                if let Some(mut play) = item.play.clone() { stamp_identity(&mut play, &item.card, item.season.zip(item.episode)); haptics::say(Feel::Press); s.play(play.clone(), play.next); return; }
            }
            s.open_card(item.card.clone(), tx);
        });
    if let Some(thumb) = thumb { open = open.child(thumb); }
    let open = open.child(col().grow(1.0).shrink().gap(2.0)
            .child(label(w.name.clone(), 13.0, 500.0, c(0xF2F2F2)).truncate())
            .child(label(detail, 11.0, 400.0, white(0.55)).wrap().max_lines(2)));
    let mut row = row().w_full().h(WATCH_H).radius(12.0).px(6.0).gap(8.0).items_center().hover_fill(white(0.08)).child(open);
    if let Some(play) = w.play.as_ref().filter(|_| show_play) {
        let mut play = play.clone();
        stamp_identity(&mut play, &w.card, w.season.zip(w.episode));
        row = row.child(el().key(format!("kw-play-{i}")).size(30.0, 30.0).radius(15.0).center()
            .fill(white(0.12)).hover_fill(white(0.22)).cursor(Cursor::Pointer)
            .help(if w.up_next { "Play next episode" } else { "Resume" }).tv()
            .on_act(move |s: &mut State| s.play(play.clone(), play.next.clone()))
            .child(icon(&icons::PLAY, 16.0).color(Color::WHITE)));
    }
    row
}

pub(crate) fn server_labels(s: &State) -> (&str, String) {
    let own = s.keeps_library();
    match &s.server {
        ServerState::Unavailable => ("Your server", "Status unavailable".into()),
        // Signed out, nobody is looked for.
        ServerState::Offline | ServerState::Checking if own => (this_computer(true), manage::pc_line(s)),
        ServerState::Checking => ("Your server", "Looking…".into()),
        ServerState::Offline => ("No server", "Everything runs on this device".into()),
        ServerState::Refused(name) => (name, "No longer accepts this device. Pair it again in Settings".into()),
        ServerState::Connected(server) => (&server.name, match server.library {
            Some((0, 0)) => "Empty library".into(),
            Some((films, shows)) => if films > 0 && shows > 0 { format!("{films}+{shows} titles") }
                else { format!("{films} movie{} · {shows} show{}", if films == 1 { "" } else { "s" }, if shows == 1 { "" } else { "s" }) },
            None => "Connected".into(),
        }),
    }
}

// ---- cards ----------------------------------------------------------------------------------------------------

fn badge(t: impl Into<String>) -> El {
    if on_tv() {
        el().px(5.0).py(3.5).radius(5.0).fill(black(0.72)).child(label(t, tv_metrics::BADGE, 600.0, Color::WHITE).truncate())
    } else {
        el().px(6.0).py(4.0).radius(6.0).fill(black(0.72)).child(label(t, 11.0, 600.0, Color::WHITE).truncate())
    }
}

/// A poster with the Android app's marks (PosterArt in CanonicalMoviesBrowser.kt): the rank in a frosted circle and
/// the quality wordmark with the network's logo in a frosted pill, both overhanging the top corners by 4; the
/// server check and watchlist action at the foot. Metadata and ratings sit below the artwork.
/// Which of a card's marks to draw. The one constructor (`media_card`) draws them identically
/// wherever they appear — discovery shelves/grids, watchlist rails, Home rows — as Android's
/// PosterArt does; surfaces differ only in which marks they ask for. `overhang` hangs the top
/// badges off the poster's corners (4, the discovery look, with room left above/around) or,
/// negative, sits them just inside (a poster clipped inside a row).
#[derive(Clone, Copy)]
struct Adorn {
    rank: bool,
    pill: bool,
    owned: bool,
    overhang: f32,
    progress: Option<f64>,
    /// Downloaded on this device (white foot badge, beside the owned tick) / still downloading
    /// (frosted corner badge). Set by the caller or from the downloads state in `media_card`.
    downloaded: bool,
    downloading: bool,
    /// Among what is being watched now (white foot badge, after the others).
    watching: bool,
}
impl Default for Adorn {
    fn default() -> Self { Adorn { rank: true, pill: true, owned: true, overhang: 4.0, progress: None, downloaded: false, downloading: false, watching: false } }
}

/// Roles of the same media card. A resume card uses an episode still and its own playback data;
/// artwork, corner treatment, badges and interaction states all come from the shared constructor.
/// Which shelf's geometry a Discover end card takes (see `discovery_end_card`).
#[derive(Clone, Copy)]
enum DiscoverShape { Poster, Wide, Continue }

#[derive(Clone, Copy)]
enum CardKind<'a> { Poster, PosterBare, Wide, Continue(&'a Watching), Watching(&'a Watching), Discover(&'a str, DiscoverShape) }

struct CardOpts<'a> {
    kind: CardKind<'a>,
    adorn: Adorn,
    caption: Option<(String, String)>,
    /// This card sits in a rotating carousel (one fixed focus slot per card): its slot
    /// reserves the grown width constantly (see the slot at the end of `media_card`), and
    /// a Continue card's episode half stays pointer-only. Non-rotating shelves/grids keep
    /// the dynamic growth padding (and both Continue stops).
    rotating: bool,
}

/// A network's logo in `b`: in white, or as it is when it fills its whole box (NHK G's red one), which in white is only a box.
fn network_logo(b: El, img: &rune::Image, url: &str) -> El {
    let b = b.pixels_fit(img.pixels(), SurfaceFit::Fit);
    if net::solid_logo(url) { b.radius(1.0) } else { b.pixels_tint(Color::WHITE) }
}

/// The frosted quality/network pill, hung over the art's top-right corner by `overhang`.
/// The quality wordmark and the network logo stand the same height, centred in the pill.
fn network_quality_pill(s: &State, card: &Card, overhang: f32, owner: &str) -> Option<El> {
    // `visible_image_fb` under the shared logo base (`art_owner_base`): the
    // registration in `card_art` (or `continue_card` for a Continue card) appends
    // `|{url}` to this same base, so this peek re-requests a visible-owned logo
    // whose slot is gone and falls back to this card's last-good logo.
    let logo = card.network_logo.as_deref().filter(|l| !l.is_empty())
        .map(|l| net::image(l, "w154"))
        .and_then(|u| Some((s.images.visible_image_fb(&s.handle, &art_owner_base(owner, &card.key, "logo"), &u)?, u)));
    if quality(card.quality).is_none() && logo.is_none() && card.maker.is_empty() { return None; }
    let mut pill = frost(row().pin(None, Some(-overhang), Some(-overhang), None).h(tv_metrics::PILL_H).px(tv_metrics::PILL_PX).gap(tv_metrics::PILL_GAP).radius(tv_metrics::PILL_RADIUS).items_center());
    if let Some(q) = quality(card.quality) {
        pill = pill.child(quality_wordmark(q, tv_metrics::PILL_MARK_H));
    }
    if let Some((img2, url)) = logo {
        // Height matched to the wordmark, width capped so wide marks stay inside the pill:
        // Rune takes the width from the image's own aspect ratio within that cap.
        pill = pill.child(network_logo(el().h(tv_metrics::PILL_MARK_H).max_w(tv_metrics::PILL_LOGO_MAX_W), &img2, &url));
    } else if !card.maker.is_empty() {
        pill = pill.child(label(card.maker.clone(), if on_tv() { 9.0 } else { 11.0 }, 700.0, Color::WHITE));
    }
    Some(pill)
}

/// A card's marks over its art box: owned ✓ and the like up its right side, over the watchlist's `star` if it has one,
/// rank circle top-left and the quality/network pill top-right (the top two overhanging by
/// `adorn.overhang`), plus the resume-progress bar along the foot. The one place badges are drawn.
fn adorn_img(s: &State, card: &Card, mut img: El, width: f32, radius: f32, adorn: &Adorn, star: bool, status: Option<&str>, owner: &str) -> El {
    let tv = on_tv();
    let o = adorn.overhang;
    // What it is to you: in your library, on this device, being watched. One over the other on the right, so that a title
    // written along the foot of a poster can be read from its start.
    let tick = || label("✓", if tv { 10.0 } else { 12.0 }, 800.0, c(INK));
    let marks = [
        (adorn.owned && (card.owned || card.mine), "In your library", tick()),
        (adorn.downloaded, "Downloaded on this device", icon(&icons::DOWNLOAD, if tv { 11.0 } else { 13.0 }).color(c(INK))),
        (adorn.watching, "You're watching this", icon(&icons::PLAY, if tv { 9.0 } else { 11.0 }).color(c(INK))),
    ];
    for (n, (_, help, mark)) in marks.into_iter().filter(|m| m.0).enumerate() {
        let (side, step, size) = if tv { (5.0, 20.0, tv_metrics::BADGE_CIRCLE) } else { (6.0, 24.0, 20.0) };
        let up = if tv { 7.0 } else { 8.0 } + step * (n + usize::from(star)) as f32;
        img = img.child(frost_mark(el().pin(None, None, Some(side), Some(up)).size(size, size).radius(size / 2.0).center())
            .help(help).child(mark));
    }
    if adorn.downloading {
        img = img.child(frost(el().absolute(-o, -o).size(if tv { tv_metrics::BADGE_CIRCLE_DL } else { 22.0 }, if tv { tv_metrics::BADGE_CIRCLE_DL } else { 22.0 }).radius(if tv { tv_metrics::BADGE_CIRCLE_DL } else { 22.0 } / 2.0).center())
            .child(icon(&icons::DOWNLOAD, if tv { 11.0 } else { 13.0 }).color(Color::WHITE)));
    }
    if let Some(rank) = card.rank.filter(|_| adorn.rank) {
        img = img.child(frost(el().absolute(-o, -o).size(if tv { tv_metrics::BADGE_CIRCLE_RANK } else { 24.0 }, if tv { tv_metrics::BADGE_CIRCLE_RANK } else { 24.0 }).radius(if tv { tv_metrics::BADGE_CIRCLE_RANK } else { 24.0 } / 2.0).center())
            .child(label(rank.to_string(), if tv { 10.0 } else { 12.0 }, 700.0, Color::WHITE)));
    } else if let Some(status) = status {
        img = img.child(el().absolute(-o, -o).h(tv_metrics::PILL_H).px(tv_metrics::PILL_PX).radius(tv_metrics::PILL_H / 2.0).center().max_w(width * 0.53)
            .fill(c(0x252525).alpha(0.88)).border(1.0, white(0.22))
            .child(label(status, if tv { tv_metrics::BADGE } else { 11.0 }, 700.0, Color::WHITE).truncate()));
    }
    if adorn.pill {
        if let Some(pill) = network_quality_pill(s, card, o, owner) { img = img.child(pill); }
    }
    if let Some(p) = adorn.progress.filter(|p| *p > 0.0) {
        // How far through this is, full width along the foot of the art (3pt). The bar sits
        // in a `radius`-tall foot wrapper clipped to the art's bottom corners, so the
        // full-width bar never spills past the card's rounded corners. With the caption's
        // time left this is the in-progress mark, replacing the old corner badge.
        img = img.child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(radius * 2.0).clip_corners([0.0, 0.0, radius, radius])
            .child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(if tv { 2.5 } else { 3.0 }).fill(white(0.35))
                .child(el().h_full().w(width.max(0.0) * (p as f32).clamp(0.0, 1.0)).fill(Color::WHITE))));
    }
    img
}

/// The same star used on title pages, available directly from catalogue cards. Its reserved space
/// keeps the title and badges in place as it brightens on pointer or keyboard focus.
fn card_watchlist_action(s: &State, card: &std::rc::Rc<Card>, key: &str) -> El {
    let saved = s.watchlisted(card);
    let target = card.clone();
    let busy = s.watchlist_pending || s.library.is_none();
    // On TV the star is pointer-only: every focus stop must be its own non-nested target, and
    // Add/Remove Watchlist lives in the long-press context menu. Desktop keyboard keeps it.
    el().key(format!("{key}-watchlist-action")).size(if on_tv() { tv_metrics::CARD_STAR } else { 26.0 }, if on_tv() { tv_metrics::CARD_STAR } else { 26.0 }).radius(if on_tv() { tv_metrics::CARD_STAR } else { 26.0 } / 2.0).center()
        .no_focus_ring()
        .cursor(Cursor::Pointer).press_on_return().disabled(busy).tv()
        .focusable(!on_tv())
        .help(if s.watchlist_pending { "Saving…" } else if s.library.is_none() { "Loading watchlist…" } else if saved { "Remove from Watchlist" } else { "Add to Watchlist" })
        .on_press(move |s: &mut State| s.toggle_watchlist((*target).clone()))
        .child(if saved { icon(&icons::STAR_FILLED, if on_tv() { 14.5 } else { 18.0 }).color(c(SAVED)) }
            else { icon(&icons::STAR, if on_tv() { 14.5 } else { 18.0 }).color(c(0xBDB8B2)).group_color(c(0xE4E0DB)) })
}

/// The scores under a card ("TMDB 7.4  IMDb 7.9") as one text: a row of cards is built while the page scrolls, and
/// every element in it is laid out, painted and taken down again.
/// The scores under a card, and whether they're only there for their room: an anime's has AniList's alone, and the others
/// only where AniList has none.
fn card_scores(s: &State, card: &Card, one_line: bool) -> (Vec<(&'static str, String, Color)>, bool) {
    let mut scores = Vec::new();
    if let Some(score) = card.rating.filter(|r| *r > 0.0) { scores.push(("TMDB", format!("{score:.1}"), c(0x71C8DD))); }
    let Some(title) = card.tmdb.map(|id| (card.show, id)) else { return (scores, false) };
    if card.anime() {
        match s.anime_scores.get(&title) {
            Some(Some(score)) => return (vec![("AniList", format!("{score}%"), c(ANILIST))], false),
            Some(None) => {}
            None if one_line => return (Vec::new(), true),
            None => return (scores, true),
        }
    }
    match s.card_imdb_scores.get(&title) {
        Some(Some(score)) => scores.push(("IMDb", score.clone(), c(0xF5C518))),
        Some(None) => {}
        // Not known yet: on the one line, against its right end, the first would move over for the second. Both come together.
        None => if one_line { scores.clear(); }
    }
    (scores, false)
}

pub(crate) fn card_ratings(scores: &[(&str, String, Color)]) -> El {
    // Two scores are a little wider than a phone's poster: they run on past it whole, rather than losing the second.
    row().w_full().child(ratings_text(scores))
}

fn ratings_text(scores: &[(&str, String, Color)]) -> El {
    let (source_size, score_size) = if on_tv() { (8.5, tv_metrics::SMALL_CAPTION) } else { (10.0, 11.0) };
    let (mut line, mut spans) = (String::new(), Vec::new());
    for (source, score, tint) in scores {
        if !line.is_empty() { line.push_str("  "); }
        let start = line.len();
        line.push_str(source);
        spans.push(rune::Span::new(start, line.len()).weight(700.0).size(source_size).color(*tint));
        line.push(' ');
        line.push_str(score);
    }
    rune::rich(line, spans).font(TextStyle::new(score_size, 600.0)).color(c(INK)).shrink_by(0.0)
}

/// How wide a poster is that has room for its year and both scores beside each other.
const ONE_LINE_W: f32 = 134.0;

fn media_card(s: &State, card: &Card, width: f32, key: String, line: Option<&str>, opts: CardOpts<'_>) -> El {
    // The one copy of the record every handler below shares: a row of cards is built while the page scrolls.
    let target = std::rc::Rc::new(card.clone());
    let shelf_rotating = opts.rotating;
    let discover = match opts.kind { CardKind::Discover(target, shape) => Some((target, shape)), _ => None };
    let discover_continue = matches!(opts.kind, CardKind::Discover(_, DiscoverShape::Continue));
    let wide = !matches!(opts.kind, CardKind::Poster | CardKind::PosterBare | CardKind::Discover(_, DiscoverShape::Poster));
    let continue_item = match opts.kind { CardKind::Continue(item) => Some(item), _ => None };
    let watching = match opts.kind { CardKind::Watching(item) => Some(item), _ => None };
    let tv = on_tv();
    let height = if discover_continue || continue_item.is_some() { (width * 0.42).max(if tv { tv_metrics::CARD_H_FLOOR_CONTINUE } else { 124.0 }) } else if wide { (width * 9.0 / 16.0).max(if tv { tv_metrics::CARD_H_FLOOR_WIDE } else { 110.0 }) } else { width * 1.5 };
    let poster_w = if continue_item.is_some() { height / 1.5 } else { 0.0 };
    // This episode (or title, for a film) downloaded/downloading on this device, for the Continue card's tail.
    let continue_download = continue_item.map(|item| match (item.season, item.episode) {
        (Some(season), Some(episode)) => (s.downloaded_episode(card.tmdb, season, episode), s.downloading_episode(card.tmdb, season, episode)),
        _ => (s.downloaded_title(card.show, card.tmdb), s.downloading_title(card.show, card.tmdb)),
    });
    let radius = if tv { if wide { tv_metrics::CARD_RADIUS_WIDE } else { tv_metrics::CARD_RADIUS } } else if wide { 10.0 } else { 8.0 };
    let top = (opts.adorn.overhang + 1.0).max(0.0);
    let can_save = card.tmdb.is_some() && continue_item.is_none() && watching.is_none() && discover.is_none();
    let landscape = matches!(opts.kind, CardKind::Wide | CardKind::Discover(_, DiscoverShape::Wide));
    let artwork = card.tmdb.and_then(|id| s.card_artwork.get(&(card.show, id))).and_then(Option::as_ref);
    // Deliberately the strict `visible_image`, not the fallback peek: `branded` gates
    // swapping the poster for the backdrop, so a stale last-good backdrop must not
    // trigger the swap before the new backdrop itself has loaded.
    let branded = artwork.and_then(|art| art.backdrop.as_deref()).filter(|src| landscape && s.images.visible_image(&s.handle, &net::wide(src)).is_some());

    // Clip the image and its text gradient, not the frosted adornments hanging over the corners.
    // A Continue card clips two arts into the one surface: the poster's 2:3 on the left, the
    // episode still (or backdrop) filling the rest, both lazy-loaded like `card_art`'s.
    let mut art = if discover.is_some() {
        // The jump-to-Discovery end card: same box as the shelf's media cards, no artwork to load.
        let (icon_size, label_size) = if tv { if wide { (30.0, 13.5) } else { (24.0, 12.0) } } else if wide { (36.0, 16.0) } else { (28.0, 14.0) };
        el().w(width).h(height).radius(radius).clip_rounded(radius).fill(c(0x282522))
            .center()
            .child(col().gap(8.0).items_center()
                // Its own icon, not the right one turned: Rune gives a turned element a layer, and with one in it the
                // whole page was painted again on every frame it moved.
                .child(icon(&icons::CHEVRON_DOWN, icon_size).color(white(0.85)))
                .child(label("Discover more", label_size, 600.0, Color::WHITE)))
    } else if let Some(item) = continue_item {
        let poster_url = card.poster.as_ref().map(|src| net::poster(src));
        let landscape_url = item.art.as_deref().filter(|x| !x.is_empty())
            .or(card.backdrop.as_deref()).or(card.poster.as_deref()).map(net::wide);
        // Each half (poster, episode landscape) registers visible ownership under
        // its own `art_owner_base` plus `|{url}`; `visible_image_fb` re-requests a
        // lost slot at build while visible and shows the half's own last-good art
        // while its URL loads. The base carries the stable card key and the half's
        // tag so the poster never stands in for the landscape (or for the next
        // title landing at this shelf position).
        let lazy = |url: Option<String>, b: El, tag: &str| -> El {
            match url {
                Some(u) => {
                    let base = art_owner_base(&key, &card.key, tag);
                    let owner = format!("{base}|{u}");
                    s.images.note_present(&owner, &u);
                    let load = u.clone();
                    let (img, filling) = s.images.card_picture(&s.handle, &base, &u);
                    // Another picture is another element, as in `card_art`.
                    card_picture(b, img, filling).key(format!("half-{tag}-{u}"))
                        .on_shown(move |st: &mut State, visible, _| {
                            st.images.set_visible(&st.handle, &owner, &load, visible);
                        })
                }
                None => b,
            }
        };
        // No per-art zoom here (or in `card_art`): the whole card scales as one unit at `details`
        // in `media_card`, so poster, episode art, text and badges never zoom independently.
        let poster_base = el().w(poster_w).h(height).center().fill(c(0x282522))
            .child(icon(if card.show { &icons::TV } else { &icons::MOVIE }, if tv { 25.0 } else { 29.0 }).color(white(0.25)));
        let right_base = el().grow(1.0).shrink().h(height).center().fill(c(0x282522))
            .child(icon(if card.show { &icons::TV } else { &icons::MOVIE }, if tv { 31.0 } else { 36.0 }).color(white(0.25)));
        el().w(width).h(height).radius(radius).clip_rounded(radius).fill(c(0x202124))
            .child(row().w_full().h(height).child(lazy(poster_url, poster_base, "poster")).child(lazy(landscape_url, right_base, "wide")))
    } else {
        let art_override = watching.and_then(|item| item.art.as_deref()).or(branded);
        card_art(s, card, wide, art_override,
            el().w(width).h(height).radius(radius).clip_rounded(radius).fill(c(0x202124)), &key)
    };
    match opts.kind {
        CardKind::Wide => {
            if branded.is_none() {
                let logo = artwork.and_then(|art| art.logo.as_deref()).or(card.logo.as_deref());
                let title = if let Some(logo) = logo {
                    title_art(s, Some(logo), &card.title, width * 0.68, height * 0.32)
                } else {
                    label(card.title.clone(), if tv { tv_metrics::SECTION_TITLE } else { 17.0 }, 700.0, Color::WHITE).wrap().max_lines(2)
                };
                art = art.child(el().pin(Some(0.0), Some(height * 0.35), Some(0.0), Some(0.0)).gradient(black(0.0), black(0.78)))
                    .child(el().pin(Some(if tv { 10.0 } else { 12.0 }), None, Some(if tv { 34.0 } else { 40.0 }), Some(if tv { 10.0 } else { 12.0 })).child(title));
            }
        }
        CardKind::Continue(item) => {
            let status = if item.new_episode { Some("New episode".to_string()) }
                else if item.up_next { Some("Up next".to_string()) }
                else { item.left.clone() };
            let detail = item.detail.clone().filter(|d| !d.is_empty()).or_else(|| match (item.season, item.episode) {
                (Some(season), Some(episode)) => Some(format!("S{season} E{episode}")),
                (Some(season), None) => Some(format!("S{season}")),
                _ => None,
            });
            let facts = [detail, status].into_iter().flatten().filter(|v| !v.is_empty()).collect::<Vec<_>>().join(" · ");
            let (downloaded, downloading) = continue_download.unwrap_or((false, false));
            // The detail line stops clear of the download/close tail at the card's bottom-right.
            let mut tail_w = if tv { 9.0 } else { 10.0 };
            if downloaded || downloading { tail_w += if tv { 19.0 } else { 22.0 }; }
            if !item.identity.is_empty() { if downloaded || downloading { tail_w += if tv { 5.0 } else { 6.0 }; } tail_w += if tv { 24.0 } else { 28.0 }; }
            let detail_empty = facts.is_empty();
            art = art.child(el().pin(Some(poster_w), Some(height * 0.22), Some(0.0), Some(0.0))
                    .gradient(black(0.0), black(0.94)))
                .child(el().pin(Some(poster_w + if tv { 11.0 } else { 13.0 }), None, Some(tail_w + if tv { 5.0 } else { 6.0 }), Some(if detail_empty { if tv { 13.0 } else { 15.0 } } else if tv { 28.0 } else { 33.0 }))
                    .child(label(item.name.clone(), if tv { tv_metrics::CONTINUE_TITLE } else if width < 260.0 { 16.0 } else { 18.0 }, if tv { tv_metrics::CONTINUE_TITLE_WEIGHT } else { 700.0 }, Color::WHITE).truncate()));
            if !detail_empty {
                art = art.child(el().pin(Some(poster_w + if tv { 11.0 } else { 13.0 }), None, Some(tail_w + if tv { 5.0 } else { 6.0 }), Some(if tv { 13.0 } else { 15.0 }))
                    .child(label(facts, if tv { tv_metrics::CONTINUE_FACTS } else { 12.0 }, 500.0, c(0xE2E2E2)).truncate()));
            }
        }
        CardKind::Watching(item) => {
            let status = if item.new_episode { Some("New episode".to_string()) }
                else if item.up_next { Some("Up next".to_string()) }
                else { item.left.clone() };
            let facts = [item.detail.clone(), status, item.episode_name.clone().filter(|_| width >= 300.0)]
                .into_iter().flatten().filter(|v| !v.is_empty()).collect::<Vec<_>>().join(" · ");
            art = art.child(el().pin(Some(0.0), Some(height * 0.22), Some(0.0), Some(0.0))
                .gradient(black(0.0), black(0.94)));
            if s.any_downloaded() && !s.downloaded_title(card.show, card.tmdb) {
                art = art.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(black(0.45)));
            }
            art = art.child(col().pin(Some(if tv { 11.0 } else { 13.0 }), None, Some(if tv { 11.0 } else { 13.0 }), Some(if tv { 14.0 } else { 16.0 })).gap(if tv { 2.5 } else { 3.0 })
                .child(label(item.name.clone(), if tv { if width < 250.0 { 13.5 } else { 16.0 } } else if width < 250.0 { 16.0 } else { 19.0 }, 700.0, Color::WHITE).truncate())
                .child(label(facts, if tv { tv_metrics::CONTINUE_FACTS } else { 12.0 }, 500.0, c(0xE2E2E2)).truncate()));
        }
        CardKind::Discover(..) => {}
        CardKind::Poster | CardKind::PosterBare => if poster_from_still(card) && !titles_under(s) {
            let size = if width < 125.0 { 13.0 } else { 15.0 };
            art = art.child(el().pin(Some(0.0), Some(height * 0.3), Some(0.0), Some(0.0)).gradient(black(0.0), black(0.88)))
                .child(el().pin(Some(10.0), None, Some(10.0), Some(12.0))
                    .child(label(card.title.clone(), size, 700.0, Color::WHITE).font(TextStyle::new(size, 700.0).lh(size * 1.2)).wrap().max_lines(5).w(width - 20.0 - if can_save { 18.0 } else { 0.0 })));
        },
    }
    // TV focus on a card is an explicit inner ring on the art itself (Compose's poster ring):
    // a flush white band on this border overlay plus a dark line just inside it, over the
    // existing whole-card zoom at `details` (below) and the hover-group border brightening.
    // Both rings are paint-only Rune focus rings on visual children of the focused stop, so a
    // focus move repaints with no rebuild (the TV `live_only` slots stay live), and inside the
    // art box so the ring never clips at a shelf edge or escapes the card's corners as the
    // card grows. A combined Continue card's stops are sibling press areas, not ancestors of
    // this border, so they get sub-rect `focus_ring_for` overlays inside `img` instead (just
    // below). Off TV nothing changes: zoom and the brightened border only.
    let mut border = el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).radius(radius)
        .border(1.0, white(0.13)).group_border(white(0.68));
    if tv { border = border.focus_ring(TV_CARD_RING_W, tv_card_ring_offset(), Color::WHITE); }
    let mut img = el().w(width).h(height).child(art).child(border);
    if tv {
        img = img.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).radius(radius).inert()
            .focus_ring(TV_CARD_RING_DARK_W, tv_card_dark_ring_offset(), black(0.35)));
    }
    if tv && continue_item.is_some() {
        // The combined Continue card's two stops (poster/episode press areas on the surface
        // below) are not ancestors of this art, so the owner rings above never light for them.
        // Ring overlays keyed to each stop draw inside `img` over that stop's own sub-rect
        // (the same split as the press areas: poster `0..poster_w`, episode `poster_w..width`),
        // so they scale with the card's growth exactly like the art — and poster vs episode
        // focus reads differently. Whole-card rings here were byte-identical for both stops:
        // focus revision changed with no visible difference (and no presented frame). Square
        // corners: the ring is inset inside the art, and the internal corners must meet the
        // divider squarely. In a rotating rail the episode stop is pointer-only and its
        // overlay simply never lights. Inert: presses pass through to the press areas below.
        for (stop, left, right) in [
            (format!("{key}-poster"), Some(0.0), Some(width - poster_w)),
            (format!("{key}-episode"), Some(poster_w), Some(0.0)),
        ] {
            img = img.child(el().pin(left, Some(0.0), right, Some(0.0)).inert()
                .focus_ring_for(stop.clone(), TV_CARD_RING_W, tv_card_ring_offset(), Color::WHITE));
            img = img.child(el().pin(left, Some(0.0), right, Some(0.0)).inert()
                .focus_ring_for(stop, TV_CARD_RING_DARK_W, tv_card_dark_ring_offset(), black(0.35)));
        }
    }
    // No status pill hung over the art's corner (it read larger than the quality pill opposite
    // and floated over the poster): playback state reads in the caption line under the card,
    // with the progress bar along the foot of the art.
    let mut adorn = opts.adorn;
    if continue_item.is_none() && watching.is_none() && discover.is_none() {
        adorn.downloaded = s.downloaded_title(card.show, card.tmdb);
        adorn.downloading = s.downloading_title(card.show, card.tmdb);
    }
    img = adorn_img(s, card, img, width, radius, &adorn, can_save, None, &key);
    // Shared like `target`, for the press handler.
    let playback = watching.map(|w| std::rc::Rc::new((*w).clone()));
    // The one zoom for the whole card (art, badges, captions): `group_scale` lights when the
    // surface's hover group is lit by the pointer or by keyboard focus anywhere inside it
    // (details, a Continue press area, the star) — paint-only, so layout/hit rects never move.
    // Badge overhangs from the same predicates `adorn_img` draws by: rank circle (or the
    // downloading circle) hangs left, the quality/network pill right — the pill predicate
    // uses the logo's presence, since its loader peek is not rerun here. Continue pair
    // halves face the 10pt pair gap on their touching sides, the shelf gap elsewhere.
    let badge_left = if (adorn.rank && card.rank.is_some()) || adorn.downloading { adorn.overhang } else { 0.0 };
    let badge_right = if adorn.pill && (quality(card.quality).is_some() || card.network_logo.as_deref().is_some_and(|l| !l.is_empty())) { adorn.overhang } else { 0.0 };
    let (gap_left, gap_right) = match opts.kind {
        CardKind::PosterBare => (tv_metrics::CARD_GAP, tv_metrics::PAIR_GAP),
        CardKind::Watching(_) => (tv_metrics::PAIR_GAP, tv_metrics::CARD_GAP),
        _ => (tv_metrics::CARD_GAP, tv_metrics::CARD_GAP),
    };
    let grown = card_paint_grow_badged(s, width, shelf_rotating, badge_left, badge_right, gap_left, gap_right);
    let mut details = col().key(key.clone()).w(width).pt(top).cursor(Cursor::Pointer).group_scale(grown)
        .help(watching.and_then(|item| item.episode_name.clone()).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| card.title.clone()))
        .child(img);
    // A Continue card gets its two press areas below instead of this whole-card one.
    if continue_item.is_none() {
        if let Some((jump_target, _shape)) = discover {
            // End card: same focus/growth treatment as a media card (tv_follow sets
            // card_grow_focus), but pressing jumps to Discovery — no wash, no context menu.
            let jump_target = jump_target.to_string();
            details = details.focusable(true).press_on_return().no_focus_ring()
                .tv_follow(&target, line, &key).focus_fill(Color::TRANSPARENT)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    // Explicit jump: land exactly on the target. Without the keyed
                    // skip, the target card's `tv_follow` would redirect to its
                    // row's remembered card and hijack the jump (the same bypass
                    // `row_entry` and top-bar Down use). Keyed one-shot: a hero
                    // target simply consumes it on its own focus gain, so it cannot
                    // linger and suppress the next shelf's remembered return.
                    s.skip_row_memory_once = Some(jump_target.clone());
                    // The target row may be unmounted (the jump comes from Your
                    // Content, above the virtual Discovery list): reveal by row
                    // path first so the row mounts, then by bare card key so its
                    // horizontal column mounts too (reveals run in queue order,
                    // each committing its virtual window before the next). A bare
                    // target (hero, or Discovery when not virtualized) needs only
                    // the one reveal. Focus itself always names the bare key:
                    // focus resolution searches realised elements by it.
                    let reveal = discovery_reveal_key(s, &jump_target);
                    tx.glide_into_view_in("page", reveal.clone());
                    if reveal != jump_target { tx.glide_into_view_in("page", jump_target.clone()); }
                    tx.focus_when_shown(jump_target.clone(), true);
                });
        } else {
            let open = target.clone();
            // `no_focus_ring` last: `tv()` would ring the whole `details` box (captions
            // included) on TV; the card's ring is the inner art ring on `border` above.
            details = details.focusable(true).press_on_return().no_focus_ring().tv_follow(&target, line, &key).tv().focus_fill(Color::TRANSPARENT).no_focus_ring()
                .tv_context(&target, watching, &key).tv_pointer_context(&target, watching, &key)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    if let Some(item) = &playback {
                        if let Some(mut play) = item.play.clone() {
                            stamp_identity(&mut play, &*open, item.season.zip(item.episode));
                            haptics::say(Feel::Press); s.play(play.clone(), play.next);
                        } else { open_watching(s, &*item, tx); }
                    } else { s.open_card((*open).clone(), tx); }
                });
        }
    }
    if continue_item.is_none() && watching.is_none() && !discover_continue && !matches!(opts.kind, CardKind::PosterBare) {
        let year = card.year.map(|y| y.to_string()).unwrap_or_default();
        let (detail, status) = opts.caption.clone().unwrap_or_else(|| (year.clone(), String::new()));
        // A wide picture has its name in it.
        if landscape && !desktop_layout() || titles_under(s) || (!wide && card.poster.is_none() && card.backdrop.is_none()) {
            let title_size = if tv { if width < 125.0 { 11.0 } else { tv_metrics::CARD_TITLE } } else if width < 125.0 { 13.0 } else { 14.0 };
            details = details.child(label(card.title.clone(), title_size, 650.0, c(INK))
                .font(TextStyle::new(title_size, 650.0).lh(title_size * 1.35))
                .wrap().max_lines(2).pt(if tv { 4.0 } else { 5.0 }));
        }
        // A computer's poster has one line: where you are in it when you're part of the way, else its year and scores. One too
        // narrow for them (a small window) has two, as on a phone and a TV.
        let one_line = desktop_layout() && width >= ONE_LINE_W;
        let midway = detail != year && !detail.is_empty() || !status.is_empty();
        let mut facts = Vec::new();
        if !year.is_empty() && !(one_line && midway) { facts.push(year.clone()); }
        if detail != year && !detail.is_empty() { facts.push(detail); }
        // The caption's own status (time left, Caught up) is the specific one; the series' airing
        // status only fills in when the card has no caption of its own (an explicit caption with
        // an empty status means no status, so a never-started watchlist entry shows only its year).
        if status.is_empty() {
            if opts.caption.is_none() && (wide || !one_line) {
                if let Some(series_status) = &card.status { facts.push(series_status.clone()); }
            }
        } else {
            facts.push(status);
        }
        let facts_size = if tv { tv_metrics::CARD_FACTS } else { 12.0 };
        let facts = label(facts.join(" · "), facts_size, 400.0, c(DIM)).font(TextStyle::new(facts_size, 400.0).lh(facts_size * 1.35));
        let facts = if one_line { facts.truncate() } else {
            details = details.child(facts.wrap().max_lines(2).pt(if tv { 4.0 } else { 5.0 }));
            el()
        };
        let (scores, waits) = card_scores(s, card, one_line);
        let anime = card.anime();
        if let Some(id) = card.tmdb {
            let title = (card.show, id);
            details = details.on_shown(move |s: &mut State, visible, _| {
                if visible {
                    if anime { s.load_anime_score(title); } else { s.load_card_imdb_score(title); }
                    if landscape { s.load_card_artwork(title); }
                }
            });
        }
        let above = if tv { 2.5 } else { 3.0 };
        details = details.child(if one_line {
            let line = row().w_full().h(facts_size * 1.35).mt(6.0).items_center().child(facts.shrink_by(if midway { 1.0 } else { 0.0 }));
            if midway || scores.is_empty() { line } else { line.child(el().grow(1.0)).child(ratings_text(&scores).pl(4.0).key("scores").transition(rune::Transition::opacity())) }
        } else if scores.is_empty() { el().h(above) } else { card_ratings(&scores).pt(above).opacity(if waits { 0.0 } else { 1.0 }) });
    }
    // Fast ease-out so rapid Left/Right taps land on an already-grown card; the surface's
    // hover_motion drives both the hover scale and the details' group_scale visual.
    let grow_curve = card_grow_curve();
    let hover_fn = hover(&target);
    let hover_key = key.clone();
    let mut surface = el().key(format!("{key}-surface")).w(width).hover_group()
        .hover_motion(grow_curve, grow_curve)
        .on_hover_change(move |s: &mut State, on, tx: &mut Tx| {
            hover_fn(s, on, tx);
            if on {
                s.card_grow_hover = Some(hover_key.clone());
            } else if s.card_grow_hover.as_deref() == Some(hover_key.as_str()) {
                s.card_grow_hover = None;
            }
            // TV slots ignore hover growth (paint-only scale, below), and the dwell
            // prewarm above is poll-only state: no view rebuild on TV.
            if still_slots() { tx.live_only(); }
        })
        .child(details);
    // The buttons over it, which are no part of the card's own press area.
    let mut buttons = Vec::new();
    if can_save {
        // Under the marks (`adorn_img`), its middle in line with theirs.
        let (star, middle, side) = if tv { (tv_metrics::CARD_STAR, 7.0 + tv_metrics::BADGE_CIRCLE / 2.0, 5.0 + tv_metrics::BADGE_CIRCLE / 2.0) } else { (26.0, 18.0, 16.0) };
        buttons.push(card_watchlist_action(s, &target, &key).pin(None, Some(top + height - middle - star / 2.0), Some(side - star / 2.0), None));
    }
    if let Some(item) = watching {
        if !item.identity.is_empty() {
            let target = std::rc::Rc::new((*item).clone());
            buttons.push(el().key(format!("{key}-remove")).pin(None, None, Some(if tv { 10.0 } else { 12.0 }), Some(if tv { 10.0 } else { 12.0 })).size(if tv { 24.0 } else { 28.0 }, if tv { 24.0 } else { 28.0 }).radius(if tv { 12.0 } else { 14.0 })
                .fill(black(0.46)).hover_fill(black(0.85)).center().cursor(Cursor::Pointer)
                .no_focus_ring()
                .help("Remove from Continue watching").press_on_return().tv().focusable(!on_tv())
                .on_press(move |s: &mut State| s.remove_watching((*target).clone()))
                .child(icon(&icons::CLOSE, if tv { 12.0 } else { 14.0 }).color(Color::WHITE)));
        }
    }
    if let Some(item) = continue_item {
        // Two press areas over the one surface: the poster opens the title, the episode art resumes.
        let poster_key = format!("{key}-poster");
        let open = target.clone();
        surface = surface.child(el().key(poster_key.clone()).pin(Some(0.0), Some(top), Some(width - poster_w), Some(0.0))
            .no_focus_ring()
            .cursor(Cursor::Pointer).help("Open title").focusable(true).press_on_return()
            .tv_follow(&target, line, &poster_key).tv().focus_fill(Color::TRANSPARENT).no_focus_ring()
            .tv_context(&target, continue_item, &poster_key)
            .tv_pointer_context(&target, continue_item, &poster_key)
            .on_press(move |s: &mut State, tx: &mut Tx| s.open_card((*open).clone(), tx)));
        let episode_key = format!("{key}-episode");
        let episode = std::rc::Rc::new((*item).clone());
        let episode_card = target.clone();
        let resume_detail = item.detail.clone().filter(|d| !d.is_empty()).or_else(|| match (item.season, item.episode) {
            (Some(season), Some(ep)) => Some(format!("S{season} E{ep}")),
            (Some(season), None) => Some(format!("S{season}")),
            _ => None,
        }).unwrap_or_default();
        let resume_help = if item.play.is_some() {
            if resume_detail.is_empty() { "Resume".to_string() } else { format!("Resume {resume_detail}") }
        } else if !item.name.is_empty() { item.name.clone() } else { card.title.clone() };
        let rotate = shelf_rotating;
        let episode_el = el().key(episode_key.clone()).pin(Some(poster_w), Some(top), Some(0.0), Some(0.0))
            .no_focus_ring().cursor(Cursor::Pointer).help(resume_help)
            .tv_pointer_context(&target, Some(item), &episode_key);
        let episode_el = if rotate {
            // Rotating carousels keep one fixed focus target per card; the poster/title side is
            // that target, while the resume half still responds to pointer/touch and has Resume
            // in the card's context menu.
            let e1 = episode.clone(); let c1 = episode_card.clone();
            episode_el.on_press(move |s: &mut State, tx: &mut Tx| {
                if let Some(mut play) = e1.play.clone() {
                    stamp_identity(&mut play, &*c1, e1.season.zip(e1.episode));
                    haptics::say(Feel::Press); s.play(play.clone(), play.next);
                } else { open_watching(s, &*e1, tx); }
            })
        } else {
            let e2 = episode.clone(); let c2 = episode_card.clone();
            episode_el.focusable(true).press_on_return()
                .tv_follow(&target, line, &episode_key).tv().focus_fill(Color::TRANSPARENT).no_focus_ring()
                .tv_context(&target, Some(item), &episode_key)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    if let Some(mut play) = e2.play.clone() {
                        stamp_identity(&mut play, &*c2, e2.season.zip(e2.episode));
                        haptics::say(Feel::Press); s.play(play.clone(), play.next);
                    } else { open_watching(s, &*e2, tx); }
                })
        };
        surface = surface.child(episode_el);
        // Downloaded/downloading mark, then the remove button, at the card's bottom-right.
        let (downloaded, downloading) = continue_download.unwrap_or((false, false));
        if !item.identity.is_empty() || downloaded || downloading {
            let mut tail = row().key(format!("{key}-tail")).pin(None, None, Some(if tv { 9.0 } else { 10.0 }), Some(if tv { 9.0 } else { 10.0 })).gap(if tv { 5.0 } else { 6.0 }).items_center();
            if downloaded || downloading {
                tail = tail.child(frost_mark(el().size(if tv { 19.0 } else { 22.0 }, if tv { 19.0 } else { 22.0 }).radius(if tv { 9.5 } else { 11.0 })).center()
                    .help(if downloaded { "Downloaded on this device" } else { "Downloading" })
                    .child(icon(&icons::DOWNLOAD, if tv { 11.0 } else { 13.0 }).color(c(INK))));
            }
            if !item.identity.is_empty() {
                let remove = std::rc::Rc::new((*item).clone());
                tail = tail.child(el().key(format!("{key}-remove")).size(if tv { 24.0 } else { 28.0 }, if tv { 24.0 } else { 28.0 }).radius(if tv { 12.0 } else { 14.0 })
                    .fill(black(0.46)).hover_fill(black(0.85)).center().cursor(Cursor::Pointer)
                    .no_focus_ring()
                    .help("Remove from Continue watching").press_on_return().tv().focusable(!on_tv())
                    .on_press(move |s: &mut State| s.remove_watching((*remove).clone()))
                    .child(icon(&icons::CLOSE, if tv { 12.0 } else { 14.0 }).color(Color::WHITE)));
            }
            buttons.push(tail);
        }
    }
    // In a layer of the card's size that grows as it does, they stay where they are on the picture. Not on a TV or a phone,
    // where a second thing that grows is a second layer for every card.
    if still_slots() { surface = surface.children(buttons); }
    else if !buttons.is_empty() {
        surface = surface.child(el().key("over").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).group_scale(grown).children(buttons));
    }
    // Reserve the scaled card's margin in its own layout slot. Non-rotating off TV: the
    // horizontal padding appears only while focused/hovered, so neighbours slide aside
    // (animated layout) and nothing clips; outside that state the slot is exactly the old
    // width/height. Rotating (any platform): every card reserves the same constant padded
    // slot width (`width * card_grow`, half the growth on each side) regardless of
    // focus/hover, so the fixed focus slot never changes geometry — the paint-only centre
    // scale fills it exactly and the rail glide is the only horizontal motion. On TV
    // non-rotating the slot is likewise focus-independent, at the ungrown width: the
    // card's paint-only centre scale (the `group_scale`/`hover_motion` above) grows into
    // the strip's 12pt gap and scroll margin, capped per card width (`card_paint_grow`) so the
    // grown paint stops a hairline short of the neighbouring card (a poster never caps:
    // its half-growth stays inside the gap even at the 15% setting), so neighbours never
    // move, nothing reflows per focus step, and the
    // strip's total width/scroll offsets are the same focused or not. Vertical breathing
    // room is constant for every card at the current growth setting either way, so
    // focusing/hovering never changes row height or moves anything below it, and the
    // scale can never clip vertically.
    let extra = (card_grow(s) - 1.0).max(0.0);
    let captions = if continue_item.is_some() || watching.is_some() || discover_continue || matches!(opts.kind, CardKind::PosterBare) {
        0.0
    } else if matches!(opts.kind, CardKind::Wide | CardKind::Discover(_, DiscoverShape::Wide)) {
        if tv { tv_metrics::CARD_CAPTION_WIDE_H } else if desktop_layout() { 72.0 } else { 116.0 }
    } else if tv { tv_metrics::CARD_CAPTION_H } else if desktop_layout() { 66.0 } else { 96.0 };
    let total_h = top + height + captions;
    let pad_y = total_h * extra * 0.5 + 1.0;
    let pad_x = if shelf_rotating {
        width * extra * 0.5
    } else if still_slots() {
        0.0
    } else if card_grow_pads(s, &key) {
        width * extra * 0.5
    } else {
        0.0
    };
    let slot = el().key(format!("{key}-slot")).w(width + 2.0 * pad_x)
        .pl(pad_x).pr(pad_x).pt(pad_y).pb(pad_y);
    // Phone shelves mount only the cards near the screen: each keeps room for its longest caption, so a
    // shelf is one height whichever cards are mounted.
    if phone_layout() && !shelf_rotating {
        // Whole points: rows of any other height add up with a rounding error that shifts every row a hair when one is
        // added above, and Rune repaints whatever moved.
        // A film's facts are only its year; a status or a caption can wrap.
        let facts = if card.status.is_some() || opts.caption.is_some() { 2.0 } else { 1.0 };
        let slot = if captions > 0.0 { slot.min_h((top + height + phone_caption_h(wide || searching(s) || s.prefs.show_card_titles(false), facts) + 2.0 * pad_y).ceil()) } else { slot };
        return slot.child(surface);
    }
    let slot = slot.motion(rune::Spring::new(0.08, 0.0)).frame_motion(grow_curve);
    // No layout animation where the slot width is focus-independent (rotating, or TV):
    // there is no focus/hover layout change to animate — only the rail/reveal glide and
    // the paint scale move. Off TV the dynamic pad above still springs neighbours aside.
    let slot = if shelf_rotating || on_tv() { slot } else { slot.animate_layout() };
    slot.child(surface)
}

pub(crate) fn poster_card(s: &State, card: &Card, width: f32, key: String, line: Option<&str>, rotating: bool) -> El {
    poster_card_in(s, card, width, key, line, rotating, None)
}

/// `poster_card` in a row, with its place in the row's `Lookahead`.
fn poster_card_in(s: &State, card: &Card, width: f32, key: String, line: Option<&str>, rotating: bool, ahead: Option<(&Lookahead, usize)>) -> El {
    let next = ahead.map(|(a, i)| a.next(i));
    remembered_card(s, card, false, &key.clone(), (width.to_bits(), line, rotating, next), || {
        let e = media_card(s, card, width, key, line, CardOpts {
            kind: CardKind::Poster, adorn: Adorn::default(), caption: None, rotating,
        });
        match ahead { Some((a, i)) => a.on(i, e), None => e }
    })
}

/// A card built once and kept until something it shows changes (`rune::memo`). A page is rebuilt for one new score or
/// logo, and building and comparing every card on it was over half of that.
///
/// Whatever `media_card` reads for a plain poster or wide card must be in the version here, or the card goes stale:
/// `a_remembered_card_shows_every_change` checks each of them. The art and logo URLs carry core's address, which changes
/// when another server is chosen.
fn remembered_card(s: &State, card: &Card, wide: bool, key: &str, args: impl std::hash::Hash, build: impl FnOnce() -> El) -> El {
    // A wide card's branded backdrop and title art load through owners of their own: built each time.
    if wide && (card.logo.is_some() || card.tmdb.is_some_and(|t| matches!(s.card_artwork.get(&(card.show, t)), Some(Some(_))))) { return build(); }
    let art = card_image(card, wide);
    let logo = card.network_logo.as_ref().filter(|l| !l.is_empty()).map(|l| net::image(l, "w154"));
    let score = card.tmdb.map(|t| (s.card_imdb_scores.get(&(card.show, t)), s.anime_scores.get(&(card.show, t))));
    let layout = (on_tv(), phone_layout(), compact(), card_grow(s).to_bits(), titles_under(s), s.prefs.show_card_titles(false),
        GLASS.load(std::sync::atomic::Ordering::Relaxed), GLASS_REDUCED_TRANSPARENCY.load(std::sync::atomic::Ordering::Relaxed));
    let marks = (s.any_downloaded(), s.downloaded_title(card.show, card.tmdb), s.downloading_title(card.show, card.tmdb),
        s.watchlisted(card), s.watchlist_pending, s.library.is_none());
    let grown = (card_grow_focused(s, key), card_grow_active(s, key));
    let pictures = ((art.as_deref(), logo.as_deref()),
        art.as_deref().map(|u| s.images.card_picture_version(&art_owner_base(key, &card.key, ""), u)),
        logo.as_deref().map(|u| s.images.card_picture_version(&art_owner_base(key, &card.key, "logo"), u)));
    rune::memo(format!("card-{key}"), (card, args, layout, marks, grown, score, pictures), build)
}

/// A wide discovery card uses the same badge frame and metadata as a poster.
fn wide_card(s: &State, card: &Card, width: f32, key: String, line: Option<&str>, rotating: bool, ahead: (&Lookahead, usize)) -> El {
    remembered_card(s, card, true, &key.clone(), (width.to_bits(), line, rotating, ahead.0.next(ahead.1)), || ahead.0.on(ahead.1, media_card(s, card, width, key, line, CardOpts {
        kind: CardKind::Wide,
        adorn: Adorn { rank: false, ..Adorn::default() }, caption: None, rotating,
    })))
}

fn section_title(t: &str) -> El { label(t, if compact() { 16.0 } else if on_tv() { tv_metrics::SECTION_TITLE } else { 20.0 }, if on_tv() { tv_metrics::SECTION_TITLE_WEIGHT } else { 600.0 }, c(INK)) }

/// The destination page title (Home, Movies, Shows, Media server, Settings): one constructor and
/// size for every page header, so destinations don't each pick their own.
fn page_heading(t: &str) -> El { label(t, 28.0, 700.0, c(INK)) }

/// A destination page heading with its sidebar icon beside the title (the same glyphs the
/// sidebar nav and the Android tab bar use), vertically centred.
fn dest_heading(icon_: &'static rune::Icon, text_: &str) -> El {
    row().gap(10.0).items_center().shrink()
        .child(icon(icon_, 26.0).color(c(INK)))
        .child(page_heading(text_).truncate().shrink())
}

fn dest_icon(dest: Dest) -> &'static rune::Icon {
    match dest {
        Dest::Home => &icons::HOME,
        Dest::Movies => &icons::MOVIE,
        Dest::Shows => &icons::TV,
        Dest::Live => &icons::LIVE,
        Dest::Library => &icons::SERVER,
        Dest::Settings => &icons::GEAR,
    }
}

/// Large grids create only the rows near the viewport. Small grids retain the eager
/// layout, which also keeps keyboard focus simple when every card fits in a few rows.
fn card_grid(s: &State, cards: std::rc::Rc<[Card]>, w: f32, key: &str) -> El {
    catalogue_grid(s, cards, w, key, poster_card)
}

fn catalogue_grid(s: &State, cards: std::rc::Rc<[Card]>, w: f32, key: &str,
    render: fn(&State, &Card, f32, String, Option<&str>, bool) -> El) -> El {
    // `grid_columns`/`grid_row` (components.rs) budget the content inset at the right;
    // on TV the page needs the full right pad (content inset + safe inset), so shrink
    // the width they budget from by the difference (the rows still lay out from the
    // left edge, leaving the extra margin at the right).
    let w = w - (right_pad() - content_inset());
    let (n, width) = grid_columns(w);
    if cards.len() <= n * 5 {
        // One row of speculative art ahead on TV (visible cards fetch their own);
        // three rows elsewhere, where decode headroom is plentiful.
        let ahead = lookahead(&cards, false, if on_tv() { n } else { n * 3 });
        // Grids never rotate: cards keep the dynamic growth padding.
        return grid(w, cards.len(), |i, width| ahead.on(i, render(s, &cards[i], width, format!("{key}-{i}-{}", cards[i].key), None, false)));
    }

    let count = cards.len();
    let row_cards = cards.clone();
    let (rows_key, cards_key) = (key.to_string(), key.to_string());
    // Row estimate: the slot's constant vertical growth padding (card_grow extra on the
    // whole card height) plus the grid row's 8pt bottom gap, so extents don't jump as
    // virtual rows mount.
    let row_h = (width * 1.5 + 100.0) * (1.0 + (card_grow(s) - 1.0).max(0.0)) + 10.0;
    // Rows of speculative art warmed per mounted row: the row itself plus one ahead on
    // TV, plus three ahead elsewhere (visible rows fetch their own art regardless).
    let ahead_rows = if on_tv() { 2 } else { 4 };
    col().key(key).w_full().growth(GrowthSpec::default()).virtual_rows(count.div_ceil(n), row_h,
        move |_: &State, r| Cow::Owned(format!("{rows_key}-r{r}-{n}-{}", row_cards[r * n].key)),
        move |s: &State, r| {
            for card in &cards[r * n..((r + ahead_rows) * n).min(count)] {
                if let Some(url) = card_image(card, false) {
                    s.images.request(&s.handle, &url, true);
                }
            }
            grid_row((r * n..((r + 1) * n).min(count))
                .map(|i| render(s, &cards[i], width, format!("{cards_key}-{i}-{}", cards[i].key), None, false)).collect())
        })
}

// ---- Movies / Shows home ---------------------------------------------------------------------------------------

fn personal_heading(title: &str, collection: PersonalCollection) -> El {
    row().w_full().pl(page_start() + content_inset()).pr(right_pad()).pt(2.0).items_center().gap(8.0)
        .child(section_title(title).shrink())
        .child(row().key(format!("view-{collection:?}")).h(if on_tv() { tv_metrics::VIEW_ALL_H } else if compact() { TOUCH } else { 32.0 }).px(if on_tv() { 10.0 } else { 12.0 }).gap(if on_tv() { 4.0 } else { 5.0 }).radius(if on_tv() { 15.0 } else if compact() { TOUCH / 2.0 } else { 16.0 }).items_center()
            .fill(white(0.06)).hover_fill(white(0.14)).cursor(Cursor::Pointer).focusable(true).press_on_return().tv()
            .on_press(move |s: &mut State, tx: &mut Tx| s.open_personal_collection(collection, tx))
            .child(label("View all", if on_tv() { tv_metrics::VIEW_ALL_LABEL } else { 12.0 }, 600.0, c(INK))).child(icon(&icons::CHEVRON_RIGHT, if on_tv() { 11.0 } else { 15.0 }).color(c(DIM))))
}

fn watch_width(w: f32) -> f32 {
    if compact() { return (w - 56.0).clamp(248.0, 328.0); }
    let available = (w - page_start() - content_inset() - right_pad()).max(120.0);
    if on_tv() { tv_metrics::continue_width(available) } else { (available * 0.34).clamp(240.0, 360.0).min(available) }
}

fn watchlist_width(w: f32) -> f32 {
    if compact() { return 92.0; }
    let available = w - page_start() - content_inset() - right_pad();
    if on_tv() { tv_metrics::watchlist_width(available) } else { (available / 4.4).clamp(105.0, 136.0) }
}

pub(crate) fn watching_key(item: &Watching, index: usize) -> String {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    item.identity.hash(&mut hash);
    item.key.hash(&mut hash);
    index.hash(&mut hash);
    format!("watching-{:x}", hash.finish())
}

/// The end card at the tail of a Your Content shelf on TV: one more fixed-slot stop after the
/// last real card, built by `media_card` itself (`CardKind::Discover`) so its slot, growth
/// animation, radius and caption geometry match the shelf's media cards exactly; pressing it
/// jumps down to Discovery (`target`). There is no down chevron icon, so the right chevron is
/// rotated to point down inside the artwork box.
fn discovery_end_card(s: &State, width: f32, key: String, line: Option<&str>, shape: DiscoverShape, target: &str, rotating: bool) -> El {
    let card = Card { title: "Discover more".to_string(), ..Default::default() };
    let caption = match shape {
        DiscoverShape::Continue => None,
        _ => Some(("Explore Discovery".to_string(), String::new())),
    };
    media_card(s, &card, width, key, line, CardOpts {
        kind: CardKind::Discover(target, shape),
        adorn: Adorn { rank: false, ..Adorn::default() },
        caption, rotating,
    })
}

/// Home aggregates all personal titles. Each catalogue destination supplies its own type, before
/// its discovery hero. Both shelves use the entire content width and keep independent scroll state.
/// `discovery` is the Movies/Shows jump target for the shelves' end cards (None on Dest::Home,
/// where there is no Discovery below); the cards themselves are TV-only.
fn personal_sections(s: &State, kind: Option<bool>, mut page: El, w: f32, discovery: Option<&str>) -> El {
    let scope = match kind { None => "all", Some(false) => "movies", Some(true) => "shows" };
    let accepts = |card: &Card| kind.is_none_or(|show| show == card.show);
    let cont: Vec<_> = s.watching.iter().filter(|item| accepts(&item.card)).collect();
    if !cont.is_empty() {
        let line = format!("personal-watching-{scope}");
        let width = watch_width(w);
        let mut keys: Vec<String> = cont.iter().enumerate().map(|(n, item)| format!("{}-poster", watching_key(item, n))).collect();
        let carousel_key = format!("watching-shelf-{scope}");
        let mut heading = personal_heading("Continue watching", PersonalCollection::Watching);
        // Rotating only as `carousel_at_keys` will decide it (plus the TV end card below);
        // every card then reserves the constant grown slot width.
        let rotating = rotation_carousels_on(s) && cont.len() + usize::from(on_tv() && discovery.is_some()) > 1;
        let end_card = on_tv() && discovery.is_some();
        if end_card { keys.push(format!("watching-discovery-{scope}")); }
        // Poster and episode are two stops on one card, except on a rotating rail.
        let stops = keys.iter().flat_map(|k| {
            let episode = k.strip_suffix("-poster").filter(|_| !rotating).map(|stem| format!("{stem}-episode"));
            std::iter::once(k.clone()).chain(episode)
        }).collect();
        nav_row(s, &line, stops, Some(format!("view-{:?}", PersonalCollection::Watching)), &carousel_key);
        // Row entry stores the final keys (end card included) and lands on the shelf's
        // current card at key time; see `Tv::row_entry`.
        if !keys.is_empty() { heading = heading.row_entry(keys.clone(), Some(carousel_key.clone()), Some(line.clone())); }
        // Lazy on TV past the shelf threshold (never for the pair form, whose slot width
        // `continue_card` derives per card; see `carousel_keys_virtual`): the closure
        // captures the items once, so off-window cards are not built at all. The pair
        // form and every sub-threshold/rotating/desktop shelf keep the eager cards.
        let carousel_el = if shelf_virtual_eligible(s, keys.len()) && !s.prefs.continue_pair {
            let items: std::rc::Rc<[Watching]> = cont.iter().map(|item| (*item).clone()).collect::<Vec<_>>().into();
            let item_keys: std::rc::Rc<[String]> = cont.iter().enumerate().map(|(n, item)| watching_key(item, n)).collect::<Vec<_>>().into();
            let count = cont.len();
            let end_key = format!("watching-discovery-{scope}");
            let target = discovery.map(str::to_string);
            let line_c = line.clone();
            carousel_keys_virtual(s, carousel_key.clone(), page_start() + content_inset(), keys.clone(), width,
                move |s: &State, n| {
                    if n < count {
                        continue_card(s, &items[n], width, item_keys[n].clone(), Some(&line_c), rotating)
                    } else {
                        discovery_end_card(s, width, end_key.clone(), Some(&line_c), DiscoverShape::Continue, target.as_deref().unwrap_or_default(), rotating)
                    }
                })
        } else {
            let mut cards: Vec<El> = cont.iter().enumerate().map(|(n, item)| continue_card(s, item, width, watching_key(item, n), Some(&line), rotating)).collect();
            if end_card {
                cards.push(discovery_end_card(s, width, format!("watching-discovery-{scope}"), Some(&line), DiscoverShape::Continue, discovery.unwrap_or_default(), rotating));
            }
            carousel_keys(s, carousel_key.clone(), keys.clone(), cards)
        };
        page = page.child(col().key(line.clone()).w_full().gap(4.0)
            .child(heading)
            .child(carousel_el));
    }
    if kind.is_none() {
        if let Some(note) = &s.watching_note { page = page.child(el().pl(page_start() + content_inset()).pr(right_pad()).child(label(note.clone(), 13.0, 400.0, c(DIM)).wrap())); }
    }
    if let Some(lib) = &s.library {
        let mine: Vec<_> = lib.watchlist.iter().filter(|card| accepts(card)).collect();
        if !mine.is_empty() {
            let line = format!("personal-watchlist-{scope}");
            let width = watchlist_width(w);
            let mut keys: Vec<String> = mine.iter().enumerate().map(|(n, card)| format!("saved-{}-{n}", card.key)).collect();
            let carousel_key = format!("watchlist-shelf-{scope}");
            let mut heading = personal_heading("Your watchlist", PersonalCollection::Watchlist);
            // Rotating only as `carousel_at_keys` will decide it (plus the TV end card below).
            let rotating = rotation_carousels_on(s) && mine.len() + usize::from(on_tv() && discovery.is_some()) > 1;
            let end_card = on_tv() && discovery.is_some();
            if end_card { keys.push(format!("watchlist-discovery-{scope}")); }
            nav_row(s, &line, keys.clone(), Some(format!("view-{:?}", PersonalCollection::Watchlist)), &carousel_key);
            if !keys.is_empty() { heading = heading.row_entry(keys.clone(), Some(carousel_key.clone()), Some(line.clone())); }
            // Lazy on TV past the shelf threshold (see the Continue shelf above and
            // `carousel_keys_virtual`); every other case keeps the eager cards.
            // A card asks for its picture once half of it shows: the one cut off at the edge is asked for by the one before it.
            let ahead = Lookahead { urls: mine.iter().map(|c| card_image(c, false)).collect(), count: 2 };
            let carousel_el = if shelf_virtual_eligible(s, keys.len()) || shelf_goes_round(s, keys.len(), width, w) {
                let items: std::rc::Rc<[Card]> = mine.iter().map(|card| (*card).clone()).collect::<Vec<_>>().into();
                let count = mine.len();
                let target = discovery.map(str::to_string);
                let line_c = line.clone();
                carousel_round(s, carousel_key.clone(), page_start() + content_inset(), keys.clone(), width, w,
                    move |s: &State, n, key| {
                        if n < count {
                            ahead.on(n, watchlist_card(s, &items[n], width, key, Some(&line_c), rotating))
                        } else {
                            discovery_end_card(s, width, key, Some(&line_c), DiscoverShape::Poster, target.as_deref().unwrap_or_default(), rotating)
                        }
                    })
            } else {
                let mut cards: Vec<El> = mine.iter().enumerate().map(|(n, card)| ahead.on(n, watchlist_card(s, card, width, format!("saved-{}-{n}", card.key), Some(&line), rotating))).collect();
                if end_card {
                    cards.push(discovery_end_card(s, width, format!("watchlist-discovery-{scope}"), Some(&line), DiscoverShape::Poster, discovery.unwrap_or_default(), rotating));
                }
                carousel_keys(s, carousel_key.clone(), keys.clone(), cards)
            };
            page = page.child(col().key(line.clone()).w_full().gap(4.0)
                .child(heading)
                .child(carousel_el));
        }
    }
    page
}

fn personal_collection_page(s: &State, collection: PersonalCollection, w: f32) -> El {
    let mut page = col().w_full().pt(page_header() + 8.0).pb(if desktop_layout() { 20.0 } else { 48.0 }).gap(16.0);
    // Android keeps its existing navigation bars, so the collection needs a title in the page.
    if cfg!(target_os = "android") || forced_phone() || on_tv() { page = page.child(row().w_full().pl(page_start() + content_inset()).gap(12.0).items_center()
        .child(glass_circle_in_page(&icons::BACK, &shortcuts::hint(crate::t!("Back"), shortcuts::Do::Close), if on_tv() { tv_metrics::BACK_CIRCLE } else { 36.0 }).key("collection-back").tv().on_press(|s: &mut State, tx: &mut Tx| s.back(tx)))
        .child(section_title(collection.label()))); }
    if s.dest == Dest::Home {
        page = page.child(row().w_full().scroll_x().pl(page_start() + content_inset()).pr(right_pad()).gap(8.0).py(if on_tv() { TV_RING_ROW_PY } else { 0.0 }).children(["All", "Movies", "Shows"].iter().enumerate().map(|(i, name)| {
            chip(format!("personal-kind-{i}"), name, s.personal_kind == i as u8).tv().on_choose(move |s: &mut State, tx: &mut Tx| {
                s.personal_kind = i as u8;
                s.personal_scroll = 0.0;
                tx.scroll_to_y("page", 0.0);
            })
        })));
    }
    let order = if collection == PersonalCollection::Watching { "Recent activity" } else { "Saved order" };
    page = page.child(row().w_full().scroll_x().pl(page_start() + content_inset()).pr(right_pad()).gap(8.0).py(if on_tv() { TV_RING_ROW_PY } else { 0.0 })
        .children([order, "A–Z", "Newest", "Top rated"].iter().enumerate().map(|(i, name)| {
            chip(format!("personal-sort-{i}"), name, s.personal_sort == i as u8).tv().on_choose(move |s: &mut State, tx: &mut Tx| {
                s.personal_sort = i as u8;
                s.personal_scroll = 0.0;
                tx.scroll_to_y("page", 0.0);
            })
        })));
    // Kind filter + sort come from the cached collection listings (lib.rs); the watching
    // items themselves stay live in `s.watching`, only their order is cached.
    match collection {
        PersonalCollection::Watching => {
            let items: Vec<&Watching> = s.watching_indexes().iter().map(|&i| &s.watching[i as usize]).collect();
            if items.is_empty() { return page.child(el().pl(page_start() + content_inset()).pr(right_pad()).child(label("Nothing to continue watching.", 14.0, 400.0, c(DIM)).wrap())); }
            // Budget the right edge for the TV safe inset plus a focused card's right-half
            // growth (340pt max card), so a grown last-column card never clips off-screen.
            let reserve = (right_pad() - content_inset()) + card_grow_half(s, if on_tv() { tv_metrics::COLLECTION_MAX_W } else { 340.0 });
            let usable = (w - page_start() - 2.0 * content_inset() - reserve).max(120.0);
            // TV rows fill the native width at the token target width (238pt, the
            // preview's 280pt zoomed), as `grid_columns` does for posters.
            let (cols, width) = if on_tv() { tv_metrics::collection_columns(usable) } else {
                let cols_phys = ((usable + 14.0) / 280.0).floor().max(1.0);
                let cols = cols_phys.round().max(1.0) as usize;
                (cols, ((usable - (cols - 1) as f32 * 14.0) / cols as f32).floor().min(340.0))
            };
            page.child(col().w_full().children(items.chunks(cols).enumerate().map(|(r, chunk)| {
                grid_row(chunk.iter().enumerate().map(|(i, item)| {
                    continue_card(s, item, width, watching_key(item, r * cols + i), None, false)
                }).collect())
            })))
        }
        PersonalCollection::Watchlist => {
            let items = s.watchlist_listing();
            if items.is_empty() { return page.child(el().pl(page_start() + content_inset()).pr(right_pad()).child(label("Your watchlist is empty.", 14.0, 400.0, c(DIM)).wrap())); }
            page.child(catalogue_grid(s, items, w, "collection-saved", watchlist_card))
        }
    }
}

/// One Discovery shelf captured for lazy mounting on TV (see `home_page`): everything
/// needed to build the shelf on demand, with the cards held once in the shelf's shared
/// `Arc` (cloned by refcount, never deep-copied per root build) instead of as a built
/// `El` per view. `index` is the shelf's position in `home.shelves` (the
/// warm-next-shelf read in `discovery_shelf_view` uses it, exactly as the eager loop did).
/// Card keys derive from `id` + position (`discovery_shelf_keys`), so the descriptor
/// stores only `count`: an unmounted shelf costs no key strings on the root build.
struct DiscoveryShelf {
    index: usize,
    id: String,
    title: String,
    items: std::sync::Arc<[Card]>,
    wide: bool,
    width: f32,
    ahead_n: usize,
    line: String,
    carousel_key: String,
    count: usize,
}

/// Whether `home`'s Discovery shelves run as the vertical virtual list, shelf-count
/// half of `home_page`'s gate (the TV / rotation-off halves are checked by callers,
/// which also gate the reveal wrapper below).
fn vertical_discovery_home(home: &Home) -> bool {
    home.shelves.iter().filter(|sh| sh.id != "server-recent" && !sh.items.is_empty()).count() >= 3
}

/// The `scroll_into_view_in("page", ..)` selector that mounts card `card_key`'s
/// Discovery row on `page_i`, or `None` when the card is not a Discovery card of
/// that page's shelves (`"hero-{i}"`, end cards, other shelves' key formats).
/// Rune's virtual reveal matches a bare key only against virtual *item* keys, so
/// for the vertical list (item keys are `"{line}-row"`) the selector must be the
/// row path `"{line}-row/{card_key}"`; a bare card key matches nothing there.
/// The card index is the last `-`-separated segment (card keys are
/// `"{shelf.id}-{n}"`), so shelf ids containing `-` still parse.
fn discovery_virtual_row_target<'a>(page_i: usize, shelves: impl Iterator<Item = &'a Shelf>, card_key: &str) -> Option<String> {
    let (id, n) = card_key.rsplit_once('-')?;
    let n: usize = n.parse().ok()?;
    shelves
        .into_iter()
        .find(|sh| sh.id != "server-recent" && sh.id == id && n < sh.items.len())
        .map(|sh| format!("line-{page_i}-{}-row/{card_key}", sh.id))
}

/// The reveal selector for a card that may sit in an unmounted vertical Discovery
/// row: the row path from [`discovery_virtual_row_target`] when that page's
/// Discovery shelves are actually virtualized (TV, or phone vertical Discovery),
/// else the bare card key (eager
/// shelves and horizontal `virtual_cols`, whose item keys *are* card keys, both
/// resolve the bare form). Callers whose target row is already mounted (the
/// shelf heading's `row_entry`, `tv_follow`'s remembered card — focus just landed
/// in that row) must keep the bare key: the row path would resolve only against
/// the vertical list, while the bare key is what mounts the card's horizontal
/// column window, and neither selector alone does both jobs. Those callers queue
/// this only for the unmounted-row case and follow with the bare key (see the
/// Discovery end card in `media_card`); `focus_when_shown(card_key)` is unaffected
/// either way, since focus asks search realised elements by the bare key.
pub(crate) fn discovery_reveal_key(s: &State, card_key: &str) -> String {
    if rotation_carousels_on(s) || !(on_tv() || phone_layout()) { return card_key.to_string(); }
    // Both homes usually carry the same shelf ids, so the current destination's
    // page must win: a row path built for the other page matches no row key here.
    let first = s.dest.home_index().or(if crate::stage_static_client() { Some(0) } else { None });
    let order = match first { Some(f) => [f, 1 - f], None => [0, 1] };
    for i in order {
        let Some(home) = &s.homes[i] else { continue };
        if !vertical_discovery_home(home) { continue; }
        if let Some(key) = discovery_virtual_row_target(i, home.shelves.iter(), card_key) { return key; }
    }
    card_key.to_string()
}

/// Row-identity version for the vertical Discovery list: Rune reuses the previous
/// key list without re-evaluating keys while this is unchanged, so it must change
/// whenever a row key could change (`"{line}-row"`, `line = "line-{page}-{id}"`).
/// The page is hashed explicitly (not just via `line`) because Movies and Shows
/// share shelf ids/counts (core sends `trending`/`new`/`popular` for both) while
/// the list element's own key is page-independent, so an id-only hash would keep
/// the previous page's row keys across a Movies↔Shows switch. Each descriptor
/// contributes its line (page + id, in order), its card count and its estimated
/// height (which carries wide/poster and card-width changes), so swaps, inserts,
/// removals and flips all bump it. Title or item-content changes under the same
/// id/count deliberately keep the version: the keys are unchanged and mounted
/// rows rebuild content from the fresh descriptors.
fn discovery_rows_version(page_i: usize, descs: &[DiscoveryShelf], heights: &[f32]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    page_i.hash(&mut hasher);
    descs.len().hash(&mut hasher);
    for (d, h) in descs.iter().zip(heights.iter()) {
        d.line.hash(&mut hasher);
        d.count.hash(&mut hasher);
        h.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

/// A Discovery shelf's card focus keys (`"{id}-{n}"` for `n in 0..count`), generated only
/// for a shelf actually being built (`discovery_shelf_view`); the descriptor keeps just
/// the count so unmounted shelves format no keys on every root build.
fn discovery_shelf_keys(d: &DiscoveryShelf) -> Vec<String> {
    (0..d.count).map(|n| format!("{}-{n}", d.id)).collect()
}

/// Estimated height of one built Discovery shelf, from the same geometry
/// `media_card` lays out: the heading row (10pt pad + section-title line height) +
/// the shelf col's 12pt gap + the strip's 4pt vertical padding + the card slot
/// (`total_h` = `top` (default `Adorn` overhang 4pt + 1pt) + art height + caption
/// reservation (TV tokens or phone 96/116pt), grown by the card-growth setting, plus
/// its 2pt pad). The inter-shelf 12pt gap is the virtual element's own gap and the
/// 48pt bottom pad its padding, so neither is counted here. Measured heights replace
/// the estimate once a shelf mounts; this only has to stay close before then (an
/// empty shelf is just heading + gap + strip padding). Pure so both TV and phone
/// estimates are testable.
fn discovery_shelf_height_for(tv: bool, compact: bool, wide: bool, width: f32, count: usize, grow: f32) -> f32 {
    let heading_size = if compact { 16.0 } else if tv { tv_metrics::SECTION_TITLE } else { 20.0 };
    let heading = 10.0 + heading_size * 1.25;
    if count == 0 { return heading + 12.0 + 4.0; }
    let art_h = if wide {
        (width * 9.0 / 16.0).max(if tv { tv_metrics::CARD_H_FLOOR_WIDE } else { 110.0 })
    } else {
        width * 1.5
    };
    let captions = if wide {
        if tv { tv_metrics::CARD_CAPTION_WIDE_H } else { 116.0 }
    } else if tv { tv_metrics::CARD_CAPTION_H } else { 96.0 };
    let top = 4.0 + 1.0;
    let slot = (top + art_h + captions) * grow + 2.0;
    heading + 12.0 + 4.0 + slot
}

fn discovery_shelf_height(s: &State, d: &DiscoveryShelf) -> f32 {
    discovery_shelf_height_for(on_tv(), compact(), d.wide, d.width, d.count, card_grow(s))
}

/// Builds one Discovery shelf (heading + carousel) from its captured descriptor: the
/// lazy twin of the eager shelf the loop built before, with the same heading,
/// `row_entry`, lookahead-wrapped cards and warm-the-next-shelf `on_visible`. The
/// carousel itself decides eager vs horizontal-virtual via `carousel_keys_virtual`
/// (this path only runs with rotation off, so its cards are non-rotating).
fn discovery_shelf_view(s: &State, page_i: usize, d: &DiscoveryShelf) -> El {
    let mut heading = row().w_full().items_center().pl(page_start() + content_inset()).pr(right_pad()).pt(10.0).gap(8.0)
        .child(section_title(&d.title).truncate().shrink());
    if d.count > 0 { heading = heading.row_entry(discovery_shelf_keys(d), Some(d.carousel_key.clone()), Some(d.line.clone())); }
    let items = d.items.clone();
    let ahead = lookahead(&items, d.wide, d.ahead_n);
    let id = d.id.clone();
    let line_c = d.line.clone();
    let width = d.width;
    let wide = d.wide;
    let shelf_index = d.index;
    let carousel = carousel_keys_virtual(s, d.carousel_key.clone(), page_start() + content_inset(), discovery_shelf_keys(d), width,
        move |s: &State, n| {
            if wide {
                            wide_card(s, &items[n], width, format!("{id}-{n}"), Some(&line_c), false, (&ahead, n))
                        } else {
                            poster_card_in(s, &items[n], width, format!("{id}-{n}"), Some(&line_c), false, Some((&ahead, n)))
                        }
        })
        .on_shown(move |s: &mut State, visible, _| {
            if !visible { return; }
            if let Some(home) = &s.homes[page_i] {
                // One shelf ahead of speculative warming on TV/phone (the next shelf's own
                // visible cards fetch foreground art when scrolled to).
                for next in home.shelves.iter().skip(shelf_index + 1).take(1) {
                    s.warm_shelf(next);
                }
            }
        });
    col().key(d.line.clone()).w_full().gap(12.0).child(heading).child(carousel)
}

/// The Discovery shelves as one vertical `virtual_rows` list (TV/phone, rotation off —
/// see `home_page`): rows are whole shelves built by `discovery_shelf_view`, heights known
/// per shelf from `discovery_shelf_height`, overscan one viewport each side so the
/// next shelf is always mounted for a Down step. The list sits in the page scroll
/// (`"page"`). Revealing a card in an *unmounted* row needs the row path
/// `"{line}-row/{card_key}"` (`discovery_reveal_key`): a bare card key matches only
/// the horizontal `virtual_cols` item keys, never these `"{line}-row"` item keys.
/// Callers whose row is already mounted (`row_entry` from the shelf's own heading,
/// `tv_follow`'s remembered card after focus lands in the row) correctly use the
/// bare key, which is also what mounts the card's horizontal column.
fn discovery_shelves_virtual(s: &State, page_i: usize, descs: std::rc::Rc<[DiscoveryShelf]>) -> El {
    let heights: std::rc::Rc<[f32]> = descs.iter().map(|d| discovery_shelf_height(s, d)).collect::<Vec<_>>().into();
    let est = heights.iter().copied().fold(0.0f32, f32::max).max(1.0);
    let version = discovery_rows_version(page_i, &descs, &heights);
    let row_keys = descs.clone();
    let rows = descs.clone();
    let row_heights = heights.clone();
    col().key("discovery-shelves-rows").w_full().growth(GrowthSpec::default()).gap(12.0).pb(48.0)
        .virtual_overscan(if on_tv() { 1.0 } else { 0.5 }, 0.5)
        .virtual_rows_version(version)
        .virtual_row_heights_version(version)
        .virtual_rows(descs.len(),
            est,
            move |_: &State, r| Cow::Owned(format!("{}-row", row_keys[r].line)),
            move |s: &State, r| discovery_shelf_view(s, page_i, &rows[r]))
        .virtual_row_heights(move |_: &State, r| row_heights[r])
}

#[cfg(test)]
mod discovery_virtual_tests {
    use super::{consume_skip_memory, discovery_end_target_with, discovery_rows_version, discovery_shelf_height_for, discovery_virtual_row_target, hero_url, is_tv_nav_focus, nav_exit_returns_to_top, phone_layout_for, remembered_focus_scope, reveal_remembered_card, rotating_entry_index, row_entry_redirect, Card, DiscoveryShelf, Home, Shelf};

    fn desc(page: usize, id: &str, count: usize) -> DiscoveryShelf {
        DiscoveryShelf {
            index: 0,
            id: id.to_string(),
            title: String::new(),
            items: vec![Card::default(); count].into(),
            wide: false,
            width: 124.0,
            ahead_n: 1,
            line: format!("line-{page}-{id}"),
            carousel_key: format!("shelf-{page}-{id}"),
            count,
        }
    }

    fn shelf(id: &str, count: usize) -> Shelf {
        Shelf { id: id.to_string(), items: vec![Card::default(); count].into(), ..Default::default() }
    }

    fn home_with(featured: bool, shelves: &[(&str, usize)]) -> Home {
        Home {
            featured: if featured { vec![Card::default()] } else { Vec::new() },
            shelves: shelves.iter().map(|(id, count)| shelf(id, *count)).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn rotating_entry_index_uses_remembered_active_only_when_rotating() {
        assert_eq!(rotating_entry_index(true, 6, Some(4)), 4);
        assert_eq!(rotating_entry_index(true, 6, None), 0);
        assert_eq!(rotating_entry_index(true, 6, Some(6)), 0, "out of range falls back to first");
        assert_eq!(rotating_entry_index(false, 6, Some(4)), 0, "non-rotating keeps first");
        assert_eq!(rotating_entry_index(true, 1, Some(0)), 0, "single-card rail never rotates");
    }

    #[test]
    fn discovery_end_target_uses_remembered_rotating_active_card() {
        let home = home_with(false, &[("server-recent", 2), ("trending", 6), ("popular", 4)]);
        let active = |ck: &str| (ck == "shelf-0-trending").then_some(4);
        assert_eq!(discovery_end_target_with(0, &home, true, active).as_deref(), Some("trending-4"));
        assert_eq!(discovery_end_target_with(0, &home, false, active).as_deref(), Some("trending-0"));
        assert_eq!(discovery_end_target_with(0, &home, true, |_| Some(6)).as_deref(), Some("trending-0"), "out of range");
        assert_eq!(discovery_end_target_with(0, &home, true, |ck| (ck == "shelf-1-trending").then_some(5)).as_deref(), Some("trending-0"), "other page's carousel ignored");
        // Featured hero still wins, and a shelf with only server-recent has no target.
        assert_eq!(discovery_end_target_with(1, &home_with(true, &[("trending", 6)]), true, |_| Some(5)).as_deref(), Some("hero-1"));
        assert_eq!(discovery_end_target_with(0, &home_with(false, &[("server-recent", 3)]), true, |_| Some(1)), None);
    }

    #[test]
    fn rotating_end_card_target_consumes_keyed_skip_once() {
        let home = home_with(false, &[("trending", 6)]);
        let target = discovery_end_target_with(0, &home, true, |_| Some(4)).unwrap();
        assert_eq!(target, "trending-4");
        let mut skip = Some(target.clone());
        let landing = consume_skip_memory(&mut skip, "trending-4");
        assert!(landing);
        assert_eq!(skip, None, "one-shot skip consumed by the exact target");
        assert!(!row_entry_redirect(landing, None, "line-0-trending", true));
        assert!(row_entry_redirect(consume_skip_memory(&mut skip, "trending-2"), None, "line-0-trending", true), "next landing redirects again");
    }

    #[test]
    fn phone_layout_waits_for_chrome_init_on_android() {
        // Before CHROME is installed on Android, default tv:false must not classify
        // an Android TV as a phone (warm/preload need TV rendition/counts).
        assert!(!phone_layout_for(false, true, false, false));
        assert!(phone_layout_for(false, true, true, false));
        assert!(!phone_layout_for(false, true, true, true));
        assert!(!phone_layout_for(false, false, true, false));
        assert!(phone_layout_for(true, false, false, false), "desktop preview override");
        assert!(phone_layout_for(true, true, false, false), "forced override");
    }

    #[test]
    fn remembered_focus_scope_uses_vertical_row_key_only_where_mounted() {
        let home = home_with(true, &[("diag-wide", 8), ("diag-posters", 12), ("diag-more", 2), ("server-recent", 4)]);
        // TV/phone vertical Discovery rows are mounted under `{line}-row`; the shelf's own
        // `line` key is replaced by virtual_rows, so scoping there would never match.
        assert_eq!(remembered_focus_scope("line-0-diag-wide", Some(0), Some(&home), true, false, false), "line-0-diag-wide-row");
        assert_eq!(remembered_focus_scope("line-0-diag-posters", Some(0), Some(&home), false, true, false), "line-0-diag-posters-row");
        // server-recent stays eager in Your Content: its line key remains the ancestor.
        assert_eq!(remembered_focus_scope("line-0-server-recent", Some(0), Some(&home), true, false, false), "line-0-server-recent");
        // Eager shelves (rotation on, desktop, other page, personal lines) keep the line scope.
        assert_eq!(remembered_focus_scope("line-0-diag-wide", Some(0), Some(&home), true, false, true), "line-0-diag-wide");
        assert_eq!(remembered_focus_scope("line-0-diag-wide", Some(0), Some(&home), false, false, false), "line-0-diag-wide");
        assert_eq!(remembered_focus_scope("line-1-diag-wide", Some(0), Some(&home), true, false, false), "line-1-diag-wide");
        assert_eq!(remembered_focus_scope("personal-watching-all", Some(0), Some(&home), true, false, false), "personal-watching-all");
        assert_eq!(remembered_focus_scope("line-0-diag-wide", None, None, true, false, false), "line-0-diag-wide");
        // Vertical gating needs at least three non-server-recent Discovery shelves.
        let eager = home_with(true, &[("diag-wide", 8), ("server-recent", 4)]);
        assert_eq!(remembered_focus_scope("line-0-diag-wide", Some(0), Some(&eager), true, false, false), "line-0-diag-wide");
        // Duplicate card keys across rows stay scoped: each row gets a distinct ancestor.
        assert_ne!(
            remembered_focus_scope("line-0-diag-wide", Some(0), Some(&home), true, false, false),
            remembered_focus_scope("line-0-diag-more", Some(0), Some(&home), true, false, false),
        );
    }

    #[test]
    fn remembered_reveal_gate_covers_tv_and_phone_vertical() {
        // Phone uses the vertical row path when vertical Discovery applies,
        // but keeps TV's behavior and the pure reveal gate for both.
        assert!(reveal_remembered_card(true, false, false, false));
        assert!(reveal_remembered_card(true, false, true, false), "TV rotating keeps reveal");
        assert!(reveal_remembered_card(false, true, false, true));
        assert!(!reveal_remembered_card(false, true, false, false), "phone horizontal-only/eager keeps bare path");
        assert!(!reveal_remembered_card(false, true, true, true));
        assert!(!reveal_remembered_card(false, false, false, true), "desktop stays unchanged");
    }

    #[test]
    fn discovery_shelf_height_matches_phone_and_tv_card_geometry() {
        // Phone compact poster, 1.08 grow: heading (10 + 16*1.25 = 30) + gap 12
        // + strip py 4 + slot ((5 + 150 + 96)*1.08 + 2) = 32 + 273.08 = 305.08.
        let phone_poster = discovery_shelf_height_for(false, true, false, 100.0, 8, 1.08);
        assert!((phone_poster - (30.0 + 12.0 + 4.0 + (5.0 + 150.0 + 96.0) * 1.08 + 2.0)).abs() < 0.01);
        // Phone compact wide: art floor 110 and wide caption 116.
        let phone_wide = discovery_shelf_height_for(false, true, true, 200.0, 8, 1.08);
        assert!((phone_wide - (46.0 + (5.0 + (200.0 * 9.0 / 16.0) + 116.0) * 1.08 + 2.0)).abs() < 0.01);
        // Phone wide narrow enough to hit the 110pt floor.
        let phone_wide_floor = discovery_shelf_height_for(false, true, true, 100.0, 8, 1.0);
        assert!((phone_wide_floor - (46.0 + 5.0 + 110.0 + 116.0 + 2.0)).abs() < 0.01);
        // TV keeps TV caption tokens (wide 99, poster 82) and 14.5pt heading
        // (10 + 14.5*1.25 = 28.125), not the phone's 96/116 + 30.
        let tv_wide = super::tv_metrics::CARD_CAPTION_WIDE_H;
        let expected_tv = 10.0 + super::tv_metrics::SECTION_TITLE * 1.25 + 12.0 + 4.0
            + (5.0 + (200.0_f32 * 9.0 / 16.0).max(super::tv_metrics::CARD_H_FLOOR_WIDE) + tv_wide) * 1.0 + 2.0;
        assert!((discovery_shelf_height_for(true, false, true, 200.0, 8, 1.0) - expected_tv).abs() < 0.01);
        // Empty shelf is heading + gap + strip padding only.
        assert!((discovery_shelf_height_for(false, true, false, 100.0, 0, 1.08) - 46.0).abs() < 0.01);
    }

    #[test]
    fn hero_uses_small_backdrop_on_phone() {
        assert!(hero_url("/a.jpg", 400.0, true).ends_with("/t/p/w780/a.jpg") && hero_url("/a.jpg", 1600.0, true).ends_with("/t/p/w780/a.jpg"));
        let of = |px| { let url = crate::net::hero_at("/a.jpg", px); url[url.find("/t/p/").unwrap()..].to_string() };
        assert_eq!(of(1000.0), "/t/p/w1280/a.jpg");
        // The original is 3840 wide: no more of it is kept than the window shows.
        assert_eq!(of(1600.0), "/t/p/original/a.jpg#1920");
        assert_eq!(of(2560.0), "/t/p/original/a.jpg#2560");
    }

    #[test]
    fn rows_version_changes_with_page_even_when_descriptors_match() {
        // Movies and Shows share shelf ids/counts (core sends the same shelves for
        // both) and the list element key is page-independent, so the page must be
        // in the hash explicitly: identical descriptors built for page 0 and 1
        // (same lines included) still version differently, while the same page
        // and descriptors are stable across rebuilds.
        let heights = [300.0f32, 320.0];
        let descs: Vec<DiscoveryShelf> = (0..2).map(|_| desc(0, "trending", 14)).collect();
        assert_eq!(discovery_rows_version(0, &descs, &heights), discovery_rows_version(0, &descs, &heights));
        assert_ne!(discovery_rows_version(0, &descs, &heights), discovery_rows_version(1, &descs, &heights));
        // Real per-page lines differ too, and must also bump.
        let shows: Vec<DiscoveryShelf> = (0..2).map(|_| desc(1, "trending", 14)).collect();
        assert_ne!(discovery_rows_version(0, &descs, &heights), discovery_rows_version(1, &shows, &heights));
    }

    #[test]
    fn rows_version_changes_with_order_count_and_height() {
        let heights = [300.0f32, 320.0];
        let a = vec![desc(0, "trending", 14), desc(0, "popular", 14)];
        let reordered = vec![desc(0, "popular", 14), desc(0, "trending", 14)];
        assert_ne!(discovery_rows_version(0, &a, &heights), discovery_rows_version(0, &reordered, &heights));
        let longer = vec![desc(0, "trending", 15), desc(0, "popular", 14)];
        assert_ne!(discovery_rows_version(0, &a, &heights), discovery_rows_version(0, &longer, &heights));
        assert_ne!(discovery_rows_version(0, &a, &heights), discovery_rows_version(0, &a, &[301.0, 320.0]));
    }

    #[test]
    fn virtual_row_target_builds_row_path_only_for_discovery_cards() {
        let shelves = vec![shelf("trending", 3), shelf("server-recent", 2), shelf("diag-wide", 8)];
        let on = |page: usize, key: &str| discovery_virtual_row_target(page, shelves.iter(), key);
        assert_eq!(on(1, "trending-2").as_deref(), Some("line-1-trending-row/trending-2"));
        assert_eq!(on(0, "trending-3"), None, "index past the shelf end is not a card");
        assert_eq!(on(0, "server-recent-0"), None, "server-recent stays eager, never a virtual row");
        assert_eq!(on(0, "diag-wide-7").as_deref(), Some("line-0-diag-wide-row/diag-wide-7"), "hyphenated shelf id parses by last segment");
        assert_eq!(on(0, "hero-0"), None);
        assert_eq!(on(0, "trending-discovery-0"), None);
        assert_eq!(on(0, "trending-x"), None);
        assert_eq!(on(0, "watching-discovery-movies"), None);
    }

    #[test]
    fn tv_nav_focus_mirrors_top_bar_stops() {
        for key in ["nav-0", "nav-1", "nav-2", "nav-3", "nav-4", "nav-search", "nav-downloads", "nav-settings"] {
            assert!(is_tv_nav_focus(Some(key)), "{key}");
        }
        for key in ["nav-5", "nav-", "nav-x", "tabs", "tv-topbar", "title-back", "hero-0"] {
            assert!(!is_tv_nav_focus(Some(key)), "{key}");
        }
        assert!(!is_tv_nav_focus(None));
    }

    #[test]
    fn nav_exit_returns_to_top_only_on_exit_to_a_nav_stop() {
        // The exit transition to a nav stop on TV (the one case that glides home).
        assert!(nav_exit_returns_to_top(false, true, false, Some("nav-2")));
        assert!(nav_exit_returns_to_top(false, true, false, Some("nav-search")));
        // Every other transition must not scroll the page: entering content,
        // moving within the bar/page, off TV, Live, and non-nav exits.
        assert!(!nav_exit_returns_to_top(true, true, false, Some("nav-2")));
        assert!(!nav_exit_returns_to_top(false, true, true, Some("nav-2")));
        assert!(!nav_exit_returns_to_top(false, false, false, Some("nav-2")));
        assert!(!nav_exit_returns_to_top(false, true, false, Some("title-back")));
        assert!(!nav_exit_returns_to_top(false, true, false, None));
    }
}

fn home_page(s: &State, i: usize, w: f32, h: f32) -> El {
    // No separate "On your server" scope page: Library already is that catalogue (same owned
    // grid, type chips, filters and downloads), so Movies/Shows are personal shelves + Discovery.
    let mut page = col().w_full().pt(page_header() + 8.0).gap(if on_tv() { tv_metrics::GAP_SECTION } else { 12.0 });
    let mut your_content = col().key("your-content").w_full().gap(if on_tv() { tv_metrics::GAP_SECTION } else { 12.0 }).pt(if compact() { 14.0 } else if on_tv() { tv_metrics::SECTION_TOP_PAD } else { 28.0 });
    // Its heading only over something: what is theirs here, or how to get something.
    let bare = s.homes[i].as_ref().is_some_and(|h| h.shelves.is_empty() && h.all.is_empty() && h.featured.is_empty());
    let to_add = bare && (discovery::full(s) || s.playlists.as_ref().is_some_and(|p| p.is_empty()));
    let theirs = to_add || personal_shelf_target(s, Some(i == 1), false).is_some()
        || s.homes[i].as_ref().is_some_and(|h| h.shelves.iter().any(|x| x.id == "server-recent" && !x.items.is_empty()));
    if theirs { your_content = your_content.child(browse_section_title(if i == 1 { "Your Shows" } else { "Your Movies" }, Some("Your watchlist, viewing activity and media library.")).key("yours")); }
    // Where the Your Content end cards jump: this home's Discovery hero, else the first
    // Discovery shelf's entry card (its remembered rotating active card when the rail
    // rotates); None while the catalogue is still loading or has neither.
    let discovery_target = discovery_end_target(s, i);
    your_content = personal_sections(s, Some(i == 1), your_content, w, discovery_target.as_deref());
    let mut discovery_content = col().w_full().gap(if on_tv() { tv_metrics::GAP_SECTION } else { 12.0 }).pt(if !theirs { 0.0 } else if compact() { 64.0 } else if on_tv() { tv_metrics::DISCOVERY_TOP_PAD } else { 96.0 })
        .child(browse_section_title("Discovery", Some("Explore featured titles, trending picks and more to watch.")));
    let mut discovery_shelves = col().w_full().gap(12.0).pb(48.0);
    let Some(home) = &s.homes[i] else {
        return page.child(your_content).child(discovery_section(s, discovery_content.child(el().pl(page_start() + content_inset()).pr(right_pad()).child(label("Loading your catalogue…", 15.0, 500.0, c(DIM)).wrap())), w));
    };
    // Nothing to browse here yet: how to get something, and what is free.
    if to_add {
        your_content = your_content.child(free::add_source(s, i));
        let found = (i == 0).then(|| discovery::section(s, w, h, false)).flatten();
        return page.child(your_content).children(found.map(|d| col().w_full().gap(12.0).pt(if on_tv() { tv_metrics::GAP_SECTION } else { 28.0 }).pb(48.0).child(browse_section_title("Discovery", None)).child(d)));
    }
    // Vertical virtualization of the Discovery shelves: TV only, rotation off (the
    // rotating rail keeps its exact eager shelves), and only with at least three
    // non-empty Discovery shelves — below that the eager column is already small and
    // mounting every shelf keeps focus simplest. Shelves are captured as descriptors
    // in the loop and mounted by `discovery_shelves_virtual` after it; Your Content
    // (personal shelves + server-recent) stays eager above Discovery, and the hero
    // and Discovery title stay mounted before the list either way.
    // TV and phones lazy-mount Discovery shelves as vertical rows, and each long shelf its cards
    // (`shelf_virtual_eligible`); desktop keeps the eager column.
    let vertical_discovery = (on_tv() || phone_layout()) && !rotation_carousels_on(s) && vertical_discovery_home(home);
    let mut discovery_descs: Vec<DiscoveryShelf> = Vec::new();
    // The D-pad's rows, in the order the page shows them: server-recent sits in Your Content, above the hero.
    let card_keys = |shelf: &Shelf| (0..shelf.items.len()).map(|n| format!("{}-{n}", shelf.id)).collect::<Vec<_>>();
    for shelf in home.shelves.iter().filter(|shelf| shelf.id == "server-recent" && !shelf.items.is_empty()) {
        let mut stops = card_keys(shelf);
        if on_tv() && discovery_target.is_some() { stops.push(format!("server-recent-discovery-{i}")); }
        nav_row(s, &format!("line-{i}-{}", shelf.id), stops, Some(format!("seeall-{i}-{}", shelf.id)), &format!("shelf-{i}-{}", shelf.id));
    }
    if on_tv() && !home.featured.is_empty() {
        let stops = [format!("hero-{i}"), "hero-prev".into(), "hero-details".into(), "hero-next".into()].into();
        s.nav_rows.borrow_mut().push(crate::nav_grid::Row { line: format!("hero-{i}"), stops, own_sideways: true, ..Default::default() });
    }
    for shelf in home.shelves.iter().filter(|shelf| shelf.id != "server-recent") {
        nav_row(s, &format!("line-{i}-{}", shelf.id), card_keys(shelf), None, &format!("shelf-{i}-{}", shelf.id));
    }

    for (index, shelf) in home.shelves.iter().enumerate() {
        let line = format!("line-{i}-{}", shelf.id);
        let wide = shelf.style == "wide";
        let width = if wide { if on_tv() { tv_metrics::WIDE_CARD_W } else { 310.0 } } else if on_tv() { (watchlist_width(w) + tv_metrics::SHELF_POSTER_EXTRA).min(tv_metrics::SHELF_POSTER_MAX) } else { (watchlist_width(w) + 10.0).min(146.0) };
        // A screenful of speculative art ahead elsewhere; half a screenful on TV, where
        // every visible card's own foreground request + decode already saturates the CPU
        // (and each lookahead callback re-requested the same shifted window per card).
        let screenful = (w / (width + if on_tv() { tv_metrics::CARD_GAP } else { 14.0 })).ceil() as usize;
        // Captured for the vertical list instead of built now (see `vertical_discovery`
        // above); TV uses its tier's ahead count, phone keeps one card ahead.
        if vertical_discovery && shelf.id != "server-recent" {
            discovery_descs.push(DiscoveryShelf {
                index,
                id: shelf.id.clone(),
                title: shelf.title.clone(),
                items: shelf.items.clone(),
                wide,
                width,
                ahead_n: if on_tv() { (screenful / 2).max(1) } else { 1 },
                line: line.clone(),
                carousel_key: format!("shelf-{i}-{}", shelf.id),
                count: shelf.items.len(),
            });
            continue;
        }
        let ahead_n = if on_tv() { (screenful / 2).max(1) } else if phone_layout() { 1 } else { screenful };
        let ahead = lookahead(&shelf.items, wide, ahead_n);
        let mut keys: Vec<String> = shelf.items.iter().enumerate().map(|(n, _)| format!("{}-{n}", shelf.id)).collect();
        let carousel_key = format!("shelf-{i}-{}", shelf.id);
        // Rotating only as `carousel_at_keys` will decide it (items plus the TV end card below).
        let has_end_card = shelf.id == "server-recent" && on_tv() && discovery_target.is_some();
        let rotating = rotation_carousels_on(s) && shelf.items.len() + usize::from(has_end_card) > 1;
        // server-recent sits in Your Content, above Discovery: on TV it gets the same end card
        // as the personal shelves. Discovery shelves themselves never do.
        let end_target: Option<String> = if shelf.id == "server-recent" && on_tv() { discovery_target.clone() } else { None };
        if end_target.is_some() { keys.push(format!("server-recent-discovery-{i}")); }
        // A partially exposed shelf may not yet meet Rune's half-visible threshold.
        // See all only where it routes somewhere meaningful: the server-recent shelf -> Library
        // filtered to this home's type (the same owned catalogue, with Library's own filters).
        let mut shelf_head = row().w_full().items_center().pl(page_start() + content_inset()).pr(right_pad()).pt(10.0).gap(8.0)
            .child(section_title(&shelf.title).truncate().shrink());
        if shelf.id == "server-recent" {
            shelf_head = shelf_head.child(el().key(format!("seeall-{i}-{}", shelf.id)).h(if on_tv() { tv_metrics::VIEW_ALL_H } else if compact() { TOUCH } else { 28.0 }).px(10.0).radius(if on_tv() { 15.0 } else if compact() { TOUCH / 2.0 } else { 14.0 }).center().cursor(Cursor::Pointer)
                .fill(white(0.08)).hover_fill(white(0.16)).tv()
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    s.lib_type = if i == 0 { 1 } else { 2 };
                    s.genres[6].clear();
                    s.menu = None;
                    s.select(Dest::Library, tx);
                })
                .child(label("See all", if on_tv() { tv_metrics::VIEW_ALL_LABEL } else { 12.0 }, 600.0, c(0xD8D5D0))));
        }
        if !keys.is_empty() { shelf_head = shelf_head.row_entry(keys.clone(), Some(carousel_key.clone()), Some(line.clone())); }
        // Lazy on TV past the shelf threshold (the server-recent shelf here, and any
        // Discovery shelf when the vertical list above is not in play): the closure
        // captures the items once and the end card, when present, is its last index.
        // Every other case keeps the eager cards exactly as before.
        let carousel_el = if shelf_virtual_eligible(s, keys.len()) || shelf_goes_round(s, keys.len(), width, w) {
            let items = shelf.items.clone();
            let count = shelf.items.len();
            let shape = if wide { DiscoverShape::Wide } else { DiscoverShape::Poster };
            let line_c = line.clone();
            carousel_round(s, carousel_key.clone(), page_start() + content_inset(), keys.clone(), width, w,
                move |s: &State, n, key| {
                    if n < count {
                        if wide {
                            wide_card(s, &items[n], width, key, Some(&line_c), rotating, (&ahead, n))
                        } else {
                            poster_card_in(s, &items[n], width, key, Some(&line_c), rotating, Some((&ahead, n)))
                        }
                    } else {
                        discovery_end_card(s, width, key, Some(&line_c), shape, end_target.as_deref().unwrap_or_default(), rotating)
                    }
                })
        } else {
            let mut cards: Vec<El> = shelf.items.iter().enumerate().map(|(n, card)| if wide {
                            wide_card(s, card, width, format!("{}-{n}", shelf.id), Some(&line), rotating, (&ahead, n))
                        } else {
                            poster_card_in(s, card, width, format!("{}-{n}", shelf.id), Some(&line), rotating, Some((&ahead, n)))
                        }).collect();
            if let Some(t) = &end_target {
                let shape = if wide { DiscoverShape::Wide } else { DiscoverShape::Poster };
                cards.push(discovery_end_card(s, width, format!("server-recent-discovery-{i}"), Some(&line), shape, t, rotating));
            }
            carousel_keys(s, carousel_key.clone(), keys.clone(), cards)
        };
        let shelf_view = col().key(line).w_full().gap(12.0).child(shelf_head)
            .child(carousel_el
            .on_shown(move |s: &mut State, visible, _| {
                if !visible { return; }
                if let Some(home) = &s.homes[i] {
                    // One shelf ahead of speculative warming on TV/phone (the next shelf's own
                    // visible cards fetch foreground art when scrolled to); two on desktop.
                    for next in home.shelves.iter().skip(index + 1).take(if on_tv() || phone_layout() { 1 } else { 2 }) {
                        s.warm_shelf(next);
                    }
                }
            }));
        if shelf.id == "server-recent" {
            your_content = your_content.child(shelf_view);
        } else {
            discovery_shelves = discovery_shelves.child(shelf_view);
        }
    }
    if vertical_discovery && !discovery_descs.is_empty() {
        let descs: std::rc::Rc<[DiscoveryShelf]> = discovery_descs.into();
        discovery_shelves = discovery_shelves_virtual(s, i, descs);
    }
    if home.featured.is_empty() {
        discovery_content = discovery_content.child(discovery_shelves);
    } else if compact() {
        // Hero art fades straight into the Discovery waves/shelves below (no extra opaque
        // canvas band over the shelves, which would cut a hole in the waves backdrop).
        let body = col().w_full().gap(12.0).child(hero(s, home, i, w, h))
            .child(el().key("discovery-shelves").w_full().child(discovery_shelves));
        if page_waves(s) {
            return col().w_full().child(page_head(your_content, discovery_content)).child(discovery_section_host(body));
        }
        discovery_content = discovery_content.child(el().key("discovery-body").w_full().child(body));
    } else if on_tv() {
        // TV keeps the section-level backdrop (waves behind the Discovery title as before).
        discovery_content = discovery_content.child(el().key("discovery-body").w_full()
            .child(col().w_full().gap(12.0).child(hero(s, home, i, w, h)).child(discovery_shelves)));
    } else {
        let body = col().w_full().gap(12.0).child(hero(s, home, i, w, h)).child(discovery_shelves);
        if page_waves(s) {
            return col().w_full().child(page_head(your_content, discovery_content)).child(discovery_section_host(body));
        }
        discovery_content = discovery_content.child(el().key("discovery-body").w_full().child(body));
    }
    // No Discovery content to show (no featured titles and no non-empty shelf other than
    // server-recent, which sits in Your Content above): don't render the Discovery heading or
    // section at all. The not-yet-loaded home above still shows its loading state; a later
    // home load with content renders Discovery normally (and discovery_target end cards).
    let has_discovery = !home.featured.is_empty()
        || home.shelves.iter().any(|sh| sh.id != "server-recent" && !sh.items.is_empty());
    if has_discovery {
        // No hero, so no waves but a TV's.
        let section = if !on_tv() { discovery_section_host(discovery_content) }
            else { discovery_section(s, discovery_content, w) };
        page.child(your_content).child(section)
    } else {
        page.child(your_content)
    }
}

/// The Discovery section host with its `on_visible` wave-polling gate. TV/phone and the
/// no-featured/loading blocks use this wrapped with the section-level waves in
/// `discovery_section`; everything else has them behind the page (see `page_waves`).
fn discovery_section_host(content: El) -> El {
    el().key("discovery").w_full()
        .on_shown(|s: &mut State, visible, tx| {
            s.waves_visible = visible;
            // Black covers them until then: at zero they aren't drawn at all.
            s.waves_opacity.set(if visible { 1.0 } else { 0.0 });
            // Start them now, not at poll's next look.
            if visible { tx.wake_after(std::time::Duration::ZERO); }
        })
        .child(content)
}

/// TV: wraps the Discovery section with its section-level ambient waves backdrop (the CPU tile,
/// see `waves_pixels_path`). The backdrop is absolute inside this section, so it scrolls with
/// Discovery and is absent behind Your Content; its top 150pt fade starts in the gap above the
/// hero. Phone and desktop mount the shader once at the root instead (see `page_waves`).
fn discovery_section(s: &State, content: El, w: f32) -> El {
    let mut host = el().key("discovery").w_full()
        .on_shown(|s: &mut State, visible, tx| {
            s.waves_visible = visible;
            // Start them now, not at poll's next look.
            if visible { tx.wake_after(std::time::Duration::ZERO); }
        });
    if on_tv() && s.waves_mode() != "off" {
        let wash = c(CANVAS);
        host = host
            .child(waves(s, w, 0.0).inert())
            .child(el().key("discovery-waves-fade").pin(Some(0.0), Some(0.0), Some(0.0), None).h(150.0).inert()
                .linear_gradient(std::f32::consts::PI, [
                    (0.0, wash),
                    (0.55, wash.alpha(0.58)),
                    (1.0, wash.alpha(0.0)),
                ]));
    }
    host.child(content)
}

/// Whether the waves are behind this page: Movies and Shows, under the hero, on everything but a TV (which has its own in
/// `discovery_section`). They stay put behind the scrolling page (a shader inside it is a layer, and one layer in a
/// scroller repaints the whole page every frame), and `page_head` and the hero's own wash cover them down to the first
/// shelf. Every other page is plain black.
pub(crate) fn page_waves(s: &State) -> bool {
    !on_tv() && s.waves_mode() != "off" && s.open.is_empty() && s.search_closed()
        && s.personal_collection.is_none()
        && s.dest.home_index().is_some_and(|i| s.homes[i].as_ref().is_some_and(|home| !home.featured.is_empty()))
}

/// Everything above the hero on Movies or Shows, on black, which hides the waves behind it: the page takes the art's
/// colour from the hero down.
fn page_head(your_content: El, title: El) -> El {
    col().key("page-head").w_full()
        // Pulled down past its top, and behind a desktop's header, the page is still black.
        .child(el().key("page-head-over").pin(Some(0.0), Some(-600.0), Some(0.0), None).h(600.0).fill(c(CANVAS)).inert())
        .child(col().w_full().fill(c(CANVAS)).pt(page_header() + 8.0).pb(12.0).gap(12.0).child(your_content).child(title))
}

fn browse_section_title(title: &str, description: Option<&str>) -> El {
    if compact() {
        // Phone: the blurb sits under the title, full width.
        let mut heading = col().w_full().pl(page_start() + content_inset()).pr(right_pad()).gap(4.0)
            .child(label(title, 30.0, 750.0, c(INK)));
        if let Some(description) = description {
            heading = heading.child(label(description, 14.0, 400.0, c(DIM)).wrap());
        }
        return heading;
    }
    // Desktop/TV: title left, its description beside it on the same text baseline, instead of a
    // second line under it. (Bottom-aligning put the small subtitle's baseline well below the
    // title's, which read as misalignment; baseline alignment lines the text up typographically.)
    // TV uses its native page-title token (22/700 physical, the 26/700 preview size at
    // density 2); desktop keeps its larger 38/750.
    let (title_size, title_weight) = if on_tv() { (tv_metrics::PAGE_TITLE, tv_metrics::PAGE_TITLE_WEIGHT) } else { (38.0, 750.0) };
    let mut heading = row().w_full().pl(page_start() + content_inset()).pr(right_pad()).gap(16.0).items_baseline()
        .child(label(title, title_size, title_weight, c(INK)).shrink());
    if let Some(description) = description {
        heading = heading.child(label(description, if on_tv() { tv_metrics::BODY } else { 14.0 }, 400.0, c(DIM)).wrap().grow(1.0));
    }
    heading
}

/// The hero: the featured title's art across the top, its logo, facts and overview, Details on the right.
/// How black the phone hero's art is at `y` (0 its top, 1 its foot): out of the black page above, darker under its title,
/// and into the page at its foot, as one shade.
fn phone_hero_shade(y: f32) -> f32 {
    let ramp = |a: f32, b: f32| ((y - a) / (b - a)).clamp(0.0, 1.0);
    let top = 1.0 - ramp(0.0, 0.22);
    let title = 0.6 * ramp(0.45, 1.0);
    let foot = 0.45 * ramp(0.55, 0.8) + 0.55 * ramp(0.8, 1.0);
    1.0 - (1.0 - top) * (1.0 - title) * (1.0 - foot)
}

/// How far in from the hero's side its arrow is.
const HERO_ARROW_IN: f32 = 12.0;

fn hero(s: &State, home: &Home, i: usize, w: f32, h: f32) -> El {
    // Grows with the window (the art is 16:9 and full width, so a fixed cap left a thin band at full screen). A phone's
    // is a little taller than wide, the art filling it from its middle.
    let height = if compact() { (w * 1.12).min(h * 0.6) } else if on_tv() { tv_metrics::hero_height(w, h) } else { (inner_h(h) * 0.65).clamp(280.0, (inner_w(w) * 9.0 / 16.0).max(280.0)) };
    let n = s.hero[i] % home.featured.len();
    let card = &home.featured[n];
    // Full width at its own aspect, from the top: the hero crops the bottom of the art, never the top.
    let backdrop = hero_art(s, card.backdrop.as_deref().or(card.poster.as_deref()), w, compact())
        .key(format!("hero-art-{}", card.key)).transition(rune::Transition::opacity());
    let facts = [card.rank.map(|r| format!("#{r} this week")), card.year.map(|y| y.to_string()), card.network.clone(), card.status.clone(),
        score_words(s, card.show, card.tmdb, card.rating), quality(card.quality).map(String::from)].into_iter().flatten().collect::<Vec<_>>().join("  ·  ");
    let mut text_block = col().max_w(if compact() { (w - 80.0).clamp(200.0, 330.0) } else if on_tv() { tv_metrics::HERO_TEXT_MAX_W.min(w - 41.0) } else { 600.0f32.min(w - 48.0) }).child(title_art(s, card.logo.as_deref(), &card.title, if compact() { (w - 96.0).clamp(180.0, 320.0) } else if on_tv() { (w - 54.0).clamp(170.0, tv_metrics::HERO_LOGO_MAX_W) } else { (w - 64.0).clamp(200.0, 440.0) }, if compact() { 62.0 } else if on_tv() { tv_metrics::HERO_LOGO_H } else { 130.0 })).child(el().h(if on_tv() { 9.0 } else { 10.0 }));
    if let Some(id) = card.tmdb.filter(|_| card.anime()) {
        let title = (card.show, id);
        text_block = text_block.on_shown(move |s: &mut State, visible, _| if visible { s.load_anime_score(title); });
    }
    if !facts.is_empty() { text_block = text_block.child(label(facts, if compact() { 13.0 } else if on_tv() { tv_metrics::BODY } else { 14.0 }, 500.0, c(0xD8D5D0)).truncate()); }
    if !compact() { if let Some(o) = &card.overview { text_block = text_block.child(label(o.clone(), if on_tv() { tv_metrics::BODY } else { 14.0 }, 400.0, c(0xDADADA)).wrap().max_lines(3).pt(if on_tv() { 10.0 } else { 12.0 })); } }
    let shared = std::rc::Rc::new(card.clone());
    let open = card.clone();
    // Desktop/phone use the shared glass over the hero art; TV keeps its established flat
    // translucent pill (no backdrop blur on TV).
    let details = row().key("hero-details").on_hover_change(hover(&shared)).tv_follow(&shared, None, "hero-details").h(if on_tv() { tv_metrics::HERO_PILL_H } else { 52.0 }).px(if on_tv() { 22.0 } else { 26.0 }).gap(if on_tv() { 5.0 } else { 6.0 }).radius(if on_tv() { tv_metrics::HERO_PILL_RADIUS } else { 26.0 }).items_center().cursor(Cursor::Pointer);
    let details = if on_tv() {
        details.fill(white(0.22)).border_gradient(1.0, white(0.42), white(0.16))
    } else {
        glass_live_art(details, 24.0)
    };
    // A free film can be played at once, and so can what is live; the art opens the film's page.
    let play = i == crate::FREE_HERO;
    let details = details.hover_fill(white(0.30))
        .tv().tv_context(&shared, None, "hero-details").tv_pointer_context(&shared, None, "hero-details")
        .on_press(move |s: &mut State, tx: &mut Tx| if play { s.play_featured(open.clone(), tx) } else { s.open_card(open.clone(), tx) })
        .child(icon(if play { &icons::PLAY } else { &icons::INFO }, if on_tv() { tv_metrics::HERO_PILL_ICON } else { 22.0 }).color(Color::WHITE)).child(label(if play { "Play" } else { "Details" }, if on_tv() { tv_metrics::BODY } else { 14.0 }, 600.0, Color::WHITE));
    let dots = row().gap(6.0).items_center().children((0..home.featured.len()).map(|d| {
        let sz = if on_tv() && !compact() { if d == n { 6.0 } else { 4.5 } } else if d == n { 7.0 } else { 5.0 };
        // Tiny dots are pointer/touch controls, not TV focus stops (too small for a remote and
        // unreachable from inside the hero art box); hero arrows stay as the TV stops. On a
        // phone the visible dot sits inside a 36pt touch wrapper (see the pin below).
        if compact() {
            el().key(format!("dot-{d}")).size(36.0, 36.0).center().cursor(Cursor::Pointer)
                .on_choose(move |s: &mut State, tx: &mut Tx| { s.hero[i] = d; s.hero_at = s.clock; tx.animated(); })
                .child(el().size(sz, sz).radius(sz / 2.0).fill(if d == n { Color::WHITE } else { white(0.4) }))
        } else {
            el().key(format!("dot-{d}")).size(sz, sz).radius(sz / 2.0).fill(if d == n { Color::WHITE } else { white(0.4) })
                .cursor(Cursor::Pointer).on_choose(move |s: &mut State, tx: &mut Tx| { s.hero[i] = d; s.hero_at = s.clock; tx.animated(); })
        }
    }));
    // Full-bleed on every form factor, as on desktop: the art runs edge to edge and its lower
    // shade fades into the page wash (no inset card, no border line around it).
    let wash = c(CANVAS);
    // The art fades out over its lower 45%, so nothing ends in a line on the page. Painted as the wash over the art
    // rather than a mask on it: the wash is all there is behind the art, so it is the same picture, and a mask is an
    // off-screen layer that keeps the whole page off Rune's scroll-only frames. Every fade down the art is one
    // gradient: each one more is another blend over half the screen.
    let shade = |angle: f32| el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).key(if angle > 3.0 { "hero-fade" } else { "hero-side" });
    let down = shade(std::f32::consts::PI);
    let down = if compact() {
        // Out of the black page above it, and dark enough under its title; its colour starts only at the foot.
        down.linear_gradient(std::f32::consts::PI, [0.0, 0.22, 0.45, 0.55, 0.675, 0.8, 0.9, 1.0].map(|y| (y, wash.alpha(phone_hero_shade(y)))))
    } else {
        down.linear_gradient(std::f32::consts::PI, [(0.0, wash), (0.30, wash.alpha(0.0)), (0.55, wash.alpha(0.0)), (0.8, wash.alpha(0.45)), (1.0, wash)])
    };
    let mut art_box = el().pin(Some(0.0), Some(0.0), Some(0.0), Some(24.0)).clip_rounded(0.0);
    art_box = art_box.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(backdrop));
    if !compact() {
        art_box = art_box.child(shade(std::f32::consts::FRAC_PI_2)
            .linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, black(0.75)), (0.35, black(0.45)), (0.7, black(0.0))]));
    }
    art_box = art_box.child(down);
    // The hero art itself is a focus stop (Return opens the featured title, a hold opens its
    // context menu), so entering Discovery from above — or leaving it upward — lands on the hero
    // as one coherent target; Details and the prev/next arrows stay as their own stops inside it,
    // and the dots stay pointer-only. No scroll pinning: Rune's minimal focus reveal moves the
    // page only when the landed stop is outside the visible safe region.
    // A TV's arrow is as far in as the words would be, and they reach up to it: they start beside it.
    let hero_inset = if !on_tv() || compact() { 44.0 } else if home.featured.len() > 1 { HERO_ARROW_IN + tv_metrics::HERO_ARROW + 10.0 } else { tv_metrics::PAGE_CONTENT_INSET };
    let hero_key = format!("hero-{i}");
    // Left/Right inside the hero is deterministic order, not Rune spatial focus (which skips a
    // focused container's own descendants and jumps to a shelf below): the root's on_key also
    // receives keys from focused descendants, walks these stops clamped at the ends, and consumes
    // Left/Right so it cannot fall through to another row. Up/Down/Enter fall through untouched.
    // Compact (phone) mounts no Details button, so it is not a stop there. Play it has.
    let hero_stops: Vec<String> = match (home.featured.len() > 1, compact() && !play) {
        (true, false) => vec!["hero-prev".to_string(), hero_key.clone(), "hero-details".to_string(), "hero-next".to_string()],
        (true, true) => vec!["hero-prev".to_string(), hero_key.clone(), "hero-next".to_string()],
        (false, false) => vec![hero_key.clone(), "hero-details".to_string()],
        (false, true) => vec![hero_key.clone()],
    };
    let mut hero = el().key(hero_key.clone()).w_full().h(height + 24.0)
        .focusable(true).press_on_return().no_focus_ring().focus_fill(white(0.08))
        .tv_follow(&shared, None, &hero_key)
        .tv_context(&shared, None, &hero_key)
        .tv_pointer_context(&shared, None, &hero_key)
        // Return/Enter on the focused art opens the featured title (pointer clicks on the art
        // hit the inner overlay's own on_press first; Details/arrows keep their nearer handlers).
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if let Some(card) = s.hero_card(i).cloned() { s.open_featured(card, tx); }
        })
        .on_key(move |_s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.mods.ctrl || ev.mods.cmd || ev.mods.alt || ev.mods.shift || ev.mods.logo { return false; }
            let step: isize = match ev.key { rune::Key::Left => -1, rune::Key::Right => 1, _ => return false };
            let Some(focused) = tx.focused().map(str::to_owned) else { return false };
            let Some(pos) = hero_stops.iter().position(|k| *k == focused) else { return false };
            let next = (pos as isize + step).clamp(0, hero_stops.len() as isize - 1) as usize;
            if next != pos { tx.focus_when_shown(hero_stops[next].clone(), true); }
            true
        })
        .on_shown(move |s: &mut State, visible, tx| {
            if visible {
                s.hero_at = s.clock;
                tx.wake_after(std::time::Duration::from_secs_f64(crate::HERO_INTERVAL));
            }
            s.hero_visible[i] = visible;
        })
        .child(hero_wash_with(wash, height + 24.0))
        .child(art_box);
    hero = hero.child(el().pin(if compact() { Some(16.0) } else { Some(page_start()) }, Some(0.0), if compact() { Some(16.0) } else { Some(0.0) }, Some(24.0))
        // Sideways turns the hero's pages; up and down scroll the page under the finger.
        .touch_drag_axis(true)
        .on_drag(move |s: &mut State, d: &mut rune::Drag, tx: &mut Tx| {
            if d.phase != Phase::Up || !d.touch { return; }
            let count = s.hero_home(i).map_or(0, |h| h.featured.len());
            if count <= 1 { return; }
            let cur = s.hero[i] % count;
            if d.dx < -60.0 { s.hero[i] = (cur + 1) % count; }
            else if d.dx > 60.0 { s.hero[i] = (cur + count - 1) % count; }
            else { return; }
            haptics::say(Feel::Tick);
            s.hero_at = s.clock;
            tx.animated();
        })
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if let Some(card) = s.hero_card(i).cloned() { s.open_featured(card, tx); }
        })
        .child({
            // The hero overlay row: title/facts + Details (non-compact).
            let overlay = if compact() {
                row().pin(Some(32.0), None, Some(32.0), Some(60.0)).items_end().gap(32.0)
            } else {
                row().pin(Some(page_start() + hero_inset), None, Some(page_right(hero_inset)), Some(if on_tv() { 51.0 } else { 24.0 + 36.0 })).items_end().gap(if on_tv() { 27.0 } else { 32.0 })
            };
            if compact() {
                overlay.child(text_block.children(play.then(|| row().pt(14.0).child(details))).grow(1.0).shrink())
            } else {
                overlay.child(text_block.grow(1.0).shrink()).child(details)
            }
        })
        .child(if compact() {
            dots.pin(None, None, Some(32.0), Some(18.0))
        } else {
            dots.pin(Some(page_start() + hero_inset), None, None, Some(if on_tv() { 32.0 } else { 24.0 + 14.0 }))
        }));
    // The hero root's focus_fill paints behind the opaque art, so when the art itself holds
    // focus (card_grow_focus == hero_key via tv_follow; Details/arrows set their own keys) draw
    // the focus cue on top of the artwork: a soft wash with a double inner rim. Inert, so
    // presses, the swipe drag and the arrows underneath are unaffected. On TV the rim is the
    // Compose card ring at full contrast (3pt white band, dark line just inside it); desktop
    // and phone keep the soft rim exactly as before.
    // There it is always mounted: added and removed with focus it rebuilt the page as each move began, and
    // fading out on a layer of its own it had every frame of the glide away paint the whole page.
    if on_tv() {
        let cover = || el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).inert();
        hero = hero
            .child(cover().key("hero-focus-overlay").fill(white(0.10)).live_opacity(&s.hero_lit))
            .child(cover().focus_ring_for(hero_key.clone(), TV_CARD_RING_W, tv_card_ring_offset(), Color::WHITE).focus_ring_always())
            .child(cover().focus_ring_for(hero_key.clone(), TV_CARD_RING_DARK_W + 0.5, tv_card_dark_ring_offset() - 0.5, black(0.35)).focus_ring_always());
    } else if s.card_grow_focus.as_deref() == Some(hero_key.as_str()) {
        hero = hero.child(
            el().key("hero-focus-overlay").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).inert()
                .fill(white(0.06)).border(2.5, white(0.30))
                .child(el().pin(Some(7.0), Some(7.0), Some(7.0), Some(7.0)).inert().border(1.0, white(0.14))),
        );
    }
    if home.featured.len() > 1 {
        let count = home.featured.len();
        let size = if compact() { 30.0 } else if on_tv() { tv_metrics::HERO_ARROW } else { 42.0 };
        for (previous, symbol, hint) in [(true, &icons::CHEVRON_LEFT, "Previous featured title"), (false, &icons::CHEVRON_RIGHT, "Next featured title")] {
            hero = hero.child(glass_circle_in_page(symbol, hint, size).key(if previous { "hero-prev" } else { "hero-next" })
                .pin(if previous { Some(page_start() + HERO_ARROW_IN) } else { None }, Some((height - size) / 2.0), if previous { None } else { Some(HERO_ARROW_IN) }, None)
                .focusable(true).press_on_return().tv().on_press(move |s: &mut State, tx: &mut Tx| {
                    let current = s.hero[i] % count;
                    s.hero[i] = if previous { (current + count - 1) % count } else { (current + 1) % count };
                    s.hero_at = s.clock;
                    tx.animated();
                }));
        }
    }
    hero
}

/// How large a title without a logo is set, and on how many lines, so that a long one is read whole.
fn title_size(name: &str, max_w: f32) -> (f32, usize) {
    // Rune measures text as it draws it, so this goes by a wide letter's width. Words don't fill their lines.
    let letters = |size: f32| max_w / (size * 0.6);
    let word = name.split_whitespace().map(|w| w.chars().count()).max().unwrap_or(0) as f32;
    let all = name.chars().count() as f32;
    [(44.0, 2), (36.0, 2), (30.0, 3), (24.0, 3)].into_iter()
        .find(|(size, lines)| word <= letters(*size) && all <= letters(*size) * (*lines as f32 - 0.4)).unwrap_or((20.0, 4))
}

/// The title's logo art (left-aligned, at its own shape), or its name until the logo loads.
/// The logo's visibility is reported to the image cache under a URL-derived owner (the
/// eager `get` stays, so a logo slot lost before ownership registered re-asks at build).
fn title_art(s: &State, logo: Option<&str>, name: &str, max_w: f32, max_h: f32) -> El {
    let url = logo.filter(|l| !l.is_empty()).map(|l| net::image(l, "w500"));
    let owner = url.as_ref().map(|u| format!("title-logo|{u}"));
    if let (Some(owner), Some(url)) = (owner.as_ref(), url.as_ref()) { s.images.note_present(owner, url); }
    let (size, lines) = title_size(name, max_w);
    let mut base = label(name.to_string(), size, 800.0, Color::WHITE).font(TextStyle::new(size, 800.0).lh(size * 1.15)).wrap().max_lines(lines).max_w(max_w);
    if let Some(img) = url.as_ref().and_then(|u| s.images.get(&s.handle, u)) {
        if let Some([iw, ih]) = img.size() {
            let ratio = iw as f32 / ih.max(1) as f32;
            let (mut lw, mut lh) = (max_h * ratio, max_h);
            if lw > max_w { lw = max_w; lh = max_w / ratio; }
            base = el().size(lw, lh).pixels_fit(img.pixels(), SurfaceFit::Fit);
        }
    }
    match (owner, url) {
        (Some(owner), Some(url)) => base.on_shown(move |s: &mut State, visible, _| {
            s.images.set_visible(&s.handle, &owner, &url, visible);
        }),
        _ => base,
    }
}

fn pill(t: &str, i: &'static rune::Icon, primary: bool) -> El {
    let (bg, fg) = if primary { (Color::WHITE, Color::BLACK) } else { (white(0.16), Color::WHITE) };
    row().h(46.0).px(22.0).gap(8.0).radius(23.0).items_center().fill(bg).cursor(Cursor::Pointer)
        .hover_brightness(if primary { 0.9 } else { 1.25 }).border(1.0, if primary { white(0.0) } else { white(0.25) })
        .child(icon(i, 18.0).color(fg)).child(label(t, 15.0, 600.0, fg))
}

// ---- search, Library ---------------------------------------------------------------------------------------------

/// What to show of what was found.
pub(crate) const FIND_ALL: u8 = 0;
const FIND_FILMS: u8 = 1;
const FIND_SHOWS: u8 = 2;
const FIND_CHANNELS: u8 = 3;
const FIND_GAMES: u8 = 4;
const FIND_PEOPLE: u8 = 5;

/// Everything a search found: the likeliest films and shows, then games, channels and people in a row each, then the rest
/// of the titles. Core says which kind comes first, as "espn" is a channel and "cavaliers" a team.
fn search_page(s: &State, w: f32) -> El {
    let q = s.query.text.trim().to_string();
    let inset = page_start() + content_inset();
    let page = col().w_full().pt(page_header() + 8.0).pb(40.0).gap(14.0);
    // Always all of them: they say what is looked through.
    let kinds = [(FIND_ALL, "All"), (FIND_FILMS, "Movies"), (FIND_SHOWS, "Shows"), (FIND_CHANNELS, "Channels"), (FIND_GAMES, "Games"), (FIND_PEOPLE, "People")];
    let mut chips = row().key("search-filters").gap(8.0).items_center().scroll_x().pl(inset).pr(right_pad()).py(if on_tv() { TV_RING_ROW_PY } else { 0.0 })
        .children(kinds.map(|(k, name)| chip(format!("search-type-{k}"), name, s.search_type == k).tv().on_choose(move |s: &mut State| { s.search_type = k; if k > FIND_SHOWS { s.search_scope = 0; } })));
    let owned = if s.keeps_library() { format!("On {}", this_computer(false)) } else { "On your server".to_string() };
    if s.search_type <= FIND_SHOWS && (s.search_scope == 1 || s.library.as_ref().is_some_and(|l| !l.owned.is_empty())) {
        chips = chips.child(el().w(8.0)).child(chip("search-scope-server".into(), &owned, s.search_scope == 1).tv()
            .on_switch(s.search_scope == 1, |s: &mut State| s.search_scope = 1 - s.search_scope.min(1)));
    }
    let words = |t: String| el().pl(inset).pr(right_pad()).child(label(t, 14.0, 400.0, c(DIM)).wrap());
    // It opens before there is anything to look for.
    if q.is_empty() {
        let fits = |x: &&Card| match s.search_type { FIND_ALL => true, FIND_FILMS => !x.show, FIND_SHOWS => x.show, _ => false } && (s.search_scope == 0 || x.owned);
        let saved: std::rc::Rc<[Card]> = s.library.as_ref().map_or(&[][..], |l| &l.watchlist).iter().filter(fits).take(12).cloned().collect();
        let page = page.child(chips);
        return if saved.is_empty() { page } else { page.child(el().pl(inset).pr(right_pad()).child(section_title("Your watchlist"))).child(card_grid(s, saved, w, "search-saved")) };
    }
    let page = page.child(el().pl(inset).pr(right_pad()).child(section_title(&format!("Results for “{q}”")))).child(chips);
    let Some(results) = &s.results else { return page.child(words("Searching…".into())) };
    if results.is_empty() && s.found.games.len() + s.found.channels.len() + s.found.people.len() == 0 { return page.child(words(format!("Nothing matches “{q}”"))); }
    if s.search_type == FIND_ALL && s.search_scope == 0 { return search_everything(s, w, page, 0); }
    let found = match s.search_type {
        FIND_CHANNELS => found_row(s, "channels"),
        FIND_GAMES => found_row(s, "games"),
        FIND_PEOPLE => found_row(s, "people"),
        _ => { let all = s.search_listing(0, true); (!all.is_empty()).then(|| card_grid(s, all, w, "search")) }
    };
    let none = found.is_none();
    let what = match s.search_type { FIND_FILMS => "movies", FIND_SHOWS => "shows", FIND_CHANNELS => "channels", FIND_GAMES => "games", FIND_PEOPLE => "people", _ => "titles" };
    let page = page.children(found).children(none.then(|| words(match (s.search_whole, s.search_scope) {
        (false, _) => "Searching…".into(),
        (_, 1) => format!("Nothing on {} matches “{q}”", if s.keeps_library() { this_computer(false) } else { "your server" }),
        _ => format!("No {what} match “{q}”"),
    })));
    // A filter never hides that there is something: with nothing of its own, and always beside one's own files.
    let elsewhere = s.search_listing_in(2, FIND_ALL, 1, false).len() + s.found.games.len() + s.found.channels.len() + s.found.people.len() > 0 || s.search_scope == 0;
    if !(none || s.search_scope == 1) || !elsewhere { return page; }
    let page = page.child(el().key("search-elsewhere").pl(inset).pr(right_pad()).pt(10.0).child(section_title("Everywhere else")));
    search_everything(s, w, page, if s.search_scope == 1 { 2 } else { 0 })
}

/// A row of what was found of a kind that isn't a title.
fn found_row(s: &State, kind: &str) -> Option<El> {
    let inset = page_start() + content_inset();
    let (games, channels, people) = (s.found.games.len(), s.found.channels.len(), s.found.people.len());
    let shelf = |name: &'static str, key: &str, keys: Vec<String>, cards: Vec<El>| col().key(format!("found-{key}")).w_full().gap(8.0)
        .child(el().pl(inset).pr(right_pad()).child(section_title(name))).child(carousel_keys(s, format!("found-{key}-row"), keys, cards));
    let keyed = |key: &str, n: usize| (0..n).map(|i| format!("found-{key}-{i}")).collect::<Vec<_>>();
    let each = live::found_width();
    match kind {
        "games" if games > 0 => { let k = keyed("game", games); let cards = s.found.games.iter().zip(&k).map(|(g, k)| live::found_game(s, g, k.clone(), each)).collect(); Some(shelf("Games", "games", k, cards)) }
        "channels" if channels > 0 => { let k = keyed("channel", channels); let cards = s.found.channels.iter().zip(&k).map(|(x, k)| live::found_channel(s, x, k.clone(), each)).collect(); Some(shelf("Channels", "channels", k, cards)) }
        "people" if people > 0 => { let cards = s.found.people.iter().enumerate().map(|(n, p)| cast_card(s, p, n, false)).collect(); Some(shelf("People", "people", (0..people).map(|n| format!("cast-{n}")).collect(), cards)) }
        _ => None,
    }
}

/// Every kind that was found, on `page`. `scope`: of the titles, all (0) or those not owned (2).
fn search_everything(s: &State, w: f32, mut page: El, scope: u8) -> El {
    let inset = page_start() + content_inset();
    let going = s.search_going();
    // Under a filter's own results they are cards of their own.
    let (near, far) = if s.search_type == FIND_ALL && s.search_scope == 0 { ("search", "search-more") } else { ("search-else", "search-else-more") };
    // Enough to see the likeliest without scrolling past them to the rest.
    let first = grid_columns(w - (right_pad() - content_inset())).0 * if on_tv() || desktop_layout() { 1 } else { 2 };
    let (top, rest) = (s.search_listing_in(scope, FIND_ALL, first, false), s.search_listing_in(scope, FIND_ALL, first, true));
    let heading = |t: &str| el().pl(inset).pr(right_pad()).child(section_title(t));
    for kind in search_order(s) {
        if kind != "titles" { page = page.children(found_row(s, kind)); continue; }
        if !going.is_empty() {
            let each = watch_width(w);
            let line = "found-watching";
            let keys = going.iter().enumerate().map(|(n, item)| format!("{}-poster", watching_key(item, n))).collect();
            let cards = going.iter().enumerate().map(|(n, item)| continue_card(s, item, each, watching_key(item, n), Some(line), false)).collect();
            page = page.child(col().key(line).w_full().gap(8.0).child(heading("Continue watching")).child(carousel_keys(s, "found-watching-row".into(), keys, cards)));
        }
        if !top.is_empty() { page = page.child(col().w_full().gap(8.0).child(heading("Movies and shows")).child(card_grid(s, top.clone(), w, near))); }
    }
    if !rest.is_empty() { page = page.child(col().w_full().gap(8.0).child(heading("More movies and shows")).child(card_grid(s, rest, w, far))); }
    page
}

/// What Home shows as recently added: the 24 newest, newest first, and of those as old as each other the first come. Every
/// build of Home goes through every title owned, so nothing is copied or sorted for the rest of them.
fn newest_owned(s: &State) -> Vec<&Card> {
    // Films and shows are mostly one list, gone through once.
    let (films, shows) = (s.owned_cards(0), s.owned_cards(1));
    let shows = if std::ptr::eq(films, shows) { &[] } else { shows };
    let mut top: Vec<&Card> = Vec::new();
    for card in films.iter().chain(shows) {
        if top.len() == 24 && card.added <= top.last().map_or(0, |c| c.added) { continue; }
        if top.iter().any(|c| c.key == card.key) { continue; }
        let pos = top.iter().position(|c| c.added < card.added).unwrap_or(top.len());
        top.insert(pos, card);
        top.truncate(24);
    }
    top
}

/// Home joins the personal shelves across media types and links directly to the server catalogue.
fn home_dest_page(s: &State, w: f32, h: f32) -> El {
    let mut page = col().w_full().pt(page_header() + 8.0).pb(48.0).gap(12.0);
    if (cfg!(target_os = "android") || forced_phone()) && !on_tv() { page = page.child(el().pl(page_start() + content_inset()).pr(right_pad()).child(dest_heading(&icons::HOME, "Home"))); }
    page = page.children(syncing::settling(s).map(|b| row().w_full().pl(page_start() + content_inset()).pr(right_pad()).child(b)));
    page = personal_sections(s, None, page, w, None);
    let recent: Vec<Card> = newest_owned(s).into_iter().cloned().collect();
    // Nothing added: Discovery is what is free, and Add a source stays above it whatever was watched.
    let full = discovery::full(s);
    let add = |page: El| {
        discovery::stops(s, "home-add-source", &["home-add-source"]);
        page.child(row().pl(page_start() + content_inset()).child(pill("Add a source", &icons::PLUS, true).key("home-add-source").tv()
            .on_press(|s: &mut State, tx: &mut Tx| s.set_up(setup::Step::Choose, tx))))
    };
    let mut offered = false;
    if !recent.is_empty() {
        let line = "home-recent";
        let width = watchlist_width(w);
        let heading = row().w_full().pl(page_start() + content_inset()).pr(right_pad()).pt(8.0).items_center().gap(8.0)
            .child(section_title("Recently added").shrink())
            .child(row().key("home-recent-all").h(if on_tv() { 37.0 } else if compact() { TOUCH } else { 32.0 }).px(if on_tv() { 14.0 } else { 12.0 }).gap(if on_tv() { 4.0 } else { 5.0 }).radius(if on_tv() { 19.0 } else if compact() { TOUCH / 2.0 } else { 16.0 }).items_center()
                .fill(white(0.06)).hover_fill(white(0.14)).cursor(Cursor::Pointer).tv()
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.lib_type = 0; s.sorts[6] = 0; s.genres[6].clear(); s.anime[6] = true; s.nsfw[6] = false; s.page_scroll[6] = 0.0;
                    s.select(Dest::Library, tx);
                }).child(label(Dest::Library.label(), 12.0, 600.0, c(INK)))
                .child(icon(&icons::CHEVRON_RIGHT, 15.0).color(c(DIM))));
        let ahead = lookahead(&recent, false, if on_tv() { 4 } else { 8 });
        let keys: Vec<String> = recent.iter().enumerate().map(|(n, card)| format!("recent-{}-{n}", card.key)).collect();
        let mut heading = heading;
        nav_row(s, line, keys.clone(), Some("home-recent-all".into()), "recently-added");
        if !keys.is_empty() { heading = heading.row_entry(keys.clone(), Some("recently-added".into()), Some(line.to_string())); }
        let rotating = rotation_carousels_on(s) && recent.len() > 1;
        // Lazy on TV past the shelf threshold (see `carousel_keys_virtual`); the
        // already-cloned display list moves into one `Rc` either way, so the eager
        // path builds the identical cards from it.
        let items: std::rc::Rc<[Card]> = recent.into();
        let carousel_el = if shelf_virtual_eligible(s, keys.len()) || shelf_goes_round(s, keys.len(), width, w) {
            carousel_round(s, "recently-added".into(), page_start() + content_inset(), keys.clone(), width, w,
                move |s: &State, n, key| poster_card_in(s, &items[n], width, key, Some(line), rotating, Some((&ahead, n))))
        } else {
            let cards = items.iter().enumerate().map(|(n, card)| poster_card_in(s, card, width, format!("recent-{}-{n}", card.key), Some(line), rotating, Some((&ahead, n)))).collect();
            carousel_keys(s, "recently-added".into(), keys.clone(), cards)
        };
        page = page.child(col().key(line).w_full().gap(8.0).child(heading).child(carousel_el));
    } else if !s.syncing.settling && s.watching.is_empty() && s.library.as_ref().is_none_or(|lib| lib.watchlist.is_empty()) {
        // With no source there is nothing to browse either.
        let bare = full || s.playlists.as_ref().is_some_and(|p| p.is_empty()) && s.homes.iter().all(|h| h.as_ref().is_some_and(|h| h.shelves.is_empty() && h.all.is_empty()));
        let note = if s.library.is_none() { "Loading your viewing activity…" } else if bare { "Nothing to watch yet." } else { "Nothing to watch yet. Browse Movies or Shows to get started." };
        let free = s.free.as_ref().is_some_and(|f| f.on && !f.films.is_empty());
        if !full && !(free && s.library.is_some()) { page = page.child(label(note, 15.0, 400.0, c(DIM)).key("nothing-yet").wrap().max_w((w - page_start() - content_inset() - right_pad()).max(120.0)).pl(page_start() + content_inset())); }
        // Someone who left the welcome page without logging in finds the way back here.
        if s.library.is_some() && s.account.is_some() && !s.in_account() {
            discovery::stops(s, "home-sign-in", &["home-sign-in"]);
            page = page.child(row().pl(page_start() + content_inset()).child(pill("Log in or sign up", &PERSON, true).key("home-sign-in").tv()
                .on_press(|s: &mut State, tx: &mut Tx| { s.open_sign_in(); if on_tv() { tx.focus_when_shown("signin-back", true); } })));
        }
        if bare && s.library.is_some() { (page, offered) = (add(page), true); }
    }
    if full && !offered { page = add(page); }
    page.children(discovery::section(s, w, h, true).or_else(|| free::home_row(s, w)))
}

/// The Library page's downloads area. Files still in flight or failed stay as detailed rows so
/// their progress, speed, error and Retry/Remove actions are visible; finished copies return to a
/// poster shelf grouped by show, as before (one card per show with how many episodes are kept).
fn library_downloads(s: &State, w: f32) -> El {
    if s.downloads.is_empty() { return el().key("library-downloads").w_full(); }
    let mut done: Vec<&DownloadItem> = s.downloads.iter().filter(|d| d.state == "done" && d.missing.is_none()).collect();
    done.sort_by(|a, b| b.added.cmp(&a.added));
    let count = |state: &str| s.downloads.iter().filter(|d| d.state == state).count();
    let mut summary: Vec<String> = Vec::new();
    if count("running") > 0 { summary.push(format!("{} downloading", count("running"))); }
    if count("queued") > 0 { summary.push(format!("{} queued", count("queued"))); }
    if count("paused") > 0 { summary.push(format!("{} paused", count("paused"))); }
    if count("failed") > 0 { summary.push(format!("{} failed", count("failed"))); }
    if count("done") > 0 { summary.push(format!("{} downloaded", count("done"))); }
    if s.downloads_free > 0.0 { summary.push(format!("{} free", bytes_text(s.downloads_free))); }
    let rows = downloads::unfinished(s, (w - page_start() - content_inset() - right_pad()).clamp(200.0, 960.0));
    // Finished copies: grouped by title/show, one poster card per show with its downloaded episode count.
    let mut groups: Vec<(bool, Option<i64>, String, Vec<&DownloadItem>)> = Vec::new();
    for d in &done {
        let show = d.kind == "episode";
        let pos = groups.iter().position(|(gshow, gtmdb, gtitle, _)| *gshow == show && *gtmdb == d.tmdb && (d.tmdb.is_some() || *gtitle == d.title));
        match pos {
            Some(p) => groups[p].3.push(d),
            None => groups.push((show, d.tmdb, d.title.clone(), vec![d])),
        }
    }
    let width = watchlist_width(w);
    let cards: Vec<El> = groups.iter().enumerate().map(|(n, (show, tmdb, title, items))| {
        let finished = items.len();
        let rep = items.iter().find(|d| d.poster.is_some()).or_else(|| items.first()).copied();
        let card = Card {
            key: format!("dl-done-{n}"), title: title.clone(),
            poster: rep.and_then(|d| d.poster.clone()), tmdb: *tmdb, show: *show,
            year: rep.and_then(|d| d.year.map(|y| y as i64)), ..Default::default()
        };
        // Under "Downloads on this device": with the word again it took two lines on a TV and was cut short on a phone.
        let detail = if *show { format!("{finished} episode{}", if finished == 1 { "" } else { "s" }) } else { String::new() };
        media_card(s, &card, width, format!("dl-done-{n}"), Some("library-downloads"), CardOpts {
            kind: CardKind::Poster,
            adorn: Adorn { rank: false, downloaded: true, ..Adorn::default() },
            caption: Some((detail, String::new())), rotating: false,
        })
    }).collect();
    let mut section = col().key("library-downloads").w_full().gap(8.0)
        .child(el().pl(page_start() + content_inset()).pr(right_pad()).child(section_title("Downloads on this device")));
    if !summary.is_empty() {
        section = section.child(el().pl(page_start() + content_inset()).pr(right_pad()).child(label(summary.join(" · "), 12.5, 400.0, c(DIM)).wrap()));
    }
    if !rows.is_empty() {
        section = section.child(col().w_full().max_w(page_start() + content_inset() + (w - page_start() - content_inset() - right_pad()).clamp(200.0, 960.0)).gap(8.0)
            .pl(page_start() + content_inset()).pr(right_pad()).children(rows));
    }
    if !cards.is_empty() {
        section = section.child(carousel(s, "library-downloaded".into(), cards));
    }
    section
}

fn library_page(s: &State, w: f32) -> El {
    // The library: downloads first (quick to reach saved-ahead viewing), then the server's whole
    // catalogue. Personal picks live on Home.
    let Some(lib) = &s.library else { return message("Loading…") };
    // Counts beside the chips: what the type chips show is after the anime/NSFW toggles, while each
    // toggle's own count ignores that toggle (so it stays put when clicked) but honours the other.
    let show_anime = s.anime[6];
    let show_nsfw = s.nsfw[6];
    // The cached Library listing (lib.rs): all six chip counts plus the filtered/sorted
    // grid cards come from one filterable pass on a cache miss (the old inline pass, with
    // each toggle's count ignoring its own toggle), and from the cache on every rebuild
    // after — the catalogue is not re-walked and its cards not re-cloned per rebuild.
    let (counts, mine) = s.library_listing();
    let [all_visible, movies_visible, shows_visible, anime_count, nsfw_count, unwatched_count] = counts;
    let mut page = col().w_full().pt(page_header() + 8.0).pb(48.0).gap(14.0);
    if (cfg!(target_os = "android") || forced_phone()) && !on_tv() { page = page.child(el().pl(page_start() + content_inset()).pr(right_pad()).child(dest_heading(&icons::SERVER, Dest::Library.label()))); }
    if let Some(section) = recordings::library_section(s, w) { page = page.child(section); }
    page = page.child(library_downloads(s, w));
    // A computer with nothing in it yet: here is where its folders are chosen.
    if lib.owned.is_empty() && s.keeps_library() && !matches!(&s.server, ServerState::Connected(x) if x.library.is_some_and(|(films, shows)| films + shows > 0)) {
        return page.child(el().w_full().pl(page_start() + content_inset()).pr(right_pad()).child(manage::begin(s)));
    }
    if lib.owned.is_empty() {
        let message = match &s.server {
            ServerState::Connected(server) if server.library.is_some_and(|(films, shows)| films + shows > 0) =>
                "Loading your media server catalogue…",
            ServerState::Connected(_) => "Your connected server has no media in its library.",
            ServerState::Checking => "Checking for your server’s library…",
            _ => "No zedTV server with a library connected.",
        };
        return page.child(el().pl(page_start() + content_inset()).pr(right_pad()).child(label(message, 14.0, 400.0, c(DIM)).wrap()));
    }
    // Whose films these are: the server they're on, by its name.
    let server = match &s.server { ServerState::Connected(x) if !x.name.is_empty() => Some(x.name.as_str()), _ if s.keeps_library() => Some(this_computer(false)), _ => None };
    let on = server.map(|name| row().gap(6.0).items_center().shrink()
        .child(icon(&icons::SERVER, if on_tv() { 16.0 } else { 15.0 }).color(c(0x7BD88F))).child(label(format!("On {name}"), if on_tv() { 14.0 } else { 13.0 }, 500.0, c(DIM)).truncate().shrink()));
    page = page.child(row().gap(12.0).items_center().pl(page_start() + content_inset()).pr(right_pad()).child(section_title("Your library")).children(on).child(el().grow(1.0))
            .children(s.keeps_library().then(|| button("library-folders", "Folders", |s, tx| s.open_settings(settings::Page::Library, tx)))))
        .children(manage::nameless(s).or_else(|| manage::looking(s)).filter(|_| s.keeps_library()).map(|e| el().w_full().pl(page_start() + content_inset()).pr(right_pad()).child(e)))
        .child(row().w_full().scroll_x().gap(8.0).items_center().pl(page_start() + content_inset()).pr(right_pad()).py(if on_tv() { TV_RING_ROW_PY } else { 0.0 })
            .child(chip_count("type-0".into(), "All", all_visible, s.lib_type == 0).tv().on_choose(|s: &mut State| { s.lib_type = 0; s.genres[6].clear(); }))
            .child(chip_count("type-1".into(), "Movies", movies_visible, s.lib_type == 1).tv().on_choose(|s: &mut State| { s.lib_type = 1; s.genres[6].clear(); }))
            .child(chip_count("type-2".into(), "TV shows", shows_visible, s.lib_type == 2).tv().on_choose(|s: &mut State| { s.lib_type = 2; s.genres[6].clear(); }))
            .children(apart(s))
            .child(filter_toggle("lib-unwatched".into(), "Unwatched", unwatched_count, s.unwatched, "Leave out what you’ve finished").tv().on_switch(s.unwatched, |s: &mut State| s.unwatched = !s.unwatched))
            .child(filter_toggle("lib-anime".into(), "Anime", anime_count, show_anime, "Include anime in the library").tv().on_switch(show_anime, |s: &mut State| s.anime[6] = !s.anime[6]))
            .child(filter_toggle("lib-nsfw".into(), "NSFW", nsfw_count, show_nsfw, "Show NSFW titles").tv().on_switch(show_nsfw, |s: &mut State| s.nsfw[6] = !s.nsfw[6]))
            .child(dropdown(s, "genre", genre_button_label(s)))
            .child(dropdown(s, "sort", sort_label(s.cur_sort() as usize % 4).to_string())));
    if mine.is_empty() {
        page = page.child(el().pl(page_start() + content_inset()).pr(right_pad()).child(label("No titles match these filters.", 14.0, 400.0, c(DIM)).wrap()));
    }
    page.child(card_grid(s, mine, w, "mine"))
}

/// The library's titles that want looking at: chips of their own, where there are any.
fn apart(s: &State) -> Vec<El> {
    let owned = s.library.as_ref().map_or(&[][..], |l| l.owned.as_slice());
    [(3u8, "Not identified", owned.iter().filter(|c| c.tmdb.is_none()).count()), (4, "More than one copy", owned.iter().filter(|c| c.spare > 0).count())].into_iter()
        .filter(|(t, _, n)| *n > 0 || s.lib_type == *t)
        .map(|(t, name, n)| chip_count(format!("type-{t}"), name, n, s.lib_type == t).tv().on_choose(move |s: &mut State| { s.lib_type = if s.lib_type == t { 0 } else { t }; s.genres[6].clear(); })).collect()
}

fn chip(key: String, t: &str, on: bool) -> El {
    el().key(key).h(if on_tv() { tv_metrics::CHIP_H } else if compact() { TOUCH } else { 32.0 }).px(if on_tv() { tv_metrics::CHIP_PX } else { 14.0 }).radius(if on_tv() { TV_CHIP_RADIUS } else if compact() { TOUCH / 2.0 } else { 16.0 }).center().cursor(Cursor::Pointer)
        .fill(if on { Color::WHITE } else { white(0.1) }).hover_fill(if on { Color::WHITE } else { white(0.18) })
        .tv().focus_fill(if on { black(0.10) } else { white(0.16) })
        .child(label(t, if on_tv() { tv_metrics::CHIP_LABEL } else { 13.0 }, 600.0, if on { Color::BLACK } else { Color::WHITE }))
}

/// A chip with a count beside its label (the count smaller and dimmer than the label, on either ground).
fn chip_count(key: String, t: &str, count: usize, on: bool) -> El {
    let (fg, dim) = if on { (Color::BLACK, black(0.55)) } else { (Color::WHITE, white(0.55)) };
    row().key(key).h(if on_tv() { tv_metrics::CHIP_H } else if compact() { TOUCH } else { 32.0 }).px(if on_tv() { tv_metrics::CHIP_PX } else { 14.0 }).radius(if on_tv() { TV_CHIP_RADIUS } else if compact() { TOUCH / 2.0 } else { 16.0 }).gap(if on_tv() { 4.0 } else { 5.0 }).items_center().cursor(Cursor::Pointer)
        .fill(if on { Color::WHITE } else { white(0.1) }).hover_fill(if on { Color::WHITE } else { white(0.18) })
        .tv().focus_fill(if on { black(0.10) } else { white(0.16) })
        .child(label(t.to_string(), if on_tv() { tv_metrics::CHIP_LABEL } else { 13.0 }, 600.0, fg))
        .child(label(count.to_string(), if on_tv() { tv_metrics::CONTROL_LABEL_SM } else { 11.0 }, 600.0, dim))
}

/// A filter toggle switch (Anime/NSFW/Downloaded only): label, a smaller count and a switch track,
/// so on/off reads at a glance rather than looking like another selectable pill. The row carries
/// the chips' 20pt pill radius even though it is transparent unfocused, so the TV
/// focus wash and its outside ring draw as one rounded outline concentric with the neighbouring
/// chips instead of a square wash with only its side bars inside the scroll row's clip.
fn filter_toggle(key: String, t: &str, count: usize, on: bool, help: &str) -> El {
    let (fg, dim) = if on { (Color::WHITE, white(0.62)) } else { (c(0xC8C4C0), white(0.42)) };
    let tv = on_tv();
    row().key(key).h(if tv { tv_metrics::CHIP_H } else if compact() { TOUCH } else { 32.0 }).px(if tv { 7.0 } else { 4.0 }).radius(if tv { TV_CHIP_RADIUS } else if compact() { TOUCH / 2.0 } else { 16.0 }).gap(if tv { 5.0 } else { 6.0 }).items_center().cursor(Cursor::Pointer)
        .tv()
        .help(help)
        .child(label(t.to_string(), if tv { tv_metrics::CHIP_LABEL } else { 13.0 }, 600.0, fg))
        .child(label(count.to_string(), if tv { tv_metrics::CONTROL_LABEL_SM } else { 11.0 }, 600.0, dim))
        .child(el().w(if tv { tv_metrics::FILTER_TOGGLE_W } else { 30.0 }).h(if tv { tv_metrics::FILTER_TOGGLE_H } else { 18.0 }).radius(if tv { tv_metrics::FILTER_TOGGLE_H } else { 18.0 } / 2.0).fill(if on { white(0.9) } else { white(0.16) }).border(1.0, white(0.12))
            .child(el().size(if tv { tv_metrics::FILTER_TOGGLE_KNOB } else { 14.0 }, if tv { tv_metrics::FILTER_TOGGLE_KNOB } else { 14.0 }).radius(if tv { tv_metrics::FILTER_TOGGLE_KNOB } else { 14.0 } / 2.0).absolute(if on { if tv { tv_metrics::FILTER_TOGGLE_W - tv_metrics::FILTER_TOGGLE_KNOB - 2.0 } else { 14.0 } } else { 2.0 }, 2.0)
                .fill(if on { c(0x111111) } else { white(0.82) })))
}

// ---- a title ----------------------------------------------------------------------------------------------------

fn title_page(s: &State, open: &crate::Open, w: f32, h: f32) -> El {
    let card = &open.card;
    let page = open.page.as_ref();
    let d = page.and_then(|p| p.details.as_ref());
    let eps_guard = page.filter(|_| card.show).map(TitlePage::merged_ref);
    let eps: &[(Episode, usize)] = eps_guard.as_deref().map_or(&[], |rows| rows.as_slice());
    let phone = compact();
    // TV aligns the title page with Home's 16pt inner inset (page_start() + 16); desktop keeps 44.
    let inset = if phone { 16.0 } else if on_tv() { tv_metrics::PAGE_CONTENT_INSET } else { 44.0 };
    // What was shown first stays: the card's own words and picture, then the catalogue's, then TMDB's.
    let known = page.map(|p| &p.card);
    let words = |o: Option<&'_ String>| o.filter(|o| !o.is_empty()).cloned();
    let overview = words(card.overview.as_ref()).or_else(|| words(known.and_then(|k| k.overview.as_ref()))).or_else(|| words(d.and_then(|d| d.overview.as_ref())));
    let own_backdrop = card.backdrop.as_deref().or(known.and_then(|k| k.backdrop.as_deref()));
    let files_known = page.filter(|p| !p.waits_for("files"));
    let mut body = if phone {
        // Phone title details match Compose's JaskHero: protect the artwork, then stack the title,
        // centered facts, actions and synopsis vertically. No controls cover the faces.
        let wash = c(0x1C1B1A);
        let art_height = (w / 0.92).max(220.0);
        let backdrop = own_backdrop.or(d.and_then(|d| d.backdrop.as_deref()))
            .or(d.and_then(|d| d.poster.as_deref())).or(card.poster.as_deref());
        let backdrop_url = backdrop.map(|u| net::image(u, "w1280"));
        let backdrop_owner = backdrop_url.as_ref().map(|u| format!("title-backdrop|{u}"));
        if let (Some(owner), Some(url)) = (backdrop_owner.as_ref(), backdrop_url.as_ref()) { s.images.note_present(owner, url); }
        let mut artwork = picture(el().w_full().h(art_height).clip_rounded(0.0),
            backdrop_url.as_ref().and_then(|u| s.images.get(&s.handle, u)))
            .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .linear_gradient(std::f32::consts::PI, [(0.0, black(0.32)), (0.16, black(0.0)),
                    (0.55, wash.alpha(0.0)), (0.76, wash.alpha(0.50)), (0.91, wash.alpha(0.94)), (1.0, wash)]));
        if let (Some(owner), Some(url)) = (backdrop_owner, backdrop_url) {
            artwork = artwork.on_shown(move |s: &mut State, visible, _| {
                s.images.set_visible(&s.handle, &owner, &url, visible);
            });
        }
        let width = (w - inset * 2.0).max(100.0);
        let logo = d.and_then(|d| d.logo.as_deref()).or(card.logo.as_deref());
        let mut info = col().w_full().px(inset).gap(12.0).items_center()
            // As high as a logo, which can come after the name.
            .child(col().key("title-name").min_h(45.0).items_center().justify_center().child(if let Some(logo) = logo {
                title_art(s, Some(logo), &card.title, width.min(250.0), 45.0)
            } else { label(card.title.clone(), 24.0, 700.0, c(INK)).wrap().max_lines(2) }))
            // As high as they are once TMDB’s are among them: a show’s are two lines, and the ratings one more.
            .child(title_badges(s, card, page, d, width, open.late).key("title-facts").min_h(match (open.late, card.show) { (false, _) => 0.0, (_, false) => 45.0, _ => 72.0 }));
        info = info.child(title_actions(s, page, card, eps, width));
        let mut body = col().w_full().fill(wash).pb(60.0).gap(16.0)
            .child(artwork).child(info);
        if let Some(o) = overview {
            body = body.child(label(o, 14.0, 400.0, c(0xE2E2E2)).wrap().w_full().px(inset).pt(4.0).key("title-overview"));
        }
        body
    } else {
        // The hero is artwork + identity (logo, tagline, one balanced facts/ratings line).
        // Playback actions and the synopsis sit below it, in their own cleanly spaced section.
        let height = if on_tv() { tv_metrics::title_hero_height(w, h) } else { (inner_h(h) * 0.62).clamp(380.0, ((inner_w(w) * 9.0 / 16.0) * 0.72).max(380.0)) };
        // What's written over it keeps its room; behind the header there is more picture.
        let (compact, height) = (height < 500.0, if desktop_layout() { height + header() } else { height });
        let backdrop = own_backdrop.or(d.and_then(|d| d.backdrop.as_deref())).or(card.poster.as_deref());
        let logo = d.and_then(|d| d.logo.as_deref()).or(card.logo.as_deref());
        let inner = if on_tv() { tv_metrics::PAGE_CONTENT_INSET } else { 44.0 };
        let width = (inner_w(w) - page_start() - inner - page_right(inner)).clamp(0.0, if on_tv() { tv_metrics::TITLE_TEXT_MAX_W } else { 920.0 });
        let mut head = col().w(width).items_start().gap(10.0)
            .child(title_art(s, logo, &card.title, if on_tv() { width.min(tv_metrics::TITLE_LOGO_MAX_W) } else { width.min(430.0) }, if compact { if on_tv() { tv_metrics::TITLE_LOGO_H_COMPACT } else { 78.0 } } else if on_tv() { tv_metrics::TITLE_LOGO_H } else { 126.0 }));
        if let Some(t) = d.and_then(|d| d.tagline.as_deref()).filter(|t| !t.is_empty()) {
            let tag_size = if on_tv() { 13.0 } else { 15.5 };
            head = head.child(label(t, tag_size, 400.0, white(0.82)).font(TextStyle::new(tag_size, 400.0).italic()).w_full().truncate());
        } else if open.late {
            // Its line, or the name would jump up when it comes, or down when there turns out to be none.
            let tag_size = if on_tv() { 13.0 } else { 15.5 };
            head = head.child(label("\u{a0}", tag_size, 400.0, white(0.0)).font(TextStyle::new(tag_size, 400.0).italic()));
        }
        head = head.child(title_badges(s, card, page, d, width, open.late).key("title-facts"));

        let wash = c(CANVAS);
        let hero = el().key("title-hero").w_full().h(height)
            .child(hero_wash_with(wash, height))
            // The art fades out to the left (behind the identity) and at the bottom, into the page: the wash behind
            // it painted over it, not masks (see `hero`).
            .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(if compact {
                    // The compact hero pins its backdrop like the phone one above; the
                    // full hero's `hero_art` does the same for its rendition.
                    match backdrop.map(|u| net::image(u, "w1280")) {
                        Some(url) => {
                            let owner = format!("title-backdrop|{url}");
                            s.images.note_present(&owner, &url);
                            picture(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)), s.images.get(&s.handle, &url))
                                .on_shown(move |s: &mut State, visible, _| {
                                    s.images.set_visible(&s.handle, &owner, &url, visible);
                                })
                        }
                        None => el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)),
                    }
                } else { hero_art(s, backdrop, w, false) }))
                .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .linear_gradient(std::f32::consts::PI, [(0.0, wash.alpha(0.0)), (0.58, wash.alpha(0.0)), (1.0, wash)]))
                .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, wash.alpha(0.85)), (0.45, wash.alpha(0.0)), (1.0, wash.alpha(0.0))]))
                // The header's words and Back are read over it.
                .children(desktop_layout().then(|| el().pin(Some(0.0), Some(0.0), Some(0.0), None).h(header() * 1.6)
                    .linear_gradient(std::f32::consts::PI, [(0.0, black(0.55)), (1.0, black(0.0))]))))
            .child(head.pin(Some(page_start() + inner), None, None, Some(if on_tv() { 22.0 } else { 26.0 })));

        let inset_x = page_start() + inner;
        let content_w = (inner_w(w) - inset_x - page_right(inner)).max(240.0);
        let mut below = col().key("title-below-hero").w_full().pl(inset_x).pr(page_right(inner)).pt(if on_tv() { 15.0 } else { 18.0 }).gap(if on_tv() { 12.0 } else { 14.0 });
        let actions_w = if on_tv() { content_w.min(tv_metrics::TITLE_ACTIONS_MAX_W) } else { content_w.min(980.0 + TITLE_FILES_COL_W + TITLE_ACTION_GAP) };
        below = below.child(title_actions(s, page, card, &eps, actions_w));
        if files_known.is_some() {
            if let Some(note) = &s.watchlist_note { below = below.child(label(note.clone(), 12.5, 400.0, c(DIM))); }
        }
        if let Some(o) = overview {
            // TV: the Compose title-page measure at native scale (527pt, 3 lines, 12pt
            // body from `tv_metrics`); desktop keeps 900/4.
            let (ov_size, ov_lh, ov_w, ov_lines) = if on_tv() { (tv_metrics::OVERVIEW_SIZE, tv_metrics::OVERVIEW_LH, tv_metrics::OVERVIEW_W, 3usize) } else { (15.0, 22.0, 900.0, 4) };
            below = below.child(label(o, ov_size, 400.0, c(0xDEDEDE)).font(TextStyle::new(ov_size, 400.0).lh(ov_lh))
                .w_full().max_w(ov_w).wrap().max_lines(ov_lines).key("title-overview"));
        }
        col().w_full().pb(60.0).gap(0.0).child(hero).child(below)
    };
    // The episodes come above the rest of the page, so that waits with them.
    if files_known.is_none() { return body; }
    // Above the episodes: under a long season nobody would find it, and it is a way to the right one.
    body = body.children(anime::order(s, open, inset).or_else(|| anime::order_room(s, open, inset)));
    if card.show && page.is_some() {
        if !eps.is_empty() { body = body.child(episodes(s, eps, open.season, open.downloaded_only, card, d, w)); }
        else if !open.guide.is_empty() { body = body.child(guide(s, open, d, w)); }
    }
    if let Some(d) = d {
        if !d.cast.is_empty() {
            body = body.child(section_title("Cast").pl(page_start() + inset).pr(page_right(inset)).pt(10.0))
                .child(carousel_at_keys(s, "cast".into(), page_start() + inset, (0..d.cast.len().min(20)).map(|n| format!("cast-{n}")).collect(), d.cast.iter().take(20).enumerate().map(|(n, p)| cast_card(s, p, n, rotation_carousels_on(s) && d.cast.len().min(20) > 1)).collect()));
        }
        if !d.collection.is_empty() {
            body = body.child(section_title(d.collection_name.as_deref().unwrap_or("Collection")).pl(page_start() + inset).pr(page_right(inset)).pt(10.0))
                .child(carousel_at_keys(s, "collection".into(), page_start() + inset, (0..d.collection.len()).map(|n| format!("col-{n}")).collect(), d.collection.iter().enumerate().map(|(n, r)| ref_card(s, r, format!("col-{n}"), rotation_carousels_on(s) && d.collection.len() > 1)).collect()));
        }
        if !d.recommendations.is_empty() {
            body = body.child(section_title("More like this").pl(page_start() + inset).pr(page_right(inset)).pt(10.0))
                .child({
                    let (like, keys): (Vec<TitleRef>, Vec<String>) = d.recommendations.iter().take(20).cloned().enumerate().map(|(n, r)| (r, format!("rec-{n}"))).unzip();
                    if shelf_goes_round(s, keys.len(), 150.0, w) {
                        carousel_round(s, "recs".into(), page_start() + inset, keys, 150.0, w, move |s, n, key| ref_card(s, &like[n], key, false))
                    } else {
                        let rotating = rotation_carousels_on(s) && like.len() > 1;
                        let cards = like.iter().zip(&keys).map(|(r, key)| ref_card(s, r, key.clone(), rotating)).collect();
                        carousel_at_keys(s, "recs".into(), page_start() + inset, keys, cards)
                    }
                });
        }
        body = body.children(about(d, anime::of(s, card)));
    }
    body
}

/// The name of a source's origin, for filters, groups and facts.
pub(crate) fn origin_label(origin: &str) -> String {
    match origin {
        "server" => "Your server".into(),
        "jellyfin" => "Jellyfin".into(),
        "emby" => "Emby".into(),
        "silo" => "Silo".into(),
        "plex" => "Plex".into(),
        "playlist" => "Playlists".into(),
        "addon" => "Add-ons".into(),
        "torrent" => "Torrents".into(),
        other => other.to_string(),
    }
}

/// Whether some of a title's files are the library's own, which can be looked after here (Jellyfin's can't).
fn of_this_library(page: &TitlePage) -> bool {
    page.own.iter().any(|e| e.media_key.strip_prefix("own:").is_some_and(|r| !crate::model::ServerKind::ALL.iter().any(|k| r.starts_with(k.prefix()))))
}

/// Whether a phone's facts, with the genres after them, fit on one line at `width`. Rune measures text as it draws it,
/// so this goes by a wide letter's width, as `title_size` does.
fn phone_facts_fit(facts: &[String], genres: &str, width: f32) -> bool {
    let chars: usize = facts.iter().map(|f| f.chars().count()).sum::<usize>() + genres.chars().count();
    chars as f32 * 13.0 * 0.6 + 10.0 * facts.len() as f32 <= width
}

/// Title metadata: one balanced, wrapping line of network/quality marks, facts and ratings
/// (ratings sit inline with the facts instead of taking a line of their own). On a phone the genres join the facts only
/// when the line fits without wrapping.
fn title_badges(s: &State, card: &Card, page: Option<&TitlePage>, d: Option<&Details>, width: f32, late: bool) -> El {
    let info = page.map(|p| &p.card).unwrap_or(card);
    let phone = compact();
    let mut line = row().w_full().items_center().gap(10.0).flex_wrap();
    if phone { line = line.justify_center(); }
    if let Some(rank) = card.rank {
        line = line.child(label(format!("#{rank} this week"), 14.0, 700.0, Color::WHITE));
    }
    let network = info.network.as_ref().or(card.network.as_ref());
    let logo_url = info.network_logo.as_deref().or(card.network_logo.as_deref()).filter(|l| !l.is_empty())
        .map(|l| net::image(l, "w154"));
    let logo_owner = logo_url.as_ref().map(|u| format!("title-network|{u}"));
    if let (Some(owner), Some(url)) = (logo_owner.as_ref(), logo_url.as_ref()) { s.images.note_present(owner, url); }
    let logo = logo_url.as_ref().and_then(|u| s.images.get(&s.handle, u));
    if let Some((img, [iw, ih])) = logo.as_ref().and_then(|img| img.size().map(|size| (img, size))) {
        let width = (14.0 * iw as f32 / ih.max(1) as f32).min(64.0);
        let mut mark = network_logo(el().size(width, 14.0), img, logo_url.as_deref().unwrap_or_default());
        if let (Some(owner), Some(url)) = (logo_owner, logo_url) {
            mark = mark.on_shown(move |s: &mut State, visible, _| {
                s.images.set_visible(&s.handle, &owner, &url, visible);
            });
        }
        line = line.child(mark);
    } else if let Some(n) = network {
        line = line.child(label(n, 14.0, 500.0, c(0xEDEDED)).max_w(120.0).truncate());
    }
    let q = quality(card.quality).or_else(|| quality(info.quality))
        .or_else(|| quality(page.filter(|p| p.own.is_empty())?.copies.first()?.quality));
    if let Some(q) = q {
        line = line.child(quality_wordmark(q, 12.0));
    }
    let runtime = d.and_then(|d| d.runtime).filter(|m| *m > 0).map(|m| if card.show { format!("{m}m episodes") }
        else if m >= 60 { format!("{}h {}m", m / 60, m % 60) } else { format!("{m}m") });
    let seasons = d.and_then(|d| d.seasons).filter(|_| card.show).map(|n| format!("{n} season{}", if n == 1 { "" } else { "s" }));
    let genres = d.map(|d| &d.genres).filter(|g| !g.is_empty()).unwrap_or(&card.genres);
    let genre_text = genres[..genres.len().min(3)].join(", ");
    let mut facts: Vec<String> = [card.year.or(info.year).or(d.and_then(|d| d.year)).map(|y| y.to_string()), d.and_then(|d| d.age_rating.clone()),
        runtime, seasons, d.and_then(|d| d.status.clone()).or_else(|| info.status.clone()),
        (!phone && !genre_text.is_empty()).then(|| genre_text.clone())]
        .into_iter().flatten().filter(|f| !f.is_empty()).collect();
    if phone && !genre_text.is_empty() && phone_facts_fit(&facts, &genre_text, width) { facts.push(genre_text); }
    if phone {
        for fact in &facts { line = line.child(label(fact.clone(), 13.0, 500.0, c(0xEDEDED))); }
    } else if !facts.is_empty() {
        line = line.child(label(facts.join(" · "), 14.0, 500.0, c(0xE2E2E2)).wrap().shrink());
    }
    // Flat rating tag: the coloured source chip and a white score, no pill container around them.
    let rating_pill = |badge: &str, bg: Color, score: String| -> El {
        row().gap(5.0).items_center()
            .child(el().px(4.0).py(1.0).radius(3.0).fill(bg).child(label(badge, 10.5, 900.0, Color::BLACK)))
            .child(label(score, 13.5, 600.0, Color::WHITE))
    };
    // On a line of their own, whatever fits beside the facts: it's kept while they may still come.
    let facts_line = line;
    let mut line = row().key("title-ratings").w_full().min_h(17.0).items_center().gap(10.0).flex_wrap();
    if phone { line = line.justify_center(); }
    let mut any = late || page.is_none_or(|p| p.waits_for("details"));
    if let Some(score) = d.and_then(|d| d.tmdb_score).or(card.rating).or(info.rating).filter(|r| *r > 0.0) {
        any = true;
        let imdb = d.is_some_and(|d| d.rated_by.as_deref() == Some("IMDb"));
        line = line.child(if imdb { rating_pill("IMDb", c(0xF5C518), format!("{score:.1}")) } else { rating_pill("TMDB", c(0x01B4E4), format!("{score:.1}")) });
    }
    if let Some(imdb) = d.filter(|d| d.rated_by.is_none()).and_then(|d| d.imdb.as_ref()).and_then(|id| s.imdb_scores.get(id)).and_then(|score| score.as_ref()) {
        any = true;
        line = line.child(rating_pill("IMDb", c(0xF5C518), imdb.clone()));
    }
    let anilist = anime::of(s, card).and_then(|a| a.score).or_else(|| *s.anime_scores.get(&(card.show, card.tmdb?))?);
    if let Some(score) = anilist {
        any = true;
        line = line.child(rating_pill("AniList", c(ANILIST), format!("{score}%")).key("anilist-score"));
    } else if anime::waits(s, card, page) {
        // Its room, so that nothing moves when it comes.
        any = true;
        line = line.child(rating_pill("AniList", c(ANILIST), "00%".into()).key("anilist-score").opacity(0.0));
    }
    col().w_full().gap(8.0).child(facts_line).children(any.then_some(line))
}

fn playing(card: &Card, e: &Episode) -> Playing {
    Playing { url: e.url.clone(), room_media: None, media_key: e.media_key.clone(),
        title: if card.show { episode_title(e) } else { card.title.clone() }, subtitle: card.show.then(|| card.title.clone()),
        intro: e.intro, credits: e.credits, start: e.position.as_ref().filter(|p| !p.finished()).map(|p| p.p), next: vec![],
        tmdb: card.tmdb, show: card.show, season: Some(e.season), episode: Some(e.episode) }
}

fn movie_copy(card: &Card, cp: &MovieCopy) -> Playing {
    Playing { url: cp.url.clone(), media_key: cp.media_key.clone(), title: card.title.clone(),
        start: cp.position.as_ref().filter(|p| !p.finished()).map(|p| p.p),
        tmdb: card.tmdb, show: card.show, ..Default::default() }
}

/// Stamps title identity onto a Playing that arrived without it (server continuation plays).
fn stamp_identity(item: &mut Playing, card: &Card, ep: Option<(i64, i64)>) {
    if item.tmdb.is_none() { item.tmdb = card.tmdb; }
    if !item.show && card.show { item.show = true; }
    if item.season.is_none() { if let Some((s, e)) = ep { item.season = Some(s); item.episode = Some(e); } }
}

fn episode_title(e: &Episode) -> String {
    match e.name.as_deref().filter(|n| !n.trim().is_empty()) {
        Some(name) => format!("{} · {name}", e.label),
        None => e.label.clone(),
    }
}

/// The episodes after `at`, each in the copy core plays.
pub(crate) fn queue_after(page: &TitlePage, card: &Card, at: (i64, i64), media_key: &str) -> Vec<Playing> {
    page.merged().into_iter()
        .skip_while(|(e, _)| (e.season, e.episode) != at).skip(1)
        .map(|(e, _)| {
            let mut next = playing(card, &e);
            // Chosen from an add-on: the episodes after it are played the same way, if it was chosen for that.
            if next.media_key.starts_with("add|") || next.media_key.starts_with("tor|") {
                if let Some(key) = crate::model::follow_addon(media_key, e.season, e.episode) { next.media_key = key; }
            }
            next
        }).collect()
}

/// A choice only replaces what plays now. Build the usual merged queue once, on the press.
fn play_title(s: &mut State, item: &Playing, episode: Option<(i64, i64)>) {
    let Some(o) = s.open.last_mut() else { return };
    o.sources = None;
    let mut item = item.clone();
    stamp_identity(&mut item, &o.card.clone(), episode);
    let item = &item;
    let next = if !item.next.is_empty() { item.next.clone() } else { match (episode, &o.page) {
        (Some(key), Some(page)) => queue_after(page, &o.card, key, &item.media_key),
        _ => vec![],
    }};
    haptics::say(Feel::Press);
    s.play(item.clone(), next);
}

fn next_episode(eps: &[(Episode, usize)]) -> usize {
    let at = eps.iter().enumerate().filter(|(_, (e, _))| e.position.as_ref().is_some_and(|p| p.meaningful()))
        .max_by_key(|(_, (e, _))| e.position.as_ref().map_or(0, |p| p.t)).map(|(i, _)| i).unwrap_or(0);
    if eps.get(at).is_some_and(|(e, _)| watched(e)) {
        (at + 1..eps.len()).find(|&i| !watched(&eps[i].0)).unwrap_or(at)
    } else { at }
}

fn time_left(pos: &Position) -> Option<String> {
    if pos.p <= 5_000 || pos.d <= pos.p { return None; }
    let m = ((pos.d - pos.p) / 60_000).max(1);
    Some(if m >= 60 { format!("{}h {}m left", m / 60, m % 60) } else { format!("{m}m left") })
}

/// The words on the watchlist pill, shared with the room kept for it before the files arrive.
fn watchlist_words(s: &State, card: &Card) -> &'static str {
    if s.watchlist_pending { "Saving…" } else if s.watchlisted(card) { "On Watchlist" } else { "Watchlist" }
}

/// The show's button names the episode Play will start, so Sources counts copies of just that episode.
fn watchlist_action(s: &State, card: &Card) -> El {
    let saved = s.watchlisted(card);
    let target = card.clone();
    let text = watchlist_words(s, card);
    title_growth_slot(s, "watchlist-toggle", 58.0 + text.chars().count() as f32 * 9.0,
        title_action(s, "watchlist-toggle", text, if saved { &icons::STAR_FILLED } else { &icons::STAR }, saved)
        .on_press(move |s: &mut State| s.toggle_watchlist(target.clone())))
}

/// Marks the whole title as watched or takes that back. A tick, and no words on it: with them the row would need another line.
fn watched_action(s: &State, page: &TitlePage, card: &Card, eps: &[(Episode, usize)]) -> El {
    let seen = seen_whole(page, card, eps);
    let mark = crate::Mark { card: std::rc::Rc::new(card.clone()), season: None, episode: None, on: !seen };
    let words = mark.words();
    round_action(s, "title-watched", &words, &icons::CHECK, seen, move |s| s.mark_watched(&mark))
}

/// Whether a title was seen to the end: a film in the copy watched last, a show in every episode there is, its specials aside.
fn seen_whole(page: &TitlePage, card: &Card, eps: &[(Episode, usize)]) -> bool {
    if !card.show {
        return page.own.iter().filter_map(|e| e.position.as_ref()).chain(page.copies.iter().filter_map(|c| c.position.as_ref()))
            .filter(|p| p.p > 0).max_by_key(|p| p.t).is_some_and(|p| p.finished());
    }
    let regular = eps.iter().any(|(e, _)| e.season > 0);
    let mut counted = eps.iter().filter(|(e, _)| e.season > 0 || !regular).peekable();
    counted.peek().is_some() && counted.all(|(e, _)| watched(e))
}

/// One of a title page's actions with only its picture; `words` are what it's called.
fn round_action(s: &State, key: &str, words: &str, glyph: &'static rune::Icon, active: bool, press: impl Fn(&mut State) + 'static) -> El {
    let (grow, side) = (card_grow_curve(), if on_tv() { tv_metrics::TITLE_PILL_H } else { 48.0 });
    let base = el().key(key.to_string()).size(side, side).radius(side / 2.0).center().cursor(Cursor::Pointer);
    let base = if on_tv() { base.fill(white(if active { 0.17 } else { 0.10 })).border(1.0, white(if active { 0.30 } else { 0.18 })) }
        else { glass_live_art(base, side / 2.0) };
    let (fill, ink) = if active && !on_tv() { (Color::WHITE, Color::BLACK) } else { (white(0.18), Color::WHITE) };
    let base = if active && !on_tv() { base.fill(fill) } else { base.hover_fill(fill) };
    title_growth_slot(s, key, side, base.hover_scale(card_grow(s)).hover_motion(grow, grow).tv().focus_fill(white(0.14))
        .focusable(true).press_on_return().label(words.to_owned()).help(words.to_owned())
        .on_press(move |s: &mut State| press(s)).child(icon(glyph, if on_tv() { 15.0 } else { 18.0 }).color(ink)))
}

/// Growth slot for the title page's big action pills, as media cards have: constant vertical
/// padding (the scaled pill never clips and the row height never moves on focus) and, off TV,
/// horizontal padding only while this button is focused/hovered, so neighbours slide aside
/// coherently instead of the grown pill overlapping them (on TV the pad is constant; see below). `est_width` is the pill's width — exact where
/// fixed, a conservative estimate where the pill sizes to its label — and only sets how much
/// room the active pill reserves (width × growth% / 2 per side, covering the paint overhang).
fn title_growth_slot(s: &State, key: &str, est_width: f32, button: El) -> El {
    let grow_curve = card_grow_curve();
    let focus_key = key.to_string();
    let hover_key = key.to_string();
    let button = button
        .on_focus_change(move |s: &mut State, on: bool, tx: &mut Tx| {
            if on { s.card_grow_focus = Some(focus_key.clone()); }
            else if s.card_grow_focus.as_deref() == Some(focus_key.as_str()) { s.card_grow_focus = None; }
            // TV slots below are focus-independent, so this changes nothing `view` reads.
            if on_tv() { tx.live_only(); }
        })
        .on_hover_change(move |s: &mut State, on: bool, tx: &mut Tx| {
            if on { s.card_grow_hover = Some(hover_key.clone()); }
            else if s.card_grow_hover.as_deref() == Some(hover_key.as_str()) { s.card_grow_hover = None; }
            if on_tv() { tx.live_only(); }
        });
    let extra = (card_grow(s) - 1.0).max(0.0);
    let pad_y = (if on_tv() { tv_metrics::TITLE_PILL_H } else { 48.0 }) * extra * 0.5 + 1.0;
    // No horizontal padding on compact (phone) rows: Play+Sources exactly fill the row there,
    // so any pad would rewrap the row on focus. The paint scale alone (about 11pt at 15% on
    // those widths) can just overlap the 10pt row gap but never clips or rewraps. Off-TV, pad
    // for focus only (hover paint-only). On TV every pill reserves its half-growth
    // constantly (this short row has the width to spare, unlike the card strips): the slot
    // never changes on focus, so there is no layout animation and no rebuild — only the
    // paint scale moves.
    let pad_x = if compact() {
        0.0
    } else if on_tv() || card_grow_pads(s, key) {
        est_width * extra * 0.5
    } else {
        0.0
    };
    // The first one stands at the page's edge with the words over and under it: it grows into the margin, which has the room.
    let pad_l = if on_tv() && key == "play" { 0.0 } else { pad_x };
    let slot = el().key(format!("{key}-slot")).pl(pad_l).pr(pad_x).pt(pad_y).pb(pad_y)
        .motion(rune::Spring::new(0.08, 0.0)).frame_motion(grow_curve);
    let slot = if on_tv() { slot } else { slot.animate_layout() };
    slot.child(button)
}

/// A compact secondary action pill: TV keeps its flat translucent fill; desktop and phone use
/// the shared live art glass (no wash fill over artwork), with active increasing the
/// rim/sheen. Big title-page buttons use the same focus-growth effect as cards, plus the explicit
/// TV focus ring around the pill (outside the growth slot's reserved pad, so it never clips).
fn title_action(s: &State, key: &str, text: &str, glyph: &'static rune::Icon, active: bool) -> El {
    let grow = card_grow_curve();
    let base = row().key(key.to_string()).h(if on_tv() { tv_metrics::TITLE_PILL_H } else { 48.0 }).px(if on_tv() { 14.0 } else { 16.0 }).gap(if on_tv() { 7.0 } else { 8.0 }).radius(if on_tv() { tv_metrics::TITLE_PILL_RADIUS } else { 24.0 }).items_center().cursor(Cursor::Pointer);
    let base = if on_tv() {
        base.fill(if active { white(0.17) } else { white(0.10) })
            .hover_fill(if active { white(0.25) } else { white(0.18) })
            .border(1.0, if active { white(0.30) } else { white(0.18) })
    } else {
        let glass = glass_live_art(base, 24.0).hover_fill(if active { white(0.25) } else { white(0.18) });
        if active {
            glass.gradient(white(0.20), black(0.22)).border_gradient(1.0, white(0.52), white(0.18))
        } else {
            glass
        }
    };
    base.hover_scale(card_grow(s)).hover_motion(grow, grow)
        .tv().focus_fill(white(0.14))
        .focusable(true).press_on_return().help(text.to_owned())
        .child(icon(glyph, if on_tv() { 15.0 } else { 18.0 }).color(Color::WHITE))
        .child(label(text, if on_tv() { tv_metrics::BODY } else { 14.0 }, 600.0, Color::WHITE).truncate())
}

/// The gap between title action pills, including between wrapped lines.
const TITLE_ACTION_GAP: f32 = 10.0;

/// A title action pill's fixed height: TV keeps its shorter native control, a computer or phone 48pt.
fn title_action_pill_h() -> f32 { if on_tv() { tv_metrics::TITLE_PILL_H } else { 48.0 } }

/// The width a title action's label needs, from conservative per-letter shares as `stats_fact_value_lines` does: Rune
/// measures as it draws, so a wider estimate keeps a translated label's wrapped pill inside the room kept for it.
fn title_action_text_w(text: &str, size: f32) -> f32 {
    let em = |c: char| match c {
        ' ' => 0.34, '·' | ':' | '.' | ',' | '\'' | '’' | '!' | '|' => 0.38, 'i' | 'I' | 'l' => 0.34,
        'm' | 'M' | 'w' | 'W' => 0.95, '0'..='9' => 0.70, 'A'..='Z' => 0.72,
        't' | 'f' | 'r' | 'j' => 0.44, 'a' | 'c' | 'e' | 'o' | 's' | 'n' | 'u' | 'v' | 'x' | 'y' | 'z' => 0.58,
        'b' | 'd' | 'g' | 'h' | 'k' | 'p' | 'q' => 0.62, _ => 0.72,
    };
    text.chars().map(|c| em(c) * size).sum()
}

/// A labelled title action pill's own width (padding, icon, gap and label).
fn title_action_pill_w(text: &str) -> f32 {
    let (pad, icon, gap, size) = if on_tv() { (28.0, 15.0, 7.0, tv_metrics::BODY) } else { (32.0, 18.0, 8.0, 14.0) };
    pad + icon + gap + title_action_text_w(text, size)
}

/// A title action slot's width including its horizontal growth pad: TV keeps the pad constantly, off TV only focus moves it.
fn title_action_slot_w(s: &State, pill: f32, est: f32) -> f32 {
    let extra = (card_grow(s) - 1.0).max(0.0);
    if on_tv() { pill + est * extra } else { pill }
}

/// The Play slot keeps its named width and its growth only on its inside edge, as `title_growth_slot` pads it.
fn title_play_slot_w(s: &State, width: f32) -> f32 {
    let extra = (card_grow(s) - 1.0).max(0.0);
    if on_tv() { width * (1.0 + extra * 0.5) } else { width }
}

/// How many lines a wrapping row of `widths` takes in `width`, `gap` apart; a button wider than the row keeps a line of
/// its own. An empty row still keeps one line.
fn title_action_lines(widths: &[f32], width: f32, gap: f32) -> usize {
    let mut lines = 1usize;
    let mut used = 0.0f32;
    for &w in widths {
        if used > 0.0 && used + gap + w > width { lines += 1; used = w; } else { used = if used == 0.0 { w } else { used + gap + w }; }
    }
    lines
}

/// The height one line of title action slots takes, vertical growth pad included.
fn title_action_line_h(s: &State) -> f32 {
    let pill = title_action_pill_h();
    pill + 2.0 * (pill * (card_grow(s) - 1.0).max(0.0) * 0.5 + 1.0)
}

/// The action row's Play and Sources widths, shared by the row and the room kept before the files arrive.
fn title_play_widths(card: &Card, width: f32) -> (f32, f32) {
    let phone = compact();
    let source = if phone { if card.show { 156.0 } else { (width * 0.43).clamp(128.0, 150.0) } } else { 150.0 };
    let play = if card.tmdb.is_some() && phone { (width - source - 10.0).max(0.0) }
        else if phone { width } else if on_tv() { tv_metrics::TITLE_PLAY_W }
        else if width < 900.0 { 230.0 } else { 310.0 };
    (source, play)
}

/// The height the title's action row keeps before and after its files are known: every control the wrapped row can
/// hold, and its room for a longer label wrapping onto another line. Manage files sits outside the wrapped row (the
/// fixed right column on a computer, the always-present Watch together line on a phone and a TV), so whether it comes
/// never changes this height. The Watch together pill shares this row only on a computer.
fn title_actions_reserve_h(s: &State, card: &Card, width: f32) -> f32 {
    let phone = compact();
    let tv = on_tv();
    let (source_width, play_width) = title_play_widths(card, width);
    let mut widths: Vec<f32> = vec![title_play_slot_w(s, play_width)];
    let source_est = if phone { source_width } else if tv { 153.0 } else { 180.0 };
    if card.tmdb.is_some() {
        if phone {
            widths.push(source_width);
        } else {
            let sources = if card.show { "Show sources" } else { "Sources · 999" };
            let pill = title_action_pill_w(sources).max(title_action_pill_w("Find a torrent") + 4.0);
            widths.push(title_action_slot_w(s, pill, source_est));
        }
        let words = watchlist_words(s, card);
        let est = 58.0 + words.chars().count() as f32 * 9.0;
        widths.push(title_action_slot_w(s, title_action_pill_w(words), est));
    }
    let side = title_action_pill_h();
    widths.push(title_action_slot_w(s, side, side));
    if cfg!(linked) && crate::devices::linked() {
        let words = "Play on";
        widths.push(title_action_slot_w(s, title_action_pill_w(words), 58.0 + words.chars().count() as f32 * 9.0));
    }
    if desktop_layout() {
        let (words, _) = rooms::title_words(s);
        let est = (70.0 + words.chars().count() as f32 * 9.0).min(260.0);
        widths.push(title_action_slot_w(s, title_action_pill_w(&words), est));
    }
    let lines = title_action_lines(&widths, width, TITLE_ACTION_GAP).max(if phone { 2 } else { 1 });
    title_action_line_h(s) * lines as f32 + TITLE_ACTION_GAP * (lines - 1) as f32
}

/// The room of [`play_buttons`] until it's known what can be played, so nothing under them moves when they come.
fn actions_room(s: &State, page: Option<&TitlePage>, width: f32, high: f32) -> El {
    let mut room = row().key("title-room").w(width).min_h(high).items_center();
    if compact() { room = room.justify_center(); }
    // What is at hand comes within a frame or two: no words for that long.
    let said = if s.page_retry.is_some() { "Couldn’t load this. Trying again…" } else if page.is_some() { "Loading…" } else { return room };
    room = room.child(label(said, 14.0, 400.0, c(DIM)).wrap());
    if desktop_layout() { room = room.gap(TITLE_ACTION_GAP).child(rooms::title_button(s)); }
    room
}

/// The room a show's Record control takes below the actions row, and the gap above it; both the room made while a
/// title's files are coming and the final actions use these so nothing under them moves.
const TITLE_RECORD_H: f32 = 60.0;
const TITLE_RECORD_GAP: f32 = 10.0;

/// The fixed right column a computer's title action row keeps for Manage files, present or not, so its arrival cannot
/// rewrap the row or add a line.
const TITLE_FILES_COL_W: f32 = 48.0;

/// Manage files on a title page as an icon button, its words on the label and help.
fn title_files_action(s: &State, card: &Card) -> El {
    let card = card.clone();
    round_action(s, "title-files", MANAGE_FILES, &icons::FOLDER, false, move |s| s.open_files(&card))
}

/// A title's Play row (or its room while the files are still coming), the Watch together pill on its own line on a phone
/// and a TV, and, for a show, Record under it.
fn title_actions(s: &State, page: Option<&TitlePage>, card: &Card, eps: &[(Episode, usize)], width: f32) -> El {
    let desktop = desktop_layout();
    let row_w = if desktop { (width - TITLE_FILES_COL_W - TITLE_ACTION_GAP).max(0.0) } else { width };
    let high = title_actions_reserve_h(s, card, row_w);
    let ready = page.filter(|p| !p.waits_for("files"));
    let files = ready.is_some_and(of_this_library);
    let actions = match ready {
        Some(p) => {
            let content = col().w(row_w).min_h(high).child(play_buttons(s, p, card, eps, row_w));
            if desktop {
                let slot = if files { title_files_action(s, card) } else { el().w(TITLE_FILES_COL_W) };
                row().w(width).gap(TITLE_ACTION_GAP).items_start().child(content).child(slot)
            } else { content }
        }
        None => {
            let room = actions_room(s, page, row_w, high);
            if desktop {
                row().w(width).gap(TITLE_ACTION_GAP).items_start().child(room).child(el().w(TITLE_FILES_COL_W))
            } else { room }
        }
    };
    let mut out = col().w(width).gap(TITLE_RECORD_GAP).child(actions);
    if !desktop {
        // It took its own wrapped line before; keeping that line outside the Play row means its room is the same
        // whether the files are known yet, and a translated label can use the line's height without moving anything.
        let mut together = row().w(width).h(title_action_line_h(s)).items_center();
        if compact() { together = together.justify_center(); }
        together = together.child(rooms::title_button(s));
        if files { together = together.child(title_files_action(s, card).pin(None, Some(0.0), Some(0.0), None)); }
        out = out.child(together);
    }
    let Some(record) = recordings::title_control(s, card) else { return out };
    out.child(row().w(width).h(TITLE_RECORD_H).items_center().justify_center().child(record))
}

/// What a title's Play button plays.
struct ToPlay<'a> { item: Playing, pos: Option<&'a Position>, episode: Option<(i64, i64)>, count: usize }

fn to_play<'a>(page: &'a TitlePage, card: &Card, eps: &'a [(Episode, usize)]) -> Option<ToPlay<'a>> {
    let count = page.own.len() + page.copies.len();
    let choice = page.continuation.as_ref().or(page.recommended.as_ref());
    let selected = choice
        .and_then(|c| c.season.zip(c.episode))
        .and_then(|key| eps.iter().position(|(e, _)| (e.season, e.episode) == key))
        .unwrap_or_else(|| next_episode(eps));
    let (item, pos, episode, count) = if let Some((e, copies)) = eps.get(selected) {
        (
            playing(card, e),
            e.position.as_ref(),
            Some((e.season, e.episode)),
            *copies,
        )
    } else if let Some(e) = page
        .own
        .iter()
        .find(|e| choice.is_some_and(|c| c.key == e.media_key))
    {
        (playing(card, e), e.position.as_ref(), None, count)
    } else if let Some(cp) = page
        .copies
        .iter()
        .find(|cp| choice.is_some_and(|c| c.key == cp.media_key))
    {
        (movie_copy(card, cp), cp.position.as_ref(), None, count)
    } else if let Some(e) = page.own.first() {
        (playing(card, e), e.position.as_ref(), None, count)
    } else if let Some(cp) = page.copies.first() {
        (movie_copy(card, cp), cp.position.as_ref(), None, count)
    } else { return None };
    Some(ToPlay { item: choice.and_then(|c| c.play.clone()).unwrap_or(item), pos, episode, count })
}

/// Whether its Sources are of the whole show. Of a show only add-ons have, there is no whole to look over: they are asked
/// about one episode.
fn whole_show(page: &TitlePage, card: &Card) -> bool {
    card.show && !(page.addons && page.own.is_empty() && page.episodes.iter().all(|e| e.media_key.starts_with("add|")))
}

fn play_buttons(
    s: &State,
    page: &TitlePage,
    card: &Card,
    eps: &[(Episode, usize)],
    width: f32,
) -> El {
    let Some(ToPlay { item, pos, episode, count }) = to_play(page, card, eps) else {
        // Nothing playable: the note and the Watchlist pill share the one actions row (wrapping and
        // centring on a phone), instead of stacking as two loose rows.
        let mut actions = row().w(width).gap(TITLE_ACTION_GAP).items_center().flex_wrap();
        if compact() { actions = actions.justify_center(); }
        actions = actions.child(label(
            "Not in your library or on your server",
            if on_tv() { tv_metrics::BODY } else { 14.0 },
            500.0,
            c(DIM),
        ).truncate().shrink());
        // Torrents of a film are looked for when they're asked for; a show's episodes have their own Sources.
        if page.torrents && !card.show && card.tmdb.is_some() {
            actions = actions.child(row().key("sources").h(if on_tv() { tv_metrics::TITLE_PILL_H } else { 48.0 }).px(18.0).gap(8.0).radius(if on_tv() { tv_metrics::TITLE_PILL_RADIUS } else { 24.0 }).items_center()
                .fill(Color::WHITE).hover_fill(white(0.88)).tv().focus_fill(black(0.12)).cursor(Cursor::Pointer).focusable(true).press_on_return()
                .on_press(|s: &mut State| s.show_sources(None))
                .child(icon(&icons::LAYERS, if on_tv() { 15.0 } else { 18.0 }).color(Color::BLACK))
                .child(label("Find a torrent", if on_tv() { tv_metrics::BODY } else { 14.0 }, 700.0, Color::BLACK).truncate()));
        }
        if card.tmdb.is_some() {
            actions = actions.child(watchlist_action(s, card));
        }
        if desktop_layout() { actions = actions.child(rooms::title_button(s)); }
        return actions;
    };
    let resume = pos
        .filter(|p| !p.finished() && p.p > 5_000 && item.start.is_some_and(|start| start > 5_000));
    let caption = match episode {
        Some((season, number)) => format!(
            "{} S{season} · E{number}",
            if resume.is_some() { "Resume" } else { "Play" }
        ),
        None => match resume {
            Some(p) => {
                time_left(p).map_or_else(|| "Resume".into(), |left| format!("Resume · {left}"))
            }
            None => "Watch now".into(),
        },
    };
    #[cfg(linked)]
    // Marked as watched without ever being opened, it has a length of 1.
    let cast = {
        let (mut named, length) = (item.clone(), pos.map(|p| p.d).filter(|d| *d > 1).unwrap_or(0));
        stamp_identity(&mut named, card, episode);
        Some(crate::devices::Choice::new(&item.media_key, &item.title, item.start.unwrap_or(0), length).of(&named, length as f64 / 1000.0))
    }.filter(|c| crate::devices::linked() && !item.media_key.is_empty() && (cfg!(engine) || c.item().is_some()));
    let phone = compact();
    // On a phone Play and Sources share one row, so size them from `width` here (the row's 10pt gap
    // included) and apply `source_width` to the Sources pill below. A show's pill is wider (156pt)
    // and, with the tighter phone padding/icon below, its "Show sources" label gets ~110pt — it
    // truncated at the old 150pt/16pt-padding sizing ("Show sourc…") — while Play keeps the rest.
    let (source_width, play_width) = title_play_widths(card, width);
    // A show's top button opens the show-wide overview; a movie's opens its own sheet directly.
    let show_card = whole_show(page, card);
    let sources_label = if show_card { "Show sources".to_string() } else if page.addons { "Sources".to_string() } else { format!("Sources · {count}") };
    // Strong white primary pill: the one action that starts playback.
    let mut play = row()
        .key("play")
        .w(play_width)
        .h(if on_tv() { tv_metrics::TITLE_PILL_H } else { 48.0 })
        .px(if phone { 12.0 } else if on_tv() { 14.0 } else { 16.0 })
        .gap(if on_tv() { 7.0 } else { 8.0 })
        .radius(if on_tv() { tv_metrics::TITLE_PILL_RADIUS } else { 24.0 })
        .center()
        .fill(Color::WHITE)
        .hover_fill(white(0.88))
        .hover_scale(card_grow(s)).hover_motion(card_grow_curve(), card_grow_curve())
        .tv().focus_fill(black(0.12))
        .cursor(Cursor::Pointer)
        .focusable(true)
        .press_on_return()
        .on_press(move |s: &mut State| play_title(s, &item, episode))
        .child(icon(&icons::PLAY, if on_tv() { 17.0 } else { 20.0 }).color(Color::BLACK))
        .child(label(caption, if on_tv() { tv_metrics::BODY } else { 14.0 }, 700.0, Color::BLACK).truncate());
    if let Some(p) = resume.filter(|p| p.d > 0) {
        let track = (play_width - 44.0).max(0.0);
        play = play.child(
            el().pin(Some(22.0), None, None, Some(6.0))
                .w(track)
                .h(3.0)
                .radius(2.0)
                .fill(black(0.14))
                .child(
                    el().h_full()
                        .w(track * (p.p as f32 / p.d as f32).clamp(0.0, 1.0))
                        .radius(2.0)
                        .fill(black(0.68)),
                ),
        );
    }
    let sources_base = row()
        .key("sources")
        .h(if on_tv() { tv_metrics::TITLE_PILL_H } else { 48.0 })
        .px(if phone { 12.0 } else if on_tv() { 14.0 } else { 16.0 })
        .gap(if phone { 6.0 } else if on_tv() { 6.0 } else { 7.0 })
        .radius(if on_tv() { tv_metrics::TITLE_PILL_RADIUS } else { 24.0 })
        .items_center();
    let mut sources = if on_tv() {
        sources_base.fill(white(0.10)).border_gradient(1.0, white(0.3), white(0.14))
    } else {
        glass_live_art(sources_base, 24.0)
    }
        .hover_fill(white(0.18))
        .hover_scale(card_grow(s)).hover_motion(card_grow_curve(), card_grow_curve())
        .tv().focus_fill(white(0.14))
        .cursor(Cursor::Pointer)
        .focusable(true)
        .press_on_return()
        .on_press(move |s: &mut State| if show_card { s.open_show_sources() } else { s.show_sources(episode) })
        .child(icon(&icons::LAYERS, if phone { 16.0 } else if on_tv() { 15.0 } else { 18.0 }).color(Color::WHITE))
        .child(label(sources_label, if phone { 13.0 } else if on_tv() { tv_metrics::BODY } else { 14.0 }, 600.0, Color::WHITE).truncate());
    if phone { sources = sources.w(source_width).center(); }
    let mut actions = row().w(width).gap(TITLE_ACTION_GAP).items_center().flex_wrap();
    if phone { actions = actions.justify_center(); }
    actions = actions.child(title_growth_slot(s, "play", play_width, play));
    if card.tmdb.is_some() {
        let sources_est = if phone { source_width } else if on_tv() { 153.0 } else { 180.0 };
        actions = actions.child(title_growth_slot(s, "sources", sources_est, sources));
        actions = actions.child(watchlist_action(s, card));
    }
    if card.tmdb.is_some() || of_this_library(page) { actions = actions.child(watched_action(s, page, card, eps)); }
    #[cfg(linked)]
    if let Some(item) = cast {
        actions = actions.child(title_growth_slot(s, "play-on", 58.0 + "Play on".chars().count() as f32 * 9.0,
            title_action(s, "play-on", "Play on", &icons::DEVICES, false)
                .on_press(move |s: &mut State| crate::devices::show(s, Some(item.clone())))));
    }
    if desktop_layout() { actions = actions.child(rooms::title_button(s)); }
    actions
}

/// What a library title's files are looked after with, in its menu and on its page.
pub(crate) const MANAGE_FILES: &str = "Manage files";

fn season_name(n: i64) -> String { if n == 0 { "Specials".into() } else { format!("Season {n}") } }

fn watched(e: &Episode) -> bool { e.position.as_ref().is_some_and(|p| p.d > 0 && p.p as f64 / p.d as f64 > 0.95) }

/// Watched/progress for the show-sources dialogs' episode rows (`ShowEpisodeSource`/
/// `ShowSeasonEpisode` carry the same `Position` as a title-page `Episode`).
fn pos_watched(position: &Option<Position>) -> bool { position.as_ref().is_some_and(|p| p.finished()) }

fn pos_progress(position: &Option<Position>) -> Option<f32> {
    position.as_ref().filter(|p| p.d > 0 && !p.finished())
        .map(|p| (p.p as f32 / p.d as f32).clamp(0.0, 1.0)).filter(|f| *f > 0.0)
}

/// The index `next_episode` would pick over `items` (list order): the meaningful position with the
/// latest stamp, or the first unwatched episode after it when that one is finished.
fn up_next_index<T>(items: &[T], position: impl Fn(&T) -> &Option<Position>, watched: impl Fn(&T) -> bool) -> Option<usize> {
    if items.is_empty() { return None; }
    let at = items.iter().enumerate()
        .filter(|(_, item)| position(item).as_ref().is_some_and(|p| p.meaningful()))
        .max_by_key(|(_, item)| position(item).as_ref().map_or(0, |p| p.t))
        .map(|(i, _)| i).unwrap_or(0);
    if watched(&items[at]) {
        (at + 1..items.len()).find(|&i| !watched(&items[i]))
    } else {
        Some(at)
    }
}

/// The most episodes of a season that are all built at once. A longer one builds the rows near the screen.
const EPISODES_AT_ONCE: usize = 60;

/// The chosen season's episodes, and what their tiles need besides.
struct EpisodeTiles { card: std::rc::Rc<Card>, cell: f32, addons: bool, any_downloaded: bool, only_downloaded: bool, list: Vec<EpisodeTile> }

/// `last`: nothing is to the right of it.
struct EpisodeTile { episode: std::rc::Rc<Episode>, copies: usize, next: bool, downloaded: bool, downloading: bool, last: bool }

fn episode_tile(s: &State, tiles: &EpisodeTiles, t: &EpisodeTile) -> El {
    let (card, e, copies, cell, addons) = (&*tiles.card, &*t.episode, t.copies, tiles.cell, tiles.addons);
    let item = playing(card, e);
    let episode = Some((e.season, e.episode));
    let is_dl = t.downloaded;
    let is_ing = t.downloading;
    let has_dl = tiles.any_downloaded;
    let dim = has_dl && !is_dl && !is_ing && !tiles.only_downloaded;
    let progress = e.position.as_ref().filter(|p| p.d > 0 && !watched(e)).map(|p| p.p as f32 / p.d as f32).filter(|p| *p > 0.0);
    // Leave room for the episode name beside the Sources button at high interface zoom.
    let thumb = if on_tv() { if cell < 238.0 { 54.0 } else if cell < 281.0 { 77.0 } else { 116.0 } } else if cell < 280.0 { 64.0 } else if cell < 330.0 { 90.0 } else { 136.0 };
    let mut still = art(s, e.still.as_deref(), "w300", el().w(thumb).h(thumb * 9.0 / 16.0).radius(if on_tv() { 5.0 } else { 6.0 }).clip_rounded(if on_tv() { 5.0 } else { 6.0 }).fill(c(0x1F2A3A)));
    if e.still.is_none() { still = still.center().child(label(format!("E{}", e.episode), 13.0, 500.0, c(0x9E9E9E))); }
    if let Some(p) = progress {
        still = still.child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(3.0).fill(white(0.3)).child(el().h_full().w(thumb * p.clamp(0.0, 1.0)).fill(Color::WHITE)));
    }
    if dim {
        still = still.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(black(0.45)));
    }
    if watched(e) {
        still = still.child(el().pin(None, Some(4.0), Some(4.0), None).size(18.0, 18.0).radius(9.0).fill(black(0.45)).center()
            .child(icon(&icons::CHECK, 14.0).color(Color::WHITE)));
    }
    if is_dl {
        still = still.child(el().pin(Some(4.0), Some(4.0), None, None).size(18.0, 18.0).radius(9.0).fill(Color::WHITE).center()
            .child(icon(&icons::DOWNLOAD, 12.0).color(Color::BLACK)));
    } else if is_ing {
        still = still.child(el().pin(Some(4.0), Some(4.0), None, None).size(18.0, 18.0).radius(9.0).fill(black(0.55)).center()
            .child(icon(&icons::DOWNLOAD, 12.0).color(Color::WHITE)));
    }
    let title = match e.name.as_deref().filter(|n| !n.trim().get(..7).is_some_and(|prefix| prefix.eq_ignore_ascii_case("episode"))) {
        Some(n) => format!("{}. {n}", e.episode),
        None => format!("Episode {}", e.episode),
    };
    let meta = if watched(e) { Some("Watched") } else if t.next { Some("Up next") } else { None };
    let mut text = col().grow(1.0).shrink().gap(2.0)
        .child(label(title, if on_tv() { tv_metrics::BODY } else { 14.0 }, 600.0, if dim { c(0x8E8E8E) } else { Color::WHITE }).wrap().max_lines(2));
    if let Some(meta) = meta { text = text.child(label(meta, if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 500.0, if dim { c(0x6F6F6F) } else { c(0xBDBDBD) })); }
    if let Some(o) = e.overview.as_deref().filter(|o| !o.trim().is_empty()) { text = text.child(label(o, if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 400.0, if dim { c(0x6F6F6F) } else { c(0xA8A8A8) }).wrap().max_lines(2)); }
    let focus_key = format!("ep-{}-{}", e.season, e.episode);
    // Shared by the focus, hold and secondary-press handlers, which copy it only when they run.
    let ctx = (tiles.card.clone(), t.episode.clone());
    let ctx_key = format!("ep-play-{}-{}", e.season, e.episode);
    let (focus_ctx, held_ctx, held_key) = (ctx.clone(), ctx, ctx_key.clone());
    let play = row().key(ctx_key.clone()).grow(1.0).shrink().px(if on_tv() { 9.0 } else { 10.0 }).py(if on_tv() { 9.0 } else { 10.0 }).gap(if on_tv() { 10.0 } else { 12.0 }).radius(if on_tv() { 10.0 } else { 12.0 }).cursor(Cursor::Pointer)
        .hover(white(0.04)).press(white(0.10)).no_focus_ring().focus_fill(white(0.16)).focusable(true).press_on_return()
        .tv().on_press(move |s: &mut State| play_title(s, &item, episode)).child(still).child(text)
        // `tv_focus_ctx` is read at menu-open/event time, never by `view` (see
        // `tv_context`), so on TV this needs no rebuild: a full title-page rebuild
        // per episode focus gain is pure waste.
        .chain_on_focus_change(move |s: &mut State, on, tx| {
            if on { s.set_title_episode_context(&ctx_key, &focus_ctx.0, &focus_ctx.1); }
            if on_tv() { tx.live_only(); }
        });
    let tile = row().key(focus_key).w(cell).radius(if on_tv() { 10.0 } else { 12.0 }).fill(white(0.03));
    // Pointer context on every tile (also single-copy ones, whose only heap is this menu):
    // Rune suppresses the normal press after a hold. The Sources button is a sibling so it
    // can't also start Play. A hold (or right-click) opens the episode's context menu —
    // Choose sources lives there — and the hold ring tracks the pointer while it is down,
    // as on cards. Focus (no ring) is queued first so the modal restores to this tile.
    let play = held_menu(play, &held_key, move |s, me| s.set_title_episode_context(me, &held_ctx.0, &held_ctx.1));
    let sources = (copies > 1 || addons) && card.tmdb.is_some();
    // Nothing is to the right of the last tile in a line: without this a remote's Right went to the cast, far below.
    let tile = if on_tv() && t.last {
        tile.on_key(move |_: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
            let end = ev.key == rune::Key::Right && !(sources && tx.focused().is_some_and(|k| k.starts_with("ep-play-")));
            if end { tx.live_only(); }
            end
        })
    } else { tile };
    if !sources { return tile.child(play); }
    let choose = row().key(format!("ep-sources-{}-{}", e.season, e.episode)).self_center()
        .h(if on_tv() { tv_metrics::EP_SOURCE_H } else if compact() { TOUCH } else { 36.0 }).px(if on_tv() { 10.0 } else { 9.0 }).gap(4.0).radius(if on_tv() { 19.0 } else if compact() { TOUCH / 2.0 } else { 18.0 }).items_center().fill(white(0.08)).hover_fill(white(0.18))
        .border_gradient(1.0, white(0.25), white(0.16)).no_focus_ring().focus_fill(white(0.16)).cursor(Cursor::Pointer)
        .label(if addons { format!("Sources for {}", e.label) } else { format!("{copies} sources for {}", e.label) })
        .help(if addons { "Sources".to_string() } else { format!("Sources · {copies}") }).focusable(true).press_on_return()
        .tv().on_press(move |s: &mut State| s.show_sources(episode))
        .child(icon(&icons::LAYERS, if on_tv() { 14.0 } else { 16.0 }).color(Color::WHITE));
    // How many there are isn't known before the add-ons are asked.
    let choose = if addons { choose } else { choose.child(label(copies.to_string(), if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 600.0, c(0xE8E8E8))) };
    tile.pr(10.0).child(play).child(choose)
}

/// As the Android app on wide screens: the seasons in a column (poster, name, watched), the chosen season's episodes
/// beside it in two columns of tiles (still with progress, number and title, up next or watched, two lines of plot).
fn episodes(s: &State, eps: &[(Episode, usize)], season: i64, downloaded_only: bool, card: &Card, details: Option<&Details>, w: f32) -> El {
    let addons = s.open.last().and_then(|o| o.page.as_ref()).is_some_and(|p| p.addons);
    // Download state indexed once for this view (done=1, downloading=2), instead of each
    // `downloaded_episode`/`downloading_episode` call rescanning every download per episode.
    let mut dl_index: std::collections::HashMap<(i64, i64), u8> = std::collections::HashMap::new();
    if let Some(tmdb) = card.tmdb {
        for d in &s.downloads {
            if d.tmdb != Some(tmdb) { continue; }
            let (Some(season), Some(number)) = (d.season, d.episode) else { continue; };
            let flags = match d.state.as_str() { "done" => 1, "running" | "queued" => 2, _ => continue };
            *dl_index.entry((season as i64, number as i64)).or_insert(0) |= flags;
        }
    }
    let is_downloaded = |e: &Episode| dl_index.get(&(e.season, e.episode)).is_some_and(|f| f & 1 != 0);
    let is_downloading = |e: &Episode| dl_index.get(&(e.season, e.episode)).is_some_and(|f| f & 2 != 0);
    let downloaded_count = eps.iter().filter(|(e, _)| is_downloaded(e)).count();
    let only_dl = downloaded_only && downloaded_count > 0;
    // References into `eps`: no per-view clone of every episode just to filter or skim it.
    let shown: Vec<&(Episode, usize)> = if only_dl {
        eps.iter().filter(|(e, _)| is_downloaded(e)).collect()
    } else {
        eps.iter().collect()
    };
    let mut seasons: Vec<i64> = shown.iter().map(|(e, _)| e.season).collect();
    seasons.dedup();
    let season = if seasons.contains(&season) { season } else { seasons.first().copied().unwrap_or(season) };
    // Season totals/watched in one pass, shared by the desktop rail and the phone cards below
    // (instead of rescanning `shown` per season in each).
    let mut summaries: std::collections::HashMap<i64, (usize, usize)> = std::collections::HashMap::new();
    for (e, _) in &shown {
        let entry = summaries.entry(e.season).or_insert((0, 0));
        entry.0 += 1;
        if watched(e) { entry.1 += 1; }
    }
    let next = up_next_index(&shown, |e| &e.0.position, |e| watched(&e.0)).unwrap_or(usize::MAX);
    let inset = if on_tv() { tv_metrics::PAGE_CONTENT_INSET } else if compact() || w < 900.0 { 16.0 } else { 44.0 };
    let phone = compact();
    let rail_gap = if on_tv() { 20.0 } else { 24.0 };
    let room = w - page_start() - inset - page_right(inset) - if phone { 0.0 } else { rail_gap };
    let side = if phone { 0.0 } else if on_tv() { (room - 306.0).clamp(133.0, 221.0) } else { (room - 360.0).clamp(156.0, 260.0) };
    let toggle = if downloaded_count > 0 {
        Some(filter_toggle("ep-downloaded-only".into(), "Downloaded only", downloaded_count, only_dl, "Show only episodes downloaded on this device")
            .tv().on_switch(only_dl, |s: &mut State| { if let Some(o) = s.open.last_mut() { o.downloaded_only = !o.downloaded_only; } }))
    } else { None };
    // A hold, a right-click, or Menu on a remote marks the whole season.
    let menu_card = std::rc::Rc::new(card.clone());
    let season_menu = |e: El, key: String, n: i64, seen: bool| {
        let (card, focus_card, focus_key) = (menu_card.clone(), menu_card.clone(), key.clone());
        let e = e.chain_on_focus_change(move |s: &mut State, on, tx| {
            if on { s.set_season_context(&focus_key, &focus_card, n, &season_name(n), seen); }
            if on_tv() { tx.live_only(); }
        });
        held_menu(e, &key, move |s, me| s.set_season_context(me, &card, n, &season_name(n), seen))
    };
    // Of all its episodes, not only those downloaded: the switch narrows what is listed, not what was watched.
    let all_seen = |n: i64| eps.iter().filter(|(e, _)| e.season == n).all(|(e, _)| watched(e));
    // The desktop season rail (built only there; the phone branch below uses its own cards).
    let list = if phone { el() } else { col().w(side).gap(4.0).children(seasons.iter().map(|&n| {
        let (total, seen) = summaries.get(&n).copied().unwrap_or((0, 0));
        let on = n == season;
        let note = if only_dl { format!("{total} downloaded") } else if seen >= total { "Watched".to_string() } else if seen > 0 { format!("{seen}/{total} watched") } else { format!("{total} episodes") };
        let mut text = col().grow(1.0).shrink().gap(2.0).pl(if on_tv() { 10.0 } else { 12.0 })
            .child(label(season_name(n), if on_tv() { tv_metrics::BODY } else { 14.0 }, if on { 600.0 } else { 400.0 }, if on { Color::WHITE } else { c(0xC4C4C4) }).truncate())
            .child(label(note, if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 400.0, c(0x9A9A9A)).truncate());
        if seen > 0 {
            let bar = side - 12.0 - 40.0 - 12.0 - 12.0;
            text = text.child(el().w(bar).h(3.0).radius(2.0).fill(white(0.2))
                .child(el().h_full().w(bar * seen as f32 / total.max(1) as f32).fill(Color::WHITE)));
        }
        let line = row().key(format!("season-{n}")).w_full().px(if on_tv() { 5.0 } else { 6.0 }).py(if on_tv() { 5.0 } else { 6.0 }).radius(if on_tv() { 8.5 } else { 10.0 }).items_center().cursor(Cursor::Pointer)
            .fill(if on { white(0.12) } else { white(0.0) }).hover_fill(white(0.08))
            .no_focus_ring().focus_fill(white(0.16)).focusable(true).press_on_return()
            // Inner ring: rail rows pack at a 4pt gap, barely the outside ring's
            // 3.5pt extent, so the ring would paint over its neighbours.
            .tv().tv_inner_ring().on_choose(move |s: &mut State| { if let Some(o) = s.open.last_mut() { o.season = n; } })
            .child(art(s, card.poster.as_deref(), "w185", el().w(if on_tv() { 34.0 } else { 40.0 }).h(if on_tv() { 51.0 } else { 60.0 }).radius(if on_tv() { 4.5 } else { 5.0 }).clip_rounded(if on_tv() { 4.5 } else { 5.0 }).fill(c(0x1F2A3A))).opacity(if on { 1.0 } else { 0.6 }))
            .child(text);
        season_menu(line, format!("season-{n}"), n, all_seen(n))
    }))
    };

    let usable = (room - side).max(0.0);
    let cols = if usable > if on_tv() { 646.0 } else { 760.0 } { 2.0 } else { 1.0 };
    let cell_gap = if on_tv() { 10.0 } else { 12.0 };
    let cell = (usable - (cols - 1.0) * cell_gap) / cols;
    let in_season = summaries.get(&season).map_or(0, |x| x.0);
    let tiles = EpisodeTiles {
        card: std::rc::Rc::new(card.clone()), cell, addons, any_downloaded: downloaded_count > 0, only_downloaded: only_dl,
        list: shown.iter().enumerate().filter(|(_, (e, _))| e.season == season).enumerate()
            .map(|(n, (at, (e, copies)))| EpisodeTile { last: (n + 1) % cols as usize == 0 || n + 1 == in_season, episode: std::rc::Rc::new(e.clone()), copies: *copies, next: at == next, downloaded: is_downloaded(e), downloading: is_downloading(e) }).collect(),
    };
    let across = |e: El| if phone { e.w_full() } else { e.grow(1.0).shrink() };
    let grid = if tiles.list.len() <= EPISODES_AT_ONCE {
        across(row()).flex_wrap().gap(cell_gap).children(tiles.list.iter().map(|t| episode_tile(s, &tiles, t)))
    } else {
        // Of a long season only the rows near the screen are built. All of those at once (`Eager`): built a few at a time, an
        // arrow pressed just after a long way down lands on whichever was there.
        let (cols, count) = (cols as usize, tiles.list.len());
        let rows = count.div_ceil(cols);
        // Another season, or another number of episodes, is another list to Rune, which keeps the old one's heights.
        let key = format!("episodes-{season}-{count}-{cols}");
        let inner = key.clone();
        across(col()).key(key).growth(GrowthSpec::default()).virtual_fill(rune::VirtualFill::Eager).virtual_rows(rows, if on_tv() { 84.0 } else { 98.0 } + cell_gap,
            move |_: &State, r| Cow::Owned(format!("{inner}-{r}")),
            move |s: &State, r| row().w_full().gap(cell_gap).pb(if r + 1 < rows { cell_gap } else { 0.0 })
                .children(tiles.list[r * cols..((r + 1) * cols).min(count)].iter().map(|t| episode_tile(s, &tiles, t))))
    };
    if phone {
        let count = seasons.len();
        let season_cards = seasons.iter().map(|&n| {
            let selected = n == season;
            let (total, seen) = summaries.get(&n).copied().unwrap_or((0, 0));
            let note = if only_dl { format!("{total} downloaded") }
                else if seen >= total { "Watched".to_string() }
                else if seen > 0 { format!("{seen}/{total} watched") } else { format!("{total} episodes") };
            let poster = details.and_then(|d| d.season_posters.get(&n)).map(String::as_str);
            let mut image = art(s, poster.or(card.poster.as_deref()), "w342",
                el().w(80.0).h(120.0).radius(8.0).clip_rounded(8.0).fill(c(0x1B2635)));
            if poster.is_none() {
                image = image.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center()
                    .child(el().px(8.0).py(4.0).radius(5.0).fill(black(0.6)).child(label(if n == 0 { "SP".into() } else { format!("S{n}") }, 18.0, 700.0, Color::WHITE))));
            }
            if seen > 0 {
                image = image.child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(3.0).fill(white(0.25))
                    .child(el().w(80.0 * seen as f32 / total.max(1) as f32).h_full().fill(Color::WHITE)));
            }
            let tile = col().key(format!("phone-season-{n}")).w(80.0).gap(4.0).cursor(Cursor::Pointer)
                .on_choose(move |s: &mut State| { if let Some(o) = s.open.last_mut() { o.season = n; } })
                .child(image.border(if selected { 2.0 } else { 0.0 }, Color::WHITE).opacity(if selected { 1.0 } else { 0.7 }))
                .child(label(season_name(n), 13.0, if selected { 600.0 } else { 400.0 }, c(INK)).truncate())
                .child(label(note, 11.0, 400.0, c(DIM)).truncate());
            season_menu(tile, format!("phone-season-{n}"), n, all_seen(n))
        }).collect();
        let mut season_head = row().w_full().pl(inset).pr(page_right(inset)).gap(12.0).items_center()
            .child(section_title(&format!("{count} season{}", if count == 1 { "" } else { "s" })))
            .child(el().grow(1.0));
        if let Some(toggle) = toggle { season_head = season_head.child(toggle); }
        col().w_full().gap(12.0).pt(6.0)
            .child(season_head)
            .child(carousel_at(s, "phone-seasons".into(), inset, season_cards))
            .child(section_title(&season_name(season)).pl(inset))
            .child(col().w_full().px(inset).child(grid))
    } else {
        let mut episodes_head = row().w_full().pl(page_start() + inset).pr(page_right(inset)).gap(12.0).items_center()
            .child(section_title("Episodes"))
            .child(el().grow(1.0));
        if let Some(toggle) = toggle { episodes_head = episodes_head.child(toggle); }
        col().w_full().gap(12.0).pt(18.0)
            .child(episodes_head)
            .child(row().w_full().gap(rail_gap).pl(page_start() + inset).pr(page_right(inset)).items_start().child(list).child(grid))
    }
}

/// The server sends the version's display label and quality, often the same string. It
/// doesn't send playlist names or raw provider tags. Never derive either from a stream URL.
fn version_label(cp: &MovieCopy) -> String {
    if !cp.version.trim().is_empty() { return cp.version.clone(); }
    let name = cp.label.trim();
    match (name, quality(cp.quality)) {
        ("" | "Copy", q) => q.unwrap_or("Playlist copy").to_string(),
        (_, Some(q)) if !name.eq_ignore_ascii_case(q) => format!("{name} · {q}"),
        _ => name.to_string(),
    }
}

/// "3 days ago", "5 months ago", from a unix time in seconds.
fn ago(t: i64) -> Option<String> {
    let now = crate::net::wall_ms() / 1000;
    let days = (now - t) / 86_400;
    if t <= 0 || days < 0 { return None; }
    Some(match days { 0 => "today".into(), 1 => "yesterday".into(), d if d < 31 => format!("{d} days ago"), d if d < 365 => format!("{} months ago", (d / 30).max(1)),
        d => format!("{} years ago", d / 365) })
}

/// "2.4 GB", "820 MB".
pub(crate) fn bytes_text(b: f64) -> String { if b >= 1e9 { format!("{:.1} GB", b / 1e9) } else { format!("{:.0} MB", b / 1e6) } }

/// What a torrent's or file's name says about it, when nothing has probed it: codec, bit depth, sound.
fn name_tech(name: &str) -> Vec<&'static str> {
    let n = name.to_ascii_lowercase();
    let mut out = Vec::new();
    if n.contains("x265") || n.contains("hevc") || n.contains("h265") || n.contains("h.265") { out.push("HEVC"); }
    else if n.contains("x264") || n.contains("h264") || n.contains("h.264") || n.contains("avc") { out.push("H.264"); }
    else if n.contains("av1") { out.push("AV1"); }
    if n.contains("10bit") || n.contains("10-bit") { out.push("10-bit"); }
    if n.contains("atmos") { out.push("Atmos"); }
    if n.contains("7.1") { out.push("7.1"); } else if n.contains("5.1") || n.contains("ddp5") || n.contains("dd5") { out.push("5.1"); }
    if n.contains("remux") { out.push("Remux"); } else if n.contains("bluray") || n.contains("brrip") || n.contains("bdrip") { out.push("Blu-ray"); }
    else if n.contains("web-dl") || n.contains("webdl") { out.push("WEB-DL"); } else if n.contains("webrip") { out.push("WEBRip"); }
    out
}

/// How a torrent is likely to go, from its seeders (the Android app's torrentHealth).
fn health(seeders: i64, goes: Option<&str>) -> &'static str {
    match goes { Some("great") => return "Streams well", Some("good") => return "Should stream", Some("slow") => return "May stop and start", Some("poor") => return "Too slow to stream", Some("dead") => return "Nobody has all of it", _ => {} }
    match seeders { s if s >= 50 => "Fast", s if s >= 10 => "Good", s if s >= 3 => "Slow", _ => "May not finish" }
}

/// "90 seeders, 10 leechers"
fn sharing(seeders: i64, leechers: Option<i64>) -> String {
    let some = |n: i64, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    match leechers { Some(l) => format!("{}, {}", some(seeders, "seeder"), some(l, "leecher")), None => some(seeders, "seeder") }
}

/// A thin download progress bar of a fixed `width` (the row's text column has no known width to
/// take a share of), filled to `frac` of it in `fill`.
pub(crate) fn download_bar(frac: f32, width: f32, fill: Color) -> El {
    el().w(width).h(4.0).radius(2.0).clip_rounded(2.0).fill(white(0.22))
        .child(el().h_full().w(width * frac.clamp(0.0, 1.0)).fill(fill))
}

/// A download's measured speed, compactly ("12.4 MB/s"); the sample is whole bytes a second.
pub(crate) fn speed_text(speed: u64) -> String {
    if speed >= 1_000_000_000 { format!("{:.1} GB/s", speed as f64 / 1e9) }
    else if speed >= 1_000_000 { format!("{:.1} MB/s", speed as f64 / 1e6) }
    else if speed >= 1_000 { format!("{:.0} KB/s", speed as f64 / 1_000.0) }
    else { format!("{speed} B/s") }
}

/// Whether a download is a copy of this source: by the source key core stamped on it, else (an
/// older core without one) by its version label for this title/episode.
fn download_matches(d: &DownloadItem, src: &Source, card: &Card, episode: Option<(i64, i64)>) -> bool {
    if d.source_key.as_deref() == Some(src.key.as_str()) { return true; }
    if d.label != src.version || card.tmdb.is_none() || d.tmdb != card.tmdb { return false; }
    match episode {
        Some((se, ep)) => d.season == Some(se as i32) && d.episode == Some(ep as i32),
        None => d.kind != "episode",
    }
}

/// Whether this copy can be downloaded to where the Download buttons send one.
fn fetched(s: &State, src: &Source) -> bool {
    if s.saves_to_server(&src.key) { return src.server; }
    if src.origin == "torrent" { return s.dl.all.torrents_here; }
    src.device || !matches!(src.origin.as_str(), "addon" | "server")
}

/// This source's download, if core holds one: the sheet's in-flight list first (freshest), then
/// /api/saves (which also knows the finished copies); an in-flight or failed copy beats a done one.
fn source_download(s: &State, saving: &[DownloadItem], src: &Source, card: &Card, episode: Option<(i64, i64)>) -> Option<DownloadItem> {
    let mut seen: Vec<String> = Vec::new();
    let mut candidates: Vec<&DownloadItem> = Vec::new();
    // One the media server has or gets counts too, but a finished one there isn't one here.
    let there = s.saves_to_server(&src.key);
    let at_server = s.saves_at(true).iter().filter(|d| there || matches!(d.state.as_str(), "running" | "queued"));
    for d in saving.iter().chain(s.downloads.iter()).chain(at_server) {
        // One whose file is gone can be downloaded again.
        if d.missing.is_none() && download_matches(d, src, card, episode) && !seen.iter().any(|id| id == &d.id) {
            seen.push(d.id.clone());
            candidates.push(d);
        }
    }
    candidates.iter().find(|d| d.state != "done").copied()
        .or_else(|| candidates.first().copied()).map(|d| d.clone())
}

/// A source's file size before anyone downloads it: the size core already fetched, else the probe's,
/// else the probe's bitrate over its duration (marked estimated with ~); nothing rather than a guess.
fn source_size_text(src: &Source, probe: Option<&Probe>) -> Option<String> {
    if let Some(b) = src.size.filter(|b| *b > 0.0) { return Some(bytes_text(b)); }
    if let Some(b) = probe.and_then(|p| p.size).filter(|b| *b > 0.0) { return Some(bytes_text(b)); }
    let p = probe?;
    if p.duration > 0.0 { if let Some(bitrate) = p.bitrate.filter(|b| *b > 0.0) { return Some(format!("~{}", bytes_text(bitrate * p.duration / 8.0))); } }
    None
}

/// A measured height as the same wordmark television cards carry ("4K"/"FHD"/"HD", with the plain
/// heights that have no wordmark of their own).
fn quality_label(height: i64) -> String {
    match height {
        4320 => "8K".into(), 2160 => "4K".into(), 1440 => "1440p".into(), 1080 => "FHD".into(),
        720 => "HD".into(), 0 => "—".into(), p => format!("{p}p"),
    }
}

/// Friendly language names for the source-file review panel.
fn language_name(code: &str) -> String {
    match code.to_ascii_lowercase().as_str() {
        "en" | "eng" | "english" => "English".into(),
        "de" | "ger" | "deu" | "german" => "German".into(),
        "fr" | "fre" | "fra" | "french" => "French".into(),
        "es" | "spa" | "spanish" => "Spanish".into(),
        "pt" | "por" | "portuguese" => "Portuguese".into(),
        "it" | "ita" | "italian" => "Italian".into(),
        "ar" | "ara" | "arabic" => "Arabic".into(),
        "fa" | "per" | "fas" | "persian" => "Persian".into(),
        "ja" | "jpn" | "japanese" => "Japanese".into(),
        "ru" | "rus" | "russian" => "Russian".into(),
        "hi" | "hin" | "hindi" => "Hindi".into(),
        "pl" | "pol" | "polish" => "Polish".into(),
        "tr" | "tur" | "turkish" => "Turkish".into(),
        "ko" | "kor" | "korean" => "Korean".into(),
        "zh" | "chi" | "zho" | "chinese" => "Chinese".into(),
        "nl" | "dut" | "nld" | "dutch" => "Dutch".into(),
        "sv" | "swe" | "swedish" => "Swedish".into(),
        "no" | "nor" | "norwegian" => "Norwegian".into(),
        "da" | "dan" | "danish" => "Danish".into(),
        "fi" | "fin" | "finnish" => "Finnish".into(),
        "el" | "gre" | "ell" | "greek" => "Greek".into(),
        "he" | "heb" | "hebrew" => "Hebrew".into(),
        "uk" | "ukr" | "ukrainian" => "Ukrainian".into(),
        other => other.to_ascii_uppercase(),
    }
}

fn codec_name(v: &str) -> String {
    match v.to_ascii_lowercase().as_str() {
        "hevc" | "h265" | "h.265" | "x265" => "HEVC".into(),
        "h264" | "h.264" | "avc" | "x264" => "H.264".into(),
        "av1" => "AV1".into(),
        o => o.to_uppercase(),
    }
}

fn audio_name(a: &str) -> String {
    match a.to_ascii_lowercase().as_str() {
        "eac3" => "DD+".into(), "ac3" => "DD".into(), "aac" => "AAC".into(), "truehd" => "TrueHD".into(),
        "dts" => "DTS".into(), "opus" => "Opus".into(), o => o.to_uppercase(),
    }
}

fn channel_name(c: i64) -> String {
    match c { 8 => "7.1".into(), 6 => "5.1".into(), 2 => "Stereo".into(), 1 => "Mono".into(), n => format!("{n} ch") }
}

/// The expanded file-wise review panel in the Sources sheet: full file name and the complete
/// technical/source picture for one copy, so copies can be compared on their own facts before
/// choosing Play, Download, Set or Retry.
fn source_details(
    src: &Source,
    probe: Option<&Probe>,
    height: i64,
    is_default: bool,
    playing_now: bool,
    episode: Option<(i64, i64)>,
    download: Option<&DownloadItem>,
) -> El {
    let mut facts: Vec<(&'static str, String)> = Vec::new();
    let file = src.file.as_deref().map(str::trim).filter(|f| !f.is_empty());
    if let Some(file) = file { facts.push(("File", file.to_string())); }
    let ql = quality_label(height);
    let mut picture: Vec<String> = Vec::new();
    let measured = probe.is_some_and(|p| p.width.is_some() || p.height.is_some());
    if let Some(p) = probe {
        if let (Some(w), Some(h)) = (p.width, p.height) { picture.push(format!("{w}×{h}")); }
        else if let Some(w) = p.width { picture.push(format!("{w} wide")); }
        else if let Some(h) = p.height { picture.push(format!("{h}p")); }
        if let Some(v) = p.video.as_deref().filter(|v| !v.is_empty()) { picture.push(codec_name(v)); }
        if let Some(hdr) = p.hdr.as_deref().filter(|h| !h.trim().is_empty()) { picture.push(hdr.to_string()); }
        if let Some(br) = p.bitrate.filter(|b| *b > 0.0) { picture.push(format!("{:.1} Mb/s", br / 1_000_000.0)); }
    }
    if picture.is_empty() {
        picture.extend(name_tech(file.unwrap_or("")).into_iter().map(String::from));
        let hay = format!("{} {}", src.file.as_deref().unwrap_or(""), src.version).to_ascii_lowercase();
        let hdr = if hay.contains("dolby vision") { Some("DV") } else if hay.contains("hdr10+") { Some("HDR10+") }
            else if hay.contains("hdr10") { Some("HDR10") } else if hay.contains("hdr") { Some("HDR") }
            else if hay.contains("hlg") { Some("HLG") } else { None };
        if let Some(hdr) = hdr { picture.push(hdr.into()); }
    }
    if ql != "—" {
        if measured && picture.first().is_some_and(|p| p.contains('×')) {
            picture[0] = format!("{} ({ql})", picture[0]);
        } else if !picture.iter().any(|p| p == &ql) {
            picture.insert(0, format!("{ql} (inferred)"));
        }
    }
    if !picture.is_empty() { facts.push(("Picture", picture.join(" · "))); }

    let mut audio: Vec<String> = Vec::new();
    if let Some(p) = probe {
        if let Some(a) = p.audio.as_deref().filter(|a| !a.is_empty()) { audio.push(audio_name(a)); }
        if let Some(c) = p.channels { audio.push(channel_name(c)); }
        if !p.languages.is_empty() {
            let mut langs: Vec<String> = p.languages.iter().map(|l| language_name(l)).collect();
            langs.dedup();
            audio.push(langs.join(" / "));
        }
    } else {
        let hay = format!("{} {}", src.file.as_deref().unwrap_or(""), src.version).to_ascii_lowercase();
        if hay.contains("atmos") { audio.push("Atmos".into()); }
        if hay.contains("truehd") { audio.push("TrueHD".into()); }
        else if hay.contains("dd+") || hay.contains("ddp") || hay.contains("eac3") { audio.push("DD+".into()); }
        else if hay.contains("dts") { audio.push("DTS".into()); }
        else if hay.contains("aac") { audio.push("AAC".into()); }
        else if hay.contains("ac3") { audio.push("DD".into()); }
        if hay.contains("7.1") { audio.push("7.1".into()); }
        else if hay.contains("5.1") || hay.contains("ddp5") || hay.contains("dd5") { audio.push("5.1".into()); }
    }
    if !audio.is_empty() { facts.push(("Audio", audio.join(" · "))); }

    if let Some(size) = source_size_text(src, probe) {
        let value = if size.starts_with('~') { format!("{size} (estimated from bitrate × duration)") } else { format!("{size} (reported by provider)") };
        facts.push(("Size", value));
    }
    if let Some(p) = probe.filter(|p| p.duration > 0.0) {
        let m = (p.duration / 60.0).round() as i64;
        if m > 0 { facts.push(("Length", if m >= 60 { format!("{}h {}m", m / 60, m % 60) } else { format!("{m}m") })); }
    }
    if let Some(why) = src.reason.as_deref().filter(|r| !r.trim().is_empty()) { facts.push(("Why", why.to_string())); }
    let container = src.container.as_deref().filter(|c| !c.trim().is_empty()).map(|c| c.to_uppercase())
        .or_else(|| file.and_then(|f| f.rsplit_once('.')).map(|(_, e)| e.to_uppercase()).filter(|e| e.len() <= 5));
    if let Some(c) = container { facts.push(("Container", c)); }

    let mut origin = match src.origin.as_str() {
        "server" => src.on.as_ref().map_or_else(|| "Your server".to_string(), |on| format!("Your file, on {}", if src.here { "this device" } else { on.as_str() })),
        "jellyfin" | "emby" | "silo" | "plex" => origin_label(&src.origin),
        "playlist" => "From your playlists".to_string(), "addon" => "Stremio add-on".to_string(), "torrent" => "Torrent".to_string(),
        other => other.to_string(),
    };
    if !src.from.trim().is_empty() && !(src.origin == "server" && src.from == "Your server") {
        origin.push_str(&format!(" · {}", src.from.trim()));
    }
    facts.push(("Source", origin));
    if let Some(n) = src.seeders { facts.push(("Health", format!("{} · {}", health(n, src.goes.as_deref()), sharing(n, src.leechers)))); }
    let checked = if probe.is_some_and(|p| p.metadata_origin.as_deref() == Some("provider")) { "Provider stream metadata" }
        else if measured || src.verified { "Verified by the server" } else { "Inferred from the source name" };
    facts.push(("Checked", checked.to_string()));

    let mut status: Vec<String> = Vec::new();
    if let Some((se, ep)) = episode { status.push(format!("S{se} E{ep}")); }
    if is_default { status.push("Default".into()); }
    if src.preferred { status.push("Preferred".into()); }
    if src.recommended && !is_default { status.push("Recommended".into()); }
    if playing_now { status.push("Playing".into()); }
    if src.pack { status.push("Season pack".into()); }
    if let Some(p) = src.position.as_ref() {
        if p.d > 0 && p.p as f64 / p.d as f64 > 0.95 { status.push("Watched".into()); }
        else if let Some(left) = time_left(p) { status.push(left); }
    }
    if let Some(d) = download { status.push(download_status_text(d)); }
    if !status.is_empty() { facts.push(("Status", status.join(" · "))); }

    col().key(format!("source-details-{}", src.key)).w_full().px(14.0).py(10.0).radius(12.0)
        .fill(white(0.045)).border(1.0, white(0.09)).gap(4.0)
        .children(facts.into_iter().map(|(key, value)| {
            row().w_full().gap(12.0).items_start()
                .child(el().w(88.0).shrink().child(label(key, 10.5, 650.0, white(0.48))))
                .child(label(value, 12.5, 500.0, c(0xE8E8E8)).grow(1.0).shrink().wrap().max_lines(3))
        }))
}

/// One of the player's episodes: its picture, name, and how far it was watched or what happens in it. `take_focus`: a panel
/// that opens with it lands on it.
fn episode_line(s: &State, card: &Card, ep: &Episode, current: bool, take_focus: bool, short: bool) -> El {
    let status = if watched(ep) {
        "Watched".to_string()
    } else if let Some(pos) = &ep.position {
        let pct = if pos.d > 0 {
            ((pos.p as f64 / pos.d as f64) * 100.0).round() as i64
        } else {
            0
        };
        if pct > 0 {
            format!("{pct}%")
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    let name = ep
        .name
        .clone()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| ep.label.clone());
    let sub = if !status.is_empty() {
        status
    } else {
        ep.overview.clone().unwrap_or_default()
    };
    let item = playing(card, ep);
    let ep_key = (ep.season, ep.episode);
    let mut row = row()
        .key(format!("ep-{}-{}", ep.season, ep.episode))
        .w_full()
        .px(if on_tv() { 7.0 } else { 8.0 })
        .py(if on_tv() { 5.0 } else if short { 4.0 } else { 6.0 })
        .gap(if on_tv() { 10.0 } else { 12.0 })
        .radius(if on_tv() { 10.0 } else { 12.0 })
        .items_center()
        .fill(white(if current { 0.12 } else { 0.0 }))
        .hover(white(0.06))
        .cursor(Cursor::Pointer)
        .focusable(true)
        .press_on_return()
        .help(format!("{} · {name}", ep.label))
        // The queue behind the chosen episode is built on the press, not captured per
        // row here: capturing it made every render O(n²) in Playing clones.
        // Inner ring: rows pack at a 2pt gap, narrower than the outside
        // ring's extent, so the ring stays inside the row box.
        .tv().tv_inner_ring()
        .on_press(move |s: &mut State| {
            let queue = s.player_title.as_ref().map_or_else(Vec::new, |page| {
                page.merged()
                    .into_iter()
                    .skip_while(|(e, _)| (e.season, e.episode) != ep_key)
                    .skip(1)
                    .map(|(e, _)| playing(&page.card, &e))
                    .collect()
            });
            s.switch_episode(item.clone(), queue);
        })
        .child(art(
            s,
            ep.still.as_deref(),
            "w300",
            el().w(if on_tv() { if short { 65.0 } else { 88.0 } } else if short { 76.0 } else { 104.0 })
                .h(if on_tv() { if short { 37.0 } else { 50.0 } } else if short { 43.0 } else { 59.0 })
                .radius(if on_tv() { 7.0 } else { 8.0 })
                .clip_rounded(if on_tv() { 7.0 } else { 8.0 })
                .fill(c(0x1B2635)),
        ))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(2.0)
                .child(
                    label(
                        name,
                        if on_tv() { tv_metrics::BODY } else { 14.0 },
                        600.0,
                        if current { Color::WHITE } else { c(0xEDEDED) },
                    )
                    .truncate(),
                )
                .child(label(sub, if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 500.0, c(0x8E8E8E)).truncate()),
        );
    if take_focus { row = row.autofocus(); }
    if current {
        row = row.child(
            el().h(if on_tv() { 17.0 } else { 20.0 })
                .px(if on_tv() { 7.0 } else { 8.0 })
                .radius(if on_tv() { 8.5 } else { 10.0 })
                .center()
                .fill(white(0.9))
                .child(label("Playing", if on_tv() { 8.5 } else { 10.0 }, 700.0, Color::BLACK)),
        );
    }
    row
}

/// Sources, as a desktop dialog: every copy of the film (or the episode), from your server, your playlists and
/// Prowlarr, as one list (the server's /api/sources). Each line says what it is (version, picture, codec, HDR,
/// sound, size, seeders) and where it's from, and has Play and Download. Filters across the top.
/// The player's episode selector: a compact popover over the picture. Season submenu chips on top
/// (defaulting to the playing episode's season), then that season's episodes with still previews.
/// Pressing one starts it from its own saved position, with everything after it queued behind it.
fn episode_sheet(s: &State, p: &Play, w: f32, h: f32) -> El {
    // Over a sideways phone the picture is ~360 pt tall: shrink the rows and size the list to what is left.
    let short = h < if on_tv() { tv_metrics::SHEET_SHORT_H } else { 560.0 };
    let heading = p
        .item
        .subtitle
        .clone()
        .unwrap_or_else(|| p.item.title.clone());
    let mut chips = row().w_full().px(20.0).pb(8.0).gap(8.0).flex_wrap();
    let mut body = col().w_full().px(12.0).pb(12.0).gap(2.0);
    match &s.player_title {
        None => {
            body = body.child(
                label("Finding episodes…", 14.0, 400.0, c(DIM))
                    .px(12.0)
                    .py(16.0),
            )
        }
        Some(page) => {
            let merged = page.merged_ref();
            let mut seasons: Vec<i64> = Vec::new();
            for (ep, _) in merged.iter() {
                if !seasons.contains(&ep.season) {
                    seasons.push(ep.season);
                }
            }
            let selected = s
                .player_episode_season
                .filter(|se| seasons.contains(se))
                .or_else(|| p.item.season.filter(|se| seasons.contains(se)))
                .or_else(|| seasons.first().copied());
            for season in &seasons {
                let season = *season;
                let name = if season == 0 {
                    "Specials".to_string()
                } else {
                    format!("Season {season}")
                };
                chips = chips.child(
                    chip(
                        format!("ep-season-{season}"),
                        &name,
                        selected == Some(season),
                    )
                    .tv()
                    .on_choose(move |s: &mut State| s.player_episode_season = Some(season)),
                );
            }
            let now = p.item.season.zip(p.item.episode);
            let list: Vec<Episode> = merged.iter().filter(|(ep, _)| Some(ep.season) == selected).map(|(ep, _)| ep.clone()).collect();
            if list.len() <= EPISODES_AT_ONCE {
                // Opening the sheet lands focus on the playing episode's row, else the first row.
                body = body.children(list.iter().enumerate().map(|(n, ep)| {
                    let current = now == Some((ep.season, ep.episode));
                    episode_line(s, &page.card, ep, current, current || n == 0, short)
                }));
            } else {
                // Of a long season only the rows near the screen are built (`episodes`); `take_player_title` goes to the playing one's.
                let (list, card) = (std::rc::Rc::new(list), page.card.clone());
                let keys = list.clone();
                body = body.child(col().key(format!("episode-rows-{}-{}", list[0].season, list.len())).w_full().gap(2.0).growth(GrowthSpec::default())
                    .virtual_fill(rune::VirtualFill::Eager)
                    .virtual_rows(list.len(), if on_tv() { if short { 47.0 } else { 60.0 } } else if short { 51.0 } else { 71.0 },
                        move |_: &State, n| Cow::Owned(format!("ep-{}-{}", keys[n].season, keys[n].episode)),
                        move |s: &State, n| episode_line(s, &card, &list[n], now == Some((list[n].season, list[n].episode)), false, short)));
            }
            if merged.is_empty() {
                body = body.child(
                    label("No episodes found.", 14.0, 400.0, c(DIM))
                        .px(12.0)
                        .py(16.0),
                );
            }
        }
    }
    let head = row()
        .w_full()
        .items_center()
        .gap(if on_tv() { 10.0 } else { 12.0 })
        .px(if on_tv() { 17.0 } else { 20.0 })
        .pt(if on_tv() { 14.0 } else { 16.0 })
        .pb(if on_tv() { 7.0 } else { 8.0 })
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(2.0)
                .child(label(heading, if on_tv() { if short { 13.5 } else { 15.5 } } else if short { 16.0 } else { 18.0 }, 700.0, Color::WHITE).truncate())
                .child(label("Episodes", if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 500.0, c(0xA8A8A8)).truncate()),
        )
        .child(
            // 44pt hit area around the 32pt visual circle.
            el().key("close-episodes")
                .size(if on_tv() { tv_metrics::SHEET_CLOSE } else { 44.0 }, if on_tv() { tv_metrics::SHEET_CLOSE } else { 44.0 })
                .radius(if on_tv() { 19.0 } else { 22.0 })
                .center()
                .label("Close Episodes")
                .help(shortcuts::hint("Close", shortcuts::Do::Close))
                .cursor(Cursor::Pointer)
                .tv().focus_fill(white(0.16))
                .focusable(true)
                .press_on_return()
                .on_press(State::dismiss_sources)
                .child(el().size(if on_tv() { 27.0 } else { 32.0 }, if on_tv() { 27.0 } else { 32.0 }).radius(if on_tv() { 14.0 } else { 16.0 }).center().fill(white(0.07)).hover_fill(white(0.16))
                    .child(icon(&icons::CLOSE, if on_tv() { 13.0 } else { 15.0 }).color(Color::WHITE))),
        );
    let mut panel_col = col()
        .key("episodes-sheet")
        .w(if on_tv() { ((w - 27.0).min(if short { 374.0 } else { 476.0 })).clamp(204.0, 476.0) } else { ((w - 32.0).min(if short { 440.0 } else { 560.0 })).clamp(240.0, 560.0) })
        .radius(if on_tv() { 14.0 } else { 16.0 })
        .child(head);
    if s.player_title.is_some() {
        panel_col = panel_col.child(chips);
    }
    let panel = sheet_glass(s, panel_col, 36.0, if on_tv() { 0.55 } else { 0.45 })
        .role("dialog")
        .label("Episodes")
        .modal(true, State::dismiss_sources)
        .directional_focus()
        .child(
            col()
                .key("episode-list")
                .w_full()
                .min_h(0.0)
                .max_h(if on_tv() { if short { (h - 196.0).max(111.0) } else { (h * 0.527 - 119.0).max(153.0) } } else if short { (h - 230.0).max(130.0) } else { (h * 0.62 - 140.0).max(180.0) })
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(12.0)
                .child(body),
        );
    // Docked to the bottom over a short/landscape-phone player (a sheet, not a floating
    // dialog); centred on desktop-sized windows as before.
    let centred = if short {
        col()
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .justify_end().items_center().pb(10.0 + nav_bar())
            .child(panel)
    } else {
        col()
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .center()
            .child(panel)
    };
    col()
        .key("episodes-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(black(0.35))
        .instant_entrances()
        .child(centred)
}

/// `left` is the content inset the panel centres within: the page start on a title page, 0 over
/// the fullscreen player (whose picture has no sidebar to sit beside).
fn sources_sheet(
    s: &State,
    card: &Card,
    page: &TitlePage,
    sheet: crate::SourcesSheet,
    w: f32,
    h: f32,
    left: f32,
    right: f32,
) -> El {
    let matches = |e: &&Episode| sheet.episode.is_none_or(|key| (e.season, e.episode) == key);
    // Over the sideways phone player the sheet is scaled down (it is a stopgap until the phone
    // source picker replaces this shared desktop sheet), and an upright phone gets the same
    // tighter spacing so its rows fit the screen instead of the rail beside it.
    let short = h < if on_tv() { tv_metrics::SHEET_SHORT_H } else { 560.0 } || compact();
    // A narrow desktop window (tall, but the panel itself only ~350-550pt wide) needs the
    // stacked source rows too; `short` alone misses it. Same width formula as the panel
    // below, estimated here where the rows are built.
    let panel_narrow = {
        let avail = w - left;
        let width = if on_tv() {
            if short { (avail - 27.0).clamp(238.0, 544.0) } else { (avail - 68.0).clamp((avail - 14.0).min(476.0), 833.0) }
        } else if short { (avail - 32.0).clamp(280.0, 640.0) } else { (avail - 80.0).clamp((avail - 16.0).min(560.0), 980.0) };
        width < if on_tv() { 476.0 } else { 560.0 }
    };
    let heading = if let Some((season, number)) = sheet.episode {
        page.own
            .iter()
            .chain(&page.episodes)
            .filter(matches)
            .find(|e| e.name.as_ref().is_some_and(|n| !n.trim().is_empty()))
            .map(episode_title)
            .unwrap_or_else(|| format!("S{season} E{number}"))
    } else if card.title.is_empty() {
        page.card.title.clone()
    } else {
        card.title.clone()
    };
    let list = s.sources.as_ref().map(|(_, l)| l);
    let all: &[Source] = list.map(|l| &l.sources[..]).unwrap_or(&[]);
    let count = |o: &str| all.iter().filter(|x| x.origin == o).count();
    let searching = list.is_some_and(|l| l.torrents == "not asked");
    let sub = [
        card.show.then(|| card.title.clone()),
        list.filter(|l| !(all.is_empty() && l.addons == "not asked")).map(|_| {
            // An add-on's copies of one version are one.
            let mut names: Vec<String> = all.iter().map(|x| Some(version_of(x)).filter(|v| !v.is_empty()).unwrap_or_else(|| x.key.clone())).collect();
            names.sort_unstable();
            names.dedup();
            plural_versions(names.len())
        }),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("  ·  ");

    let filters = [
        ("All", all.len(), "all"),
        ("Your server", count("server"), "server"),
        ("Jellyfin", count("jellyfin"), "jellyfin"),
        ("Emby", count("emby"), "emby"),
        ("Silo", count("silo"), "silo"),
        ("Plex", count("plex"), "plex"),
        ("Playlists", count("playlist"), "playlist"),
        ("Add-ons", count("addon"), "addon"),
        ("Torrents", count("torrent"), "torrent"),
    ];
    let asking = list.is_some_and(|l| l.addons == "not asked");
    const TORRENTS: usize = 8;
    // The filter row only earns its height when it offers a real choice: with a single origin
    // besides All there is nothing to filter between, so the sheet stays compact.
    let visible_filters: Vec<usize> = filters.iter().enumerate()
        .filter(|(i, (_, n, _))| *i == 0 || *n > 0 || (*i == TORRENTS && searching))
        .map(|(i, _)| i).collect();
    // Scrollable: five origin chips with counts exceed a phone-width panel (~400pt+).
    let mut chips = row().gap(6.0).items_center().scroll_x().pl(if short { 16.0 } else { 20.0 }).pr(if short { 16.0 } else { 20.0 }).pt(if on_tv() { TV_RING_ROW_PY } else { 0.0 }).pb(6.0);
    for &i in &visible_filters {
        let (name, n, _) = filters[i];
        let on = s.source_filter as usize == i;
        let show_counts = !(i == TORRENTS && searching);
        let mut chip = el().key(format!("src-filter-{i}")).h(if on_tv() { tv_metrics::SHEET_CHIP_H } else if compact() { TOUCH } else { 28.0 }).px(if on_tv() { 14.0 } else { 12.0 }).radius(if on_tv() { 19.0 } else if compact() { TOUCH / 2.0 } else { 14.0 }).center().cursor(Cursor::Pointer)
            .fill(if on { Color::WHITE } else { white(0.1) }).hover_fill(if on { Color::WHITE } else { white(0.18) })
            .tv().focus_fill(if on { black(0.10) } else { white(0.16) })
            .on_choose(move |s: &mut State| s.source_filter = i as u8);
        if show_counts {
            chip = chip.child(row().gap(5.0).items_center()
                .child(label(name, if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 600.0, if on { Color::BLACK } else { Color::WHITE }))
                .child(label(n.to_string(), if on_tv() { 9.0 } else { 10.5 }, 600.0, if on { black(0.55) } else { white(0.55) })));
        } else {
            chip = chip.child(label("Torrents · searching…", if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 600.0, if on { Color::BLACK } else { Color::WHITE }));
        }
        chips = chips.child(chip);
    }

    let mut body = col().w_full().px(if short { 10.0 } else if on_tv() { 12.0 } else { 14.0 }).pb(if short { 10.0 } else if on_tv() { 10.0 } else { 12.0 }).gap(2.0);
    match list {
        None => {
            body = body.child(
                label("Finding every copy…", 14.0, 400.0, c(DIM))
                    .px(12.0)
                    .py(16.0),
            )
        }
        Some(l) => {
            // Each in-flight copy's progress rides on its own source row below; this compact line
            // remains only for a copy no shown source can be matched to (an older core without
            // source keys, say), so its state is never silently dropped.
            for sv in &l.saving {
                if all.iter().any(|src| download_matches(sv, src, card, sheet.episode)) { continue; }
                let what = format!("{} · {}", sv.label, download_status_text(sv));
                body = body.child(
                    col()
                        .key(format!("saving-{}", sv.id))
                        .w_full()
                        .px(12.0)
                        .py(8.0)
                        .radius(12.0)
                        .fill(white(0.06))
                        .child(label(what, 12.5, 500.0, if sv.state == "failed" { c(0xFF9A8A) } else { c(0xE8E8E8) }).wrap().max_lines(2)),
                );
            }
            let want = filters[s.source_filter as usize % filters.len()].2;
            let shown: Vec<&Source> = all
                .iter()
                .filter(|x| want == "all" || x.origin == want)
                .collect();
            // What Play uses by default, and what is playing now. An explicitly set (preferred)
            // source wins outright; otherwise the title page's continuation/recommended play, or
            // the merged episode's own key — the same copies playback itself would pick, never
            // core's older `recommended` flag except as the last fallback.
            let playing_key: Option<String> = s.play.as_ref().map(|p| p.copy.clone().unwrap_or_else(|| p.item.media_key.clone()));
            let mut default_key: Option<String> = all.iter().find(|x| x.preferred).map(|x| x.key.clone());
            if default_key.is_none() {
                if let Some((se, ep)) = sheet.episode {
                    let cont = page.continuation.as_ref().filter(|w| w.season == Some(se) && w.episode == Some(ep))
                        .and_then(|w| w.play.as_ref()).map(|p| p.media_key.clone());
                    let rec = page.recommended.as_ref().filter(|w| w.season == Some(se) && w.episode == Some(ep))
                        .and_then(|w| w.play.as_ref()).map(|p| p.media_key.clone());
                    let merged = page.merged_ref().iter().find(|(e, _)| e.season == se && e.episode == ep)
                        .map(|(e, _)| e.media_key.clone());
                    default_key = cont.or(rec).or(merged);
                } else {
                    default_key = page.continuation.as_ref().and_then(|w| w.play.as_ref()).map(|p| p.media_key.clone())
                        .or_else(|| page.recommended.as_ref().and_then(|w| w.play.as_ref()).map(|p| p.media_key.clone()));
                }
            }
            if default_key.is_none() {
                default_key = all.iter().find(|x| x.recommended).map(|x| x.key.clone());
            }
            // The anchor copy leads: the playing one where this sheet is the player's (its page
            // is empty there, so the playing key is all there is), else the default. Its origin
            // group comes first with it at that group's head; every other group keeps the order
            // core sent. A filter that hides the anchor keeps the plain order.
            let anchor_key: Option<String> = playing_key.clone().filter(|k| shown.iter().any(|x| &x.key == k))
                .or_else(|| default_key.clone().filter(|k| shown.iter().any(|x| &x.key == k)));
            let mut ordered: Vec<&Source> = shown.clone();
            if let Some(anchor) = &anchor_key {
                if let Some(anchor_src) = shown.iter().find(|x| x.key == *anchor).copied() {
                    let mut reordered: Vec<&Source> = vec![anchor_src];
                    reordered.extend(shown.iter().filter(|x| x.origin == anchor_src.origin && x.key != anchor_src.key).copied());
                    reordered.extend(shown.iter().filter(|x| x.origin != anchor_src.origin).copied());
                    ordered = reordered;
                }
            }
            // While the provider refuses, what doesn't need its stream comes first.
            if s.player_sources {
                if let Some(p) = s.play.as_ref().filter(|p| p.waits.as_ref().is_some_and(|w| !w.same_playlist_may_work())) {
                    let playlist = |key: &str| key.split('|').nth(1).filter(|_| key.starts_with("movie|") || key.starts_with("ep|")).map(str::to_owned);
                    let taken = playlist(&p.item.media_key);
                    if taken.is_some() { ordered.sort_by_key(|x| playlist(&x.key) == taken); }
                }
            }
            if shown.is_empty() && !(asking && want == "all") {
                body = body.child(
                    label(
                        if searching && want == "torrent" {
                            "Searching Prowlarr…"
                        } else {
                            "Nothing here."
                        },
                        14.0,
                        400.0,
                        c(DIM),
                    )
                    .px(12.0)
                    .py(16.0),
                );
            }
            // With one playlist/provider all copies share the same from-name; repeating it on every
            // row is noise, so only show it on the compact row when copies come from different places
            // (the expanded file review always names its source).
            let mut from_names: Vec<&str> = all.iter().filter(|x| x.origin != "torrent" && !x.from.trim().is_empty())
                .map(|x| x.from.as_str()).collect();
            from_names.sort_unstable(); from_names.dedup();
            let show_from = from_names.len() > 1;
            let mut last = "";
            // An add-on has many files of one version. The first stands for them, with the others a press away.
            let mut versions: Vec<(String, Vec<&Source>)> = Vec::new();
            for src in ordered.iter().copied() {
                let name = version_of(src);
                match versions.iter_mut().find(|v| !name.is_empty() && v.0 == name) { Some(v) => v.1.push(src), None => versions.push((name, vec![src])) }
            }
            let rows: Vec<(&Source, Option<(String, usize, bool)>)> = versions.into_iter().flat_map(|(name, copies)| {
                let (open, more) = (s.source_copies.as_deref() == Some(name.as_str()), copies.len() - 1);
                // One being saved, set or watched is never out of sight.
                let kept = |src: &Source| open || src.preferred || playing_key.as_deref() == Some(src.key.as_str()) || source_download(s, &l.saving, src, card, sheet.episode).is_some();
                let shown: Vec<&Source> = copies.into_iter().enumerate().filter(|(n, src)| *n == 0 || kept(*src)).map(|x| x.1).collect();
                let last = shown.len() - 1;
                shown.into_iter().enumerate().map(move |(n, src)| (src, (more > 0 && n == last).then(|| (name.clone(), more, open)))).collect::<Vec<_>>()
            }).collect();
            for (src, more) in &rows {
                if src.origin != last && want == "all" {
                    last = &src.origin;
                    let group = match last {
                        "server" => "On your server".to_string(),
                        "jellyfin" | "emby" | "silo" | "plex" => format!("On {}", origin_label(last)),
                        "playlist" => "From your playlists".to_string(),
                        "addon" => "From your add-ons".to_string(),
                        _ => "Torrents · through your server".to_string(),
                    };
                    body = body.child(
                        label(group.to_uppercase(), 11.0, 700.0, c(0x8E8E8E))
                            .px(12.0)
                            .pt(10.0)
                            .pb(2.0),
                    );
                }
                let download = source_download(s, &l.saving, src, card, sheet.episode);
                let is_default = default_key.as_deref() == Some(src.key.as_str());
                body = body.child(source_line(s, card, src, is_default, sheet.episode, short, download.as_ref(), show_from, panel_narrow));
                if let Some((name, n, open)) = more {
                    let to = name.clone();
                    let words = if *open { "Show fewer".to_string() } else if *n == 1 { "1 more copy like this".into() } else { format!("{n} more copies like this") };
                    body = body.child(row().pl(if short || panel_narrow { 10.0 } else { 84.0 }).child(row().key(format!("copies-{name}")).h(if on_tv() { tv_metrics::SHEET_CHIP_H } else if compact() { TOUCH } else { 30.0 }).px(12.0).radius(if compact() { TOUCH / 2.0 } else { 15.0 }).items_center()
                        .cursor(Cursor::Pointer).fill(white(0.06)).hover_fill(white(0.14)).focusable(true).press_on_return().tv()
                        .on_press(move |s: &mut State| s.source_copies = if s.source_copies.as_deref() == Some(to.as_str()) { None } else { Some(to.clone()) })
                        .child(label(words, if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 600.0, c(0xDADADA)))));
                }
            }
            if want == "all" {
                let names = |l: &[String]| l.join(" and ");
                let said = if asking { Some("Asking your add-ons…".to_string()) }
                    else if !l.silent_addons.is_empty() { Some(format!("{} didn’t answer", names(&l.silent_addons))) }
                    else if !l.torrent_addons.is_empty() { Some(format!("{} only has torrents for this. They play on your computer, or through a home server.", names(&l.torrent_addons))) }
                    else { None };
                if let Some(said) = said {
                    body = body.child(label(said, 12.0, 500.0, c(0x9A9A9A)).wrap().px(12.0).pt(12.0));
                }
            }
            if searching && want == "all" {
                body = body.child(
                    label("Searching Prowlarr for torrents…", 12.0, 500.0, c(0x7A7A7A))
                        .px(12.0)
                        .pt(12.0),
                );
            }
        }
    }
    let mut head = col()
        .w_full()
        .child(
            row()
                .w_full()
                .items_center()
                .gap(10.0)
                .px(if short { 16.0 } else if on_tv() { 17.0 } else { 20.0 })
                .pt(if short { 10.0 } else if on_tv() { 12.0 } else { 14.0 })
                .pb(6.0)
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .gap(2.0)
                        .child(label(heading, if short { 15.0 } else if on_tv() { 14.5 } else { 17.0 }, 700.0, Color::WHITE).truncate())
                        .child(label(sub, if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 500.0, c(0xA8A8A8)).truncate()),
                )
                .child(
                    // As a subscreen of the show overview, this button goes back to it (dismissing
                    // the sheet reveals the overview again); opened directly, it just closes.
                    if s.show_sources_open && !s.player_sources {
                        el().key("sources-back")
                            .size(if on_tv() { tv_metrics::SHEET_CLOSE } else if compact() { 44.0 } else { 30.0 }, if on_tv() { tv_metrics::SHEET_CLOSE } else if compact() { 44.0 } else { 30.0 })
                            .radius(if on_tv() { 19.0 } else { 15.0 })
                            .center()
                            .fill(white(0.07))
                            .hover_fill(white(0.16))
                            .label("Back to show sources")
                            .help(shortcuts::hint("Back to show sources", shortcuts::Do::Close))
                            .cursor(Cursor::Pointer)
                            .tv().focus_fill(white(0.16))
                            .focusable(true)
                            .press_on_return()
                            .on_press(State::dismiss_sources)
                            .child(icon(&icons::CHEVRON_LEFT, if on_tv() { 14.5 } else { 17.0 }).color(Color::WHITE))
                    } else {
                        el().key("close-sources")
                            .size(if on_tv() { tv_metrics::SHEET_CLOSE } else if compact() { 44.0 } else { 30.0 }, if on_tv() { tv_metrics::SHEET_CLOSE } else if compact() { 44.0 } else { 30.0 })
                            .radius(if on_tv() { 19.0 } else { 15.0 })
                            .center()
                            .fill(white(0.07))
                            .hover_fill(white(0.16))
                            .label("Close Sources")
                            .help(shortcuts::hint("Close", shortcuts::Do::Close))
                            .cursor(Cursor::Pointer)
                            .tv().focus_fill(white(0.16))
                            .focusable(true)
                            .press_on_return()
                            .on_press(State::dismiss_sources)
                            .child(icon(&icons::CLOSE, if on_tv() { 13.0 } else { 15.0 }).color(Color::WHITE))
                    },
                ),
        );
    if visible_filters.len() > 2 {
        head = head.child(chips);
    }
    // The one on may be the wrong film, or have bad sound: nothing but the viewer can tell.
    if s.player_sources && s.play.as_ref().is_some_and(|p| p.from_addon()) {
        head = head.child(row().px(if short { 16.0 } else { 20.0 }).pb(8.0).child(row().key("another-copy").h(if on_tv() { tv_metrics::SHEET_CHIP_H } else if compact() { TOUCH } else { 34.0 }).px(14.0).gap(7.0).radius(if compact() { TOUCH / 2.0 } else { 17.0 }).items_center()
            .cursor(Cursor::Pointer).fill(white(0.12)).hover_fill(white(0.2)).focusable(true).press_on_return().tv().help("Something wrong with this one? Plays the next best, from here")
            .on_press(|s: &mut State| s.another_copy("user"))
            .child(icon(&icons::RETRY, 15.0).color(Color::WHITE)).child(label("Try another copy", if on_tv() { tv_metrics::CAPTION } else { 13.0 }, 600.0, Color::WHITE))));
    }
    if let Some(to) = downloads::goes_to(s, "sources") { head = head.child(row().w_full().px(if short { 16.0 } else { 20.0 }).pb(8.0).child(to)); }
    if let Some(note) = &s.source_note {
        head = head.child(
            label(note.clone(), 12.0, 500.0, c(0xCFCFCF))
                .px(if short { 16.0 } else { 20.0 })
                .pb(6.0),
        );
    }

    // As wide as it reads well, down to the screen's width less a margin on a phone.
    let avail = w - left;
    let width = if on_tv() {
        if short { (avail - 27.0).clamp(238.0, 544.0) } else { (avail - 68.0).clamp((avail - 14.0).min(476.0), 833.0) }
    } else if short {
        (avail - 32.0).clamp(280.0, 640.0)
    } else {
        (avail - 80.0).clamp((avail - 16.0).min(560.0), 980.0)
    };
    let mut panel = sheet_glass(s, col().key("sources-sheet").w(width).radius(if on_tv() { 17.0 } else { 20.0 }), 36.0, if on_tv() { 0.55 } else { 0.45 })
        .role("dialog")
        .label("Sources")
        .modal(true, State::dismiss_sources)
        .directional_focus();
    // On a phone this is a bottom sheet (grab handle, docked 12pt off the bottom, scrim
    // above it); everywhere else it stays the centred dialog it has always been.
    if compact() {
        panel = panel.child(row().w_full().center().pt(8.0)
            .child(el().w(36.0).h(4.0).radius(2.0).fill(white(0.3))));
    }
    let panel = panel
        .child(head)
        .child(
            col()
                .key("source-list")
                .w_full()
                .min_h(0.0)
                .max_h(if on_tv() { if short { (h * 0.561 - 54.0).max(128.0) } else { (h * 0.714 - 93.5).max(170.0) } } else if short { (h * 0.66 - 64.0).max(150.0) } else { (h * 0.84 - 110.0).max(200.0) })
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(12.0)
                .child(body),
        );
    let centred = if compact() {
        col()
            .pin(Some(left), Some(0.0), Some(right), Some(0.0))
            .justify_end().items_center().pb(12.0 + nav_bar())
            .child(panel)
    } else {
        col()
            .pin(Some(left), Some(0.0), Some(right), Some(0.0))
            .center()
            .child(panel)
    };
    col()
        .key("sources-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(black(0.35))
        .instant_entrances()
        .child(centred)
}

/// The show-wide Sources overview (the per-episode `sources_sheet` is its subscreen): copies grouped
/// for the whole show first, then every episode with its best copy and download state. Picking an
/// episode opens that sheet on top; `browse` renders this only while the sheet is closed, so
/// dismissing the sheet (its Back button) returns here. `left` is the content inset the panel
/// centres within, as in `sources_sheet`.
fn show_sources_dialog(s: &State, open: &crate::Open, w: f32, h: f32, left: f32) -> El {
    let card = &open.card;
    let short = h < if on_tv() { tv_metrics::SHEET_SHORT_H } else { 560.0 } || compact();
    let heading = if card.title.is_empty() {
        open.page.as_ref().map(|p| p.card.title.clone()).unwrap_or_default()
    } else {
        card.title.clone()
    };
    let data = s.show_sources.as_ref();
    // One dialog, two modes: the episode/source viewer, and (while the season picker is open)
    // the Download mode rendered into this same panel by `season_download_parts`.
    let download_mode = s.show_season_download_open;
    let season_data = if download_mode { s.show_season_sources.as_ref() } else { None };
    // Quick-download feedback, in a reserved slim line under the subtitle (no layout jump).
    let quick_note = s.show_quick_note.as_ref().map_or_else(String::new, |n| n.text.clone());
    let quick_note_color = s.show_quick_note.as_ref().map_or(c(0xA8A8A8), |n| downloads::tone_color(n.tone));
    let plural = |n: usize, one: &str, many: &str| format!("{} {}", n, if n == 1 { one } else { many });
    let sub = if download_mode {
        match season_data {
            None => "Finding sources…".to_string(),
            Some(d) => format!("Download {} · pick a source, then episodes", season_name(d.season)),
        }
    } else {
        match data {
            None => "Finding every copy…".to_string(),
            Some(data) => {
                let episodes: usize = data.seasons.iter().map(|season| season.episodes.len()).sum();
                format!("Show sources · {} · {}", plural(data.seasons.len(), "season", "seasons"), plural(episodes, "episode", "episodes"))
            }
        }
    };

    let mut body = col().w_full().px(if short { 10.0 } else if on_tv() { 12.0 } else { 14.0 }).pb(if short { 10.0 } else if on_tv() { 10.0 } else { 12.0 }).gap(2.0);
    let mut download_footer: Option<El> = None;
    let mut download_note: Option<El> = None;
    if download_mode {
        let (b, f, n) = season_download_parts(s, open, h);
        body = b;
        download_footer = Some(f);
        download_note = n;
    } else {
    match data {
        None => {
            body = body.child(label("Finding every copy…", 14.0, 400.0, c(DIM)).px(12.0).py(16.0));
        }
        Some(data) => {
            // Every copy that covers the whole show, as one compact horizontal shelf: with a dozen-plus
            // copies the old stacked cards pushed Episodes below the fold, so each copy is a fixed
            // 54pt-tall card in a sideways-scrolling row (the carousel pattern) and the whole section
            // takes ~90pt however many copies core reports. Truncated lines stay readable in full
            // through each card's help text.
            body = body.child(label("SOURCES FOR THE WHOLE SHOW", 11.0, 700.0, c(0x8E8E8E)).px(2.0).pt(10.0).pb(6.0));
            if data.sources.is_empty() {
                body = body.child(label("No show-wide sources found.", 13.0, 400.0, c(DIM)).px(2.0).py(6.0));
            } else {
                let mut shelf = row().w_full().scroll_x().scroll_x_wheel(crate::components::wheel_turns_rows()).scroll_mouse_drag(true).gap(8.0).px(if on_tv() { TV_RING_ROW_PY } else { 2.0 }).pt(if on_tv() { TV_RING_ROW_PY } else { 0.0 }).pb(if on_tv() { TV_RING_ROW_PY } else { 2.0 });
                for g in &data.sources {
                    let origin = origin_label(&g.origin);
                    let mut details: Vec<String> = vec![origin.clone()];
                    if !g.from.trim().is_empty() && g.from != origin { details.push(g.from.clone()); }
                    details.push(plural(g.episodes, "episode", "episodes"));
                    if !g.seasons.is_empty() {
                        let seasons = if g.seasons.len() > 1 && g.seasons.windows(2).all(|pair| pair[1] == pair[0] + 1) {
                            format!("Seasons {}–{}", g.seasons[0], g.seasons[g.seasons.len() - 1])
                        } else if g.seasons.len() == 1 {
                            format!("Season {}", g.seasons[0])
                        } else {
                            format!("Seasons {}", g.seasons.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", "))
                        };
                        details.push(seasons);
                    }
                    let version = if g.version.trim().is_empty() { origin.clone() } else { g.version.clone() };
                    let detail_text = details.join(" · ");
                    // Focusable (no press action) so a remote/keyboard can tab along the shelf and
                    // scroll it sideways to reach copies past the fold, as with the carousels.
                    let mut group = row().w(if short { 210.0 } else { 240.0 }).h(54.0).px(10.0).radius(12.0).fill(white(0.06)).items_center().gap(8.0)
                        .cursor(Cursor::Pointer).hover_fill(white(0.12))
                        .no_focus_ring().focus_fill(white(0.16)).focusable(true).press_on_return().tv()
                        .help(format!("{version} · {detail_text} · Open season downloads"))
                        .on_press(|s: &mut State, tx: &mut Tx| {
                            let season = s.show_sources_season;
                            s.open_season_download(season);
                            tx.focus_when_shown("close-season-download", true);
                        });
                    if g.resolution > 0 {
                        group = group.child(quality_wordmark(&quality_label(g.resolution), 10.0));
                    }
                    group = group.child(
                        col().grow(1.0).shrink().min_w(0.0).gap(1.0)
                            .child(label(version, 13.0, 600.0, Color::WHITE).truncate())
                            .child(label(detail_text, 11.5, 400.0, c(0xA8A8A8)).truncate()),
                    );
                    shelf = shelf.child(group);
                }
                body = body.child(shelf);
            }

            // Episodes, by season: the chips stay beside the list they filter.
            body = body.child(label("EPISODES", 11.0, 700.0, c(0x8E8E8E)).px(2.0).pt(12.0).pb(6.0));
            let selected = data.seasons.iter().find(|season| season.season == s.show_sources_season)
                .or_else(|| data.seasons.first());
            if !data.seasons.is_empty() {
                let mut chips = row().w_full().gap(6.0).items_center().flex_wrap().px(2.0).pb(8.0);
                for season in &data.seasons {
                    let on = selected.is_some_and(|sel| sel.season == season.season);
                    let n = season.season;
                    let count = season.episodes.len();
                    let mut chip_el = el().key(format!("show-src-season-{n}")).h(if on_tv() { tv_metrics::SHEET_CHIP_H } else if compact() { TOUCH } else { 28.0 }).px(if on_tv() { 14.0 } else { 12.0 }).radius(if on_tv() { 19.0 } else if compact() { TOUCH / 2.0 } else { 14.0 }).center().cursor(Cursor::Pointer)
                        .fill(if on { Color::WHITE } else { white(0.1) }).hover_fill(if on { Color::WHITE } else { white(0.18) })
                        .no_focus_ring().focus_fill(white(0.16)).focusable(true).press_on_return().tv().focus_fill(if on { black(0.10) } else { white(0.16) })
                        .on_choose(move |s: &mut State| s.show_sources_season = n)
                        .child(row().gap(5.0).items_center()
                            .child(label(season_name(n), 12.0, 600.0, if on { Color::BLACK } else { Color::WHITE }))
                            .child(label(count.to_string(), 10.5, 600.0, if on { black(0.55) } else { white(0.55) })));
                    // Opening the overview lands focus on the selected season's chip.
                    if on { chip_el = chip_el.autofocus(); }
                    chips = chips.child(chip_el);
                }
                // Batch-download entry for the selected season, pushed to the row's right.
                if let Some(sel) = selected {
                    let n = sel.season;
                    chips = chips.child(el().grow(1.0)).child(
                        row().key("show-src-download-season").h(if on_tv() { tv_metrics::SHEET_CHIP_H } else if compact() { TOUCH } else { 28.0 }).px(if on_tv() { 14.0 } else { 12.0 }).gap(6.0).radius(if on_tv() { 19.0 } else if compact() { TOUCH / 2.0 } else { 14.0 }).items_center().cursor(Cursor::Pointer)
                            .fill(white(0.1)).hover_fill(white(0.18)).border(1.0, white(0.18))
                            .no_focus_ring().focus_fill(white(0.16)).focusable(true).press_on_return().tv()
                            .help("Download this season")
                            .on_press(move |s: &mut State, tx: &mut Tx| {
                                s.open_season_download(n);
                                tx.focus_when_shown("close-season-download", true);
                            })
                            .child(icon(&icons::DOWNLOAD, 15.0).color(Color::WHITE))
                            .child(label("Download season", 12.5, 600.0, Color::WHITE)),
                    );
                }
                body = body.child(chips);
            }
            if let Some(season) = selected {
                let total = season.episodes.len();
                let seen = season.episodes.iter().filter(|ep| ep.watched || pos_watched(&ep.position)).count();
                let summary = if total > 0 && seen == total {
                    format!("{} · Watched", season_name(season.season))
                } else {
                    format!("{} · {} of {} watched", season_name(season.season), seen, total)
                };
                body = body.child(label(summary, 12.0, 500.0, c(0x9A9A9A)).px(2.0).pb(4.0));
            }
            match selected {
                Some(season) if !season.episodes.is_empty() => {
                    let (thumb_w, thumb_h) = if short { (72.0, 40.0) } else { (96.0, 54.0) };
                    let up_next = up_next_index(&season.episodes, |ep| &ep.position, |ep| ep.watched || pos_watched(&ep.position));
                    let mut list = col().w_full().gap(2.0);
                    for (at, ep) in season.episodes.iter().enumerate() {
                        let (se, number) = (ep.season, ep.episode);
                        let mut thumb = art(s, ep.still.as_deref(), "w300", el().w(thumb_w).h(thumb_h).radius(6.0).clip_rounded(6.0).fill(c(0x1F2A3A)));
                        if ep.still.is_none() {
                            thumb = thumb.center().child(label(format!("E{number}"), 13.0, 500.0, c(0x9E9E9E)));
                        }
                        // Watched state on the still, as in the title page's Episodes list: a check
                        // badge for a finished episode, a progress bar along the foot otherwise.
                        // Core's `watched` flag and a finished position both count as watched.
                        let watched_ep = ep.watched || pos_watched(&ep.position);
                        let progress = if watched_ep { None } else { pos_progress(&ep.position) };
                        if let Some(frac) = progress {
                            thumb = thumb.child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(3.0).fill(white(0.3))
                                .child(el().h_full().w(thumb_w * frac).fill(Color::WHITE)));
                        }
                        if watched_ep {
                            thumb = thumb.child(el().pin(None, Some(4.0), Some(4.0), None).size(18.0, 18.0).radius(9.0).fill(black(0.45)).center()
                                .child(icon(&icons::CHECK, 14.0).color(Color::WHITE)));
                        }
                        // This episode's copy on the server, if any: anything still in flight (or
                        // failed) outranks a finished one. Shown as thumbnail badges (downloaded /
                        // downloading, top-left as in the title Episodes list); the failed/active
                        // detail lives on the quick-download button's help in the action row.
                        let download = card.tmdb.and_then(|tmdb| {
                            s.downloads.iter()
                                .filter(|d| d.tmdb == Some(tmdb) && d.season == Some(se as i32) && d.episode == Some(number as i32))
                                .min_by_key(|d| match d.state.as_str() { "running" => 0, "failed" => 1, "queued" => 2, "done" => 3, _ => 4 })
                        });
                        if download.is_some_and(|d| d.state == "done") {
                            thumb = thumb.child(el().pin(Some(4.0), Some(4.0), None, None).size(18.0, 18.0).radius(9.0).fill(Color::WHITE).center()
                                .child(icon(&icons::DOWNLOAD, 12.0).color(Color::BLACK)));
                        } else if download.is_some_and(|d| d.state == "running" || d.state == "queued") {
                            thumb = thumb.child(frost(el().pin(Some(4.0), Some(4.0), None, None).size(18.0, 18.0).radius(9.0).center())
                                .child(icon(&icons::DOWNLOAD, 12.0).color(Color::WHITE)));
                        }
                        let title = match ep.name.as_deref().filter(|n| !n.trim().is_empty()) {
                            Some(name) => format!("{number}. {name}"),
                            None => format!("Episode {number}"),
                        };
                        let mut title_row = row().gap(6.0).items_center()
                            .child(label(title, 14.0, 600.0, Color::WHITE).truncate().shrink().min_w(0.0));
                        if !watched_ep && up_next == Some(at) {
                            title_row = title_row.child(
                                el().h(18.0).px(6.0).radius(9.0).center().shrink().fill(white(0.14))
                                    .child(label("Up next", 10.5, 600.0, Color::WHITE).truncate()),
                            );
                        }
                        let mut text = col().grow(1.0).shrink().min_w(0.0).gap(1.0)
                            .child(title_row);
                        if let Some(overview) = ep.overview.as_deref().filter(|o| !o.trim().is_empty()) {
                            text = text.child(label(overview, 12.0, 400.0, c(0xA8A8A8)).wrap().max_lines(2));
                        }
                        // Right-hand actions in ONE row (quick download, then Sources): no vertical
                        // stack. Quality/origins/watched/download detail lives on the thumbnail
                        // badges and in the buttons' help, not as stacked text lines.
                        let mut actions = row().shrink().gap(8.0).items_center();
                        let dl_state = download.map(|d| d.state.as_str());
                        if dl_state != Some("done") {
                            if let Some(def) = ep.default.as_ref().filter(|d| !d.key.is_empty()) {
                                let mut help_parts: Vec<String> = vec!["Quick download".to_string()];
                                if !def.version.trim().is_empty() { help_parts.push(def.version.clone()); }
                                if def.resolution > 0 { help_parts.push(quality_label(def.resolution)); }
                                if !def.from.trim().is_empty() { help_parts.push(def.from.clone()); }
                                help_parts.push(if def.size > 0 {
                                    format!("{}{}", if def.estimated { "~" } else { "" }, bytes_text(def.size as f64))
                                } else {
                                    "size unknown".to_string()
                                });
                                let quick_help = help_parts.join(" · ");
                                match dl_state {
                                    Some("failed") => {
                                        let full = download.map(download_status_text).unwrap_or_default();
                                        actions = actions.child(
                                            row().key(format!("show-src-quick-{se}-{number}")).h(if on_tv() { tv_metrics::SHEET_CHIP_H } else if compact() { TOUCH } else { 36.0 }).px(12.0).gap(6.0).radius(if on_tv() { 19.0 } else if compact() { TOUCH / 2.0 } else { 18.0 }).items_center().cursor(Cursor::Pointer)
                                                .fill(white(0.08)).hover_fill(white(0.16)).border(1.0, c(0xFF9A8A).alpha(0.6))
                                                .no_focus_ring().focus_fill(white(0.16)).focusable(true).press_on_return().tv()
                                                .help(format!("{quick_help} · {full}"))
                                                .on_act(move |s: &mut State| s.quick_download_episode(se, number))
                                                .child(icon(&icons::RETRY, 15.0).color(c(0xFF9A8A)))
                                                .child(label("Retry", 12.5, 600.0, c(0xFF9A8A))),
                                        );
                                    }
                                    Some("running") | Some("queued") => {
                                        let (full, state_label) = match download {
                                            Some(d) => (download_status_text(d), if d.state == "running" && d.size > 0.0 {
                                                format!("{:.0}%", download_frac(d) * 100.0)
                                            } else if d.state == "queued" {
                                                "Queued".to_string()
                                            } else {
                                                "Downloading".to_string()
                                            }),
                                            None => (String::new(), String::new()),
                                        };
                                        actions = actions.child(
                                            row().key(format!("show-src-quick-{se}-{number}")).h(if on_tv() { tv_metrics::SHEET_CHIP_H } else if compact() { TOUCH } else { 36.0 }).px(12.0).gap(6.0).radius(if on_tv() { 19.0 } else if compact() { TOUCH / 2.0 } else { 18.0 }).items_center()
                                                .fill(white(0.06)).border(1.0, white(0.12))
                                                .help(full)
                                                .child(icon(&icons::DOWNLOAD, 15.0).color(white(0.45)))
                                                .child(label(state_label, 12.5, 600.0, white(0.5))),
                                        );
                                    }
                                    _ => {
                                        actions = actions.child(
                                            el().key(format!("show-src-quick-{se}-{number}")).size(if on_tv() { tv_metrics::SHEET_CHIP_H } else if compact() { TOUCH } else { 36.0 }, if on_tv() { tv_metrics::SHEET_CHIP_H } else if compact() { TOUCH } else { 36.0 }).radius(if on_tv() { 19.0 } else if compact() { TOUCH / 2.0 } else { 18.0 }).center().cursor(Cursor::Pointer)
                                                .fill(white(0.10)).hover_fill(white(0.18)).border(1.0, white(0.18))
                                                .no_focus_ring().focus_fill(white(0.16)).focusable(true).press_on_return().tv()
                                                .help(quick_help)
                                                .on_act(move |s: &mut State| s.quick_download_episode(se, number))
                                                .child(icon(&icons::DOWNLOAD, 16.0).color(Color::WHITE)),
                                        );
                                    }
                                }
                            }
                        }
                        let mut pill_help = format!("Sources · {}", ep.sources);
                        if ep.best_resolution > 0 { pill_help.push_str(&format!(" · best {}", quality_label(ep.best_resolution))); }
                        let mut origins: Vec<String> = Vec::new();
                        if ep.origins.server > 0 { origins.push(format!("Server {}", ep.origins.server)); }
                        if ep.origins.jellyfin > 0 { origins.push(format!("Jellyfin {}", ep.origins.jellyfin)); }
                        if ep.origins.emby > 0 { origins.push(format!("Emby {}", ep.origins.emby)); }
                        if ep.origins.silo > 0 { origins.push(format!("Silo {}", ep.origins.silo)); }
                        if ep.origins.plex > 0 { origins.push(format!("Plex {}", ep.origins.plex)); }
                        if ep.origins.playlist > 0 { origins.push(format!("Playlists {}", ep.origins.playlist)); }
                        if !origins.is_empty() { pill_help.push_str(&format!(" · {}", origins.join(" · "))); }
                        actions = actions.child(
                            row().key(format!("show-src-open-{se}-{number}")).h(if on_tv() { tv_metrics::SHEET_CHIP_H } else if compact() { TOUCH } else { 36.0 }).px(12.0).gap(6.0).radius(if on_tv() { 19.0 } else if compact() { TOUCH / 2.0 } else { 18.0 }).items_center().cursor(Cursor::Pointer)
                                .fill(white(0.10)).hover_fill(white(0.18)).border(1.0, white(0.18))
                                .no_focus_ring().focus_fill(white(0.16)).focusable(true).press_on_return().tv()
                                .help(pill_help)
                                .on_press(move |s: &mut State| s.show_sources(Some((se, number))))
                                .child(icon(&icons::LAYERS, 16.0).color(Color::WHITE))
                                .child(label(format!("Sources · {}", ep.sources), 12.5, 600.0, Color::WHITE).truncate()),
                        );
                        // The main row area and its action pills are siblings, not focus stops nested
                        // inside one another: Left/Right moves between main, quick-download and
                        // Sources rather than hiding the buttons inside the row's box.
                        let row_key = format!("show-src-ep-{se}-{number}");
                        let (ctx_key, held_key) = (row_key.clone(), row_key.clone());
                        let ctx = std::rc::Rc::new((card.clone(), (*ep).clone()));
                        let held_ctx = ctx.clone();
                        let main = row().key(row_key).grow(1.0).shrink().min_w(0.0).gap(10.0).items_center()
                            .cursor(Cursor::Pointer).no_focus_ring().focus_fill(white(0.16))
                            .focusable(true).press_on_return().tv()
                            .on_press(move |s: &mut State| s.show_sources(Some((se, number))))
                            // As the episode tile above: the context is event-time state
                            // `view` never reads, so TV focus gains stay live-only.
                            .chain_on_focus_change(move |s: &mut State, on, tx| {
                                if on { s.set_show_episode_context(&ctx_key, &ctx.0, &ctx.1); }
                                if on_tv() { tx.live_only(); }
                            })
                            .child(thumb).child(text);
                        let main = held_menu(main, &held_key, move |s, me| s.set_show_episode_context(me, &held_ctx.0, &held_ctx.1));
                        // On a compact panel the actions beside the 72pt thumb squeezed the
                        // title/overview to a sliver; stack them under the text instead.
                        list = if short {
                            list.child(
                                col().key(format!("show-src-ep-row-{se}-{number}")).w_full().px(8.0).py(6.0).radius(12.0).gap(8.0)
                                    .hover_fill(white(0.08))
                                    .child(main)
                                    .child(row().w_full().justify_end().child(actions)),
                            )
                        } else {
                            list.child(
                                row().key(format!("show-src-ep-row-{se}-{number}")).w_full().px(8.0).py(6.0).radius(12.0).gap(10.0).items_center()
                                    .hover_fill(white(0.08))
                                    .child(main).child(actions),
                            )
                        };
                    }
                    body = body.child(list);
                }
                _ => {
                    body = body.child(label("No episodes listed.", 13.0, 400.0, c(DIM)).px(2.0).py(6.0));
                }
            }
        }
    }
    }

    // Download-mode season chips sit fixed between header and scroll; pressing one there fetches
    // that season's picker data (normal mode just filters the loaded overview, no refetch).
    let download_chips: Option<El> = if download_mode {
        let seasons: Vec<(i64, usize)> = match &s.show_sources {
            Some(d) => d.seasons.iter().map(|season| (season.season, season.episodes.len())).collect(),
            None => vec![(s.show_sources_season, 0)],
        };
        let mut chips = row().w_full().gap(6.0).items_center().flex_wrap().px(if short { 16.0 } else { 20.0 }).pb(8.0);
        for (n, count) in seasons {
            let on = n == s.show_sources_season;
            let mut chip_row = row().gap(5.0).items_center()
                .child(label(season_name(n), if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 600.0, if on { Color::BLACK } else { Color::WHITE }));
            if count > 0 {
                chip_row = chip_row.child(label(count.to_string(), if on_tv() { 9.0 } else { 10.5 }, 600.0, if on { black(0.55) } else { white(0.55) }));
            }
            chips = chips.child(
                el().key(format!("show-src-season-{n}")).h(if on_tv() { tv_metrics::SHEET_CHIP_H } else if compact() { TOUCH } else { 28.0 }).px(if on_tv() { 14.0 } else { 12.0 }).radius(if on_tv() { 19.0 } else if compact() { TOUCH / 2.0 } else { 14.0 }).center().cursor(Cursor::Pointer)
                    .fill(if on { Color::WHITE } else { white(0.1) }).hover_fill(if on { Color::WHITE } else { white(0.18) })
                    .no_focus_ring().focus_fill(white(0.16)).focusable(true).press_on_return().tv().focus_fill(if on { black(0.10) } else { white(0.16) })
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        s.open_season_download(n);
                        tx.focus_when_shown("close-season-download", true);
                    })
                    .child(chip_row),
            );
        }
        Some(chips)
    } else { None };

    // Header button: Close in normal mode; Back-to-overview in Download mode, where it (and the
    // modal itself, below) only becomes focusable/modal once the season data has arrived, so
    // Rune's initial-focus pass lands on the selected source card's autofocus instead of Back.
    let close_btn = if on_tv() { tv_metrics::SHEET_CLOSE } else if compact() { 44.0 } else { 30.0 };
    let close_el = if download_mode {
        el().key("close-season-download")
            .size(close_btn, close_btn)
            .radius(close_btn / 2.0)
            .center()
            .fill(white(0.07))
            .hover_fill(white(0.16))
            .label("Back to show sources")
            .help(shortcuts::hint("Back to show sources", shortcuts::Do::Close))
            .cursor(Cursor::Pointer)
            .tv().focus_fill(white(0.16))
            .focusable(true)
            .press_on_return()
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.close_season_download();
                tx.focus_when_shown("show-src-download-season", true);
            })
            .child(icon(&icons::CHEVRON_LEFT, if on_tv() { 14.5 } else { 17.0 }).color(Color::WHITE))
    } else {
        el().key("close-show-sources")
            .size(close_btn, close_btn)
            .radius(close_btn / 2.0)
            .center()
            .fill(white(0.07))
            .hover_fill(white(0.16))
            .label("Close Show Sources")
            .help(shortcuts::hint("Close", shortcuts::Do::Close))
            .cursor(Cursor::Pointer)
            .tv().focus_fill(white(0.16))
            .focusable(true)
            .press_on_return()
            .on_press(State::dismiss_show_sources)
            .child(icon(&icons::CLOSE, if on_tv() { 13.0 } else { 15.0 }).color(Color::WHITE))
    };

    let head = col()
        .w_full()
        .child(
            row()
                .w_full()
                .items_center()
                .gap(10.0)
                .px(if short { 16.0 } else if on_tv() { 17.0 } else { 20.0 })
                .pt(if short { 10.0 } else if on_tv() { 12.0 } else { 14.0 })
                .pb(6.0)
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .gap(2.0)
                        .child(label(heading, if short { 15.0 } else if on_tv() { 14.5 } else { 17.0 }, 700.0, Color::WHITE).truncate())
                        .child(label(sub, if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 500.0, c(0xA8A8A8)).truncate())
                        .child(label(quick_note, 12.0, 500.0, quick_note_color).h(16.0).truncate()),
                )
                .child(close_el),
        );

    // As wide as it reads well, centred in the content area right of the sidebar (or the full
    // width on a phone), with the same margins as the per-episode sheet.
    let avail = w - left;
    let width = if on_tv() {
        if short { (avail - 27.0).clamp((avail - 14.0).min(238.0), 612.0) } else { (avail - 68.0).clamp((avail - 14.0).min(476.0), 884.0) }
    } else if short {
        (avail - 32.0).clamp((avail - 16.0).min(280.0), 720.0)
    } else {
        (avail - 80.0).clamp((avail - 16.0).min(560.0), 1040.0)
    };
    let mut panel = glass_sheet(col().key("show-sources-sheet").w(width).radius(if on_tv() { 17.0 } else { 20.0 }), 36.0, if on_tv() { 0.55 } else { 0.45 })
        .role("dialog")
        .label(if download_mode { "Download season" } else { "Show sources" })
        .directional_focus();
    // A bottom sheet on a phone, as the per-episode Sources sheet is (see `sources_sheet`).
    if compact() {
        panel = panel.child(row().w_full().center().pt(8.0)
            .child(el().w(36.0).h(4.0).radius(2.0).fill(white(0.3))));
    }
    let mut panel = panel.child(head);
    if let Some(chips) = download_chips {
        panel = panel.child(chips);
    }
    // Its episodes have a download button each; the season picker has this beside its sources.
    if let Some(to) = downloads::goes_to(s, "show").filter(|_| !download_mode) { panel = panel.child(row().w_full().px(if short { 16.0 } else { 20.0 }).pb(8.0).child(to)); }
    panel = panel.child(
        col()
            .key("show-source-list")
            .w_full()
            .min_h(0.0)
            .max_h(if on_tv() {
                if download_mode {
                    if short { (h * 0.561 - 102.0).max(128.0) } else { (h * 0.714 - 141.0).max(170.0) }
                } else if short {
                    (h * 0.561 - 54.0).max(128.0)
                } else {
                    (h * 0.714 - 93.5).max(170.0)
                }
            } else if download_mode {
                if short { (h * 0.66 - 120.0).max(150.0) } else { (h * 0.84 - 166.0).max(200.0) }
            } else if short {
                (h * 0.66 - 64.0).max(150.0)
            } else {
                (h * 0.84 - 110.0).max(200.0)
            })
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(12.0)
            .child(body),
    );
    if let Some(f) = download_footer {
        panel = panel.child(f);
    }
    if let Some(n) = download_note {
        panel = panel.child(n);
    }
    // Modal from the start in both modes (one modal, no nesting once data arrives): Back/
    // dismissal in Download mode returns to the normal viewer (same panel, cleared by lib),
    // in normal mode closes the dialog. The focus trap and Escape must also work while the
    // Download-mode data is still loading, not only once `season_data` lands.
    panel = panel.modal(true, if download_mode { State::close_season_download } else { State::dismiss_show_sources });
    let centred = if compact() {
        col()
            .pin(Some(left), Some(0.0), Some(0.0), Some(0.0))
            .justify_end().items_center().pb(12.0 + nav_bar())
            .child(panel)
    } else {
        col()
            .pin(Some(left), Some(0.0), Some(0.0), Some(0.0))
            .center()
            .child(panel)
    };
    col()
        .key("show-sources-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(black(0.35))
        .instant_entrances()
        .child(centred)
}

/// Body, footer and note for the show overview's Download mode (rendered inside
/// `show_sources_dialog`'s panel): pick a whole-show copy (server, Jellyfin or a playlist), then
/// which of its episodes to queue, with each file's size so the batch total is known first.
fn season_download_parts(s: &State, open: &crate::Open, h: f32) -> (El, El, Option<El>) {
    let card = &open.card;
    let short = h < if on_tv() { tv_metrics::SHEET_SHORT_H } else { 560.0 } || compact();
    let data = s.show_season_sources.as_ref();
    let plural = |n: usize, one: &str, many: &str| format!("{} {}", n, if n == 1 { one } else { many });
    // A phone panel is only ~330pt wide: the narrower side column gives the episode
    // title the width instead of truncating it to a sliver beside the file name.
    let side_w = if compact() { 108.0 } else if short { 130.0 } else { 190.0 };

    let mut body = col().w_full().px(if short { 10.0 } else { 14.0 }).pb(2.0).gap(2.0);
    match data {
        None => {
            body = body.child(label("Finding sources…", 14.0, 400.0, c(DIM)).px(12.0).py(16.0));
        }
        Some(data) => {
            let mut summary = row().w_full().gap(8.0).items_center().flex_wrap().px(2.0).pt(10.0).pb(6.0)
                .child(label(season_name(data.season), 13.0, 600.0, Color::WHITE));
            let there = s.saves_to_server("");
            let free = if there { s.dl.all.places.iter().find(|p| p.id == "server").map_or(0.0, |p| p.free) } else { s.downloads_free };
            if free > 0.0 {
                summary = summary.child(label(format!("{} free on {}", bytes_text(free), s.save_body(serde_json::json!({}), "").1), 12.5, 500.0, c(0xA8A8A8)));
            }
            if s.show_season_sizes_loading {
                summary = summary.child(label("Checking sizes…", 12.5, 500.0, c(0xA8A8A8)));
            }
            body = body.child(summary).children(downloads::goes_to(s, "season"));

            // Source picker: one selectable compact card per copy that has files this season, in a
            // single sideways shelf (like the show-wide shelf) so the episode checklist and footer
            // stay on the first screen however many copies core reports.
            body = body.child(label("SOURCE", 11.0, 700.0, c(0x8E8E8E)).px(2.0).pt(4.0).pb(6.0));
            let autofocus_src = data.sources.iter().position(|src| !src.files.is_empty() && s.show_season_source.as_deref() == Some(src.id.as_str()))
                .or_else(|| data.sources.iter().position(|src| !src.files.is_empty()));
            match autofocus_src {
                None => {
                    body = body.child(label("No sources found for this season.", 13.0, 400.0, c(DIM)).px(2.0).py(6.0));
                }
                Some(_) => {
                    let mut shelf = row().w_full().scroll_x().scroll_x_wheel(crate::components::wheel_turns_rows()).scroll_mouse_drag(true).gap(8.0).px(if on_tv() { TV_RING_ROW_PY } else { 2.0 }).pt(if on_tv() { TV_RING_ROW_PY } else { 0.0 }).pb(if on_tv() { TV_RING_ROW_PY } else { 2.0 });
                    for (idx, src) in data.sources.iter().enumerate() {
                        if src.files.is_empty() { continue; }
                        let selected = s.show_season_source.as_deref() == Some(src.id.as_str());
                        let origin = origin_label(&src.origin);
                        let mut details: Vec<String> = vec![origin.clone()];
                        if !src.from.trim().is_empty() && src.from != origin { details.push(src.from.clone()); }
                        details.push(plural(src.episodes, "episode", "episodes"));
                        let detail_text = details.join(" · ");
                        let total: u64 = src.files.iter().map(|f| f.size).fold(0u64, u64::saturating_add);
                        let size_text = if selected && s.show_season_sizes_loading {
                            "Checking sizes…".to_string()
                        } else if total == 0 {
                            "size unknown".to_string()
                        } else if src.files.iter().any(|f| f.estimated) {
                            format!("~{}", bytes_text(total as f64))
                        } else {
                            bytes_text(total as f64)
                        };
                        let version = if src.version.trim().is_empty() { origin.clone() } else { src.version.clone() };
                        let id = src.id.clone();
                        let mut src_row = row().key(format!("season-src-{idx}")).w(if short { 260.0 } else { 300.0 }).h(54.0).px(10.0).radius(12.0).items_center().gap(8.0).cursor(Cursor::Pointer)
                            .fill(if selected { white(0.14) } else { white(0.06) }).hover_fill(if selected { white(0.18) } else { white(0.10) })
                            .border(1.0, if selected { white(0.35) } else { white(0.12) })
                            .no_focus_ring().focus_fill(white(0.16)).focusable(true).press_on_return().tv()
                            .help(format!("{version} · {detail_text} · {size_text}"))
                            .on_press(move |s: &mut State| s.select_show_season_source(id.clone()));
                        if selected {
                            src_row = src_row.child(el().size(20.0, 20.0).radius(10.0).fill(Color::WHITE).center().shrink().child(icon(&icons::CHECK, 12.0).color(Color::BLACK)));
                        }
                        if src.resolution > 0 {
                            src_row = src_row.child(quality_wordmark(&quality_label(src.resolution), 11.0));
                        }
                        // Version and total share the first line (version truncates first); the
                        // origin/from/episodes line runs full width underneath.
                        src_row = src_row
                            .child(col().grow(1.0).shrink().min_w(0.0).gap(1.0)
                                .child(row().gap(8.0).items_center()
                                    .child(label(version, 13.5, 600.0, Color::WHITE).truncate().shrink().min_w(0.0).grow(1.0))
                                    .child(label(size_text, 12.5, 600.0, Color::WHITE).shrink()))
                                .child(label(detail_text, 11.5, 400.0, c(0xA8A8A8)).truncate()));
                        if Some(idx) == autofocus_src { src_row = src_row.autofocus(); }
                        shelf = shelf.child(src_row);
                    }
                    body = body.child(shelf);
                }
            }

            // Episodes of the selected source, as checkboxes.
            body = body.child(label("EPISODES", 11.0, 700.0, c(0x8E8E8E)).px(2.0).pt(12.0).pb(6.0));
            let selected_src = s.show_season_source.as_deref()
                .and_then(|id| data.sources.iter().find(|src| src.id == id));
            match selected_src {
                None => {
                    body = body.child(label("Pick a source above.", 13.0, 400.0, c(DIM)).px(2.0).py(6.0));
                }
                Some(src) => {
                    if data.episodes.is_empty() {
                        body = body.child(label("No episodes listed.", 13.0, 400.0, c(DIM)).px(2.0).py(6.0));
                    } else {
                        let up_next = up_next_index(&data.episodes, |ep| &ep.position, |ep| ep.watched || pos_watched(&ep.position));
                        let mut list = col().w_full().gap(2.0).px(2.0);
                        for (at, ep) in data.episodes.iter().enumerate() {
                            let file = src.files.iter().find(|f| f.episode == ep.episode);
                            let downloadable = file.is_some_and(|f| f.downloadable);
                            let checked = s.show_season_episodes.contains(&ep.episode);
                            let downloaded = file.is_some_and(|f| {
                                let kept = s.saves_at(there);
                                (!f.key.is_empty() && kept.iter().any(|d| d.state == "done" && d.source_key.as_deref() == Some(f.key.as_str())))
                                    || (card.tmdb.is_some() && kept.iter().any(|d| d.state == "done" && d.tmdb == card.tmdb && d.season == Some(ep.season as i32) && d.episode == Some(ep.episode as i32)))
                            });
                            let title = match ep.name.as_deref().filter(|n| !n.trim().is_empty()) {
                                Some(name) => format!("{}. {}", ep.episode, name),
                                None => match file.and_then(|f| f.name.as_deref()).filter(|n| !n.trim().is_empty()) {
                                    Some(name) => format!("{}. {}", ep.episode, name),
                                    None => format!("Episode {}", ep.episode),
                                },
                            };
                            let mut checkbox = el().size(20.0, 20.0).radius(6.0).center().shrink()
                                .fill(if checked { Color::WHITE } else { white(0.0) })
                                .border(1.5, if checked { white(0.9) } else { white(0.35) });
                            if checked {
                                checkbox = checkbox.child(icon(&icons::CHECK, 12.0).color(Color::BLACK));
                            }
                            let mut text = col().grow(1.0).shrink().min_w(0.0).gap(1.0)
                                .child(label(title, 13.5, 600.0, if downloadable { Color::WHITE } else { white(0.45) }).truncate());
                            if ep.watched || pos_watched(&ep.position) {
                                text = text.child(label("Watched", 12.0, 500.0, c(0xBDBDBD)));
                            } else if up_next == Some(at) {
                                text = text.child(label("Up next", 12.0, 600.0, c(0xE8E8E8)));
                            } else if let Some(frac) = pos_progress(&ep.position) {
                                text = text.child(label(format!("{}% watched", (frac * 100.0).round() as i64), 12.0, 500.0, c(0xBDBDBD)));
                            }
                            if let Some(overview) = ep.overview.as_deref().filter(|o| !o.trim().is_empty()) {
                                text = text.child(label(overview, 12.0, 400.0, c(0xA8A8A8)).wrap().max_lines(1));
                            }
                            let mut side = col().w(side_w).shrink().gap(4.0).items_end();
                            if downloaded {
                                side = side.child(
                                    row().gap(6.0).items_center()
                                        .child(el().size(16.0, 16.0).radius(8.0).fill(Color::WHITE).center().shrink().child(icon(&icons::CHECK, 11.0).color(Color::BLACK)))
                                        .child(label("Downloaded", 12.0, 600.0, c(0xC8C8C8))),
                                );
                            }
                            match file {
                                Some(f) => {
                                    side = side.child(label(f.file.clone(), 11.5, 400.0, c(0x9A9A9A)).max_w(side_w).truncate().help(f.file.clone()));
                                    let size_text = if f.size > 0 {
                                        format!("{}{}", if f.estimated { "~" } else { "" }, bytes_text(f.size as f64))
                                    } else {
                                        "size unknown".to_string()
                                    };
                                    let mut size_row = row().gap(6.0).items_center();
                                    if f.resolution > 0 {
                                        size_row = size_row.child(quality_wordmark(&quality_label(f.resolution), 9.0));
                                    }
                                    size_row = size_row.child(label(size_text, 12.5, 500.0, if downloadable { Color::WHITE } else { white(0.45) }));
                                    side = side.child(size_row);
                                    if !f.downloadable && !downloaded {
                                        side = side.child(label("Not downloadable", 11.5, 400.0, c(0x9A9A9A)));
                                    }
                                }
                                None => {
                                    side = side.child(label("Not in this source", 12.0, 400.0, c(0x9A9A9A)));
                                }
                            }
                            let mut ep_row = row().key(format!("season-ep-{}", ep.episode)).w_full().px(10.0).py(8.0).radius(12.0).gap(10.0).items_center()
                                .fill(if checked { white(0.07) } else { white(0.0) })
                                .hover_fill(if downloadable { white(0.08) } else { white(0.0) })
                                .cursor(if downloadable { Cursor::Pointer } else { Cursor::Default })
                                .no_focus_ring().focus_fill(white(0.16));
                            if let Some(f) = file {
                                ep_row = ep_row.help(f.file.clone());
                            }
                            if downloadable {
                                let number = ep.episode;
                                // Inner ring: rows pack at a 2pt gap in a px(2) list,
                                // narrower than the outside ring's extent on both axes.
                                ep_row = ep_row.focusable(true).press_on_return().tv().tv_inner_ring()
                                    .on_press(move |s: &mut State| { s.toggle_show_season_episode(number); haptics::switched(s.show_season_episodes.contains(&number)); });
                            }
                            ep_row = ep_row.child(checkbox).child(text).child(side);
                            list = list.child(ep_row);
                        }
                        body = body.child(list);
                    }
                }
            }
        }
    }

    // Batch totals over the selected source's downloadable files for the selected episodes.
    let (sel_count, sel_total, sel_approx) = match data
        .and_then(|d| d.sources.iter().find(|src| s.show_season_source.as_deref() == Some(src.id.as_str())))
    {
        Some(src) => {
            let mut count = 0usize;
            let mut total = 0u64;
            let mut approx = false;
            for f in src.files.iter().filter(|f| f.downloadable && s.show_season_episodes.contains(&f.episode)) {
                count += 1;
                total = total.saturating_add(f.size);
                if f.estimated || f.size == 0 { approx = true; }
            }
            (count, total, approx)
        }
        None => (0, 0, false),
    };
    let can_download = sel_count > 0;
    let download_label = if sel_count == 0 {
        "Download".to_string()
    } else {
        let size = if sel_total == 0 {
            "size unknown".to_string()
        } else {
            format!("{}{}", if sel_approx { "~" } else { "" }, bytes_text(sel_total as f64))
        };
        format!("Download {} · {}", plural(sel_count, "episode", "episodes"), size)
    };

    let mut select_all = row().key("season-select-all").h(if on_tv() { tv_metrics::SHEET_CHIP_H } else if compact() { TOUCH } else { 36.0 }).px(if on_tv() { 14.0 } else { 12.0 }).gap(6.0).radius(if on_tv() { 19.0 } else if compact() { TOUCH / 2.0 } else { 18.0 }).items_center().cursor(Cursor::Pointer)
        .fill(white(0.08)).hover_fill(white(0.16)).border(1.0, white(0.18))
        .on_press(|s: &mut State| s.select_all_show_season_episodes())
        .child(label("Select all", 12.5, 600.0, Color::WHITE));
    if data.is_some() {
        select_all = select_all.no_focus_ring().focus_fill(white(0.16)).focusable(true).press_on_return().tv();
    }
    // Wraps on a phone-width panel: Select all + the long Download label overflowed ~296pt.
    let mut footer = row().w_full().px(if short { 16.0 } else { 20.0 }).pt(10.0).pb(if short { 12.0 } else { 14.0 }).gap(10.0).items_center()
        .child(select_all);
    if short { footer = footer.flex_wrap(); }
    footer = footer
        .child(label(
            if sel_count == 0 {
                if s.show_season_episodes.is_empty() { "Nothing selected".to_string() } else { "No downloadable episodes selected".to_string() }
            } else { format!("{} selected", plural(sel_count, "episode", "episodes")) },
            12.5, 500.0, c(0xA8A8A8),
        ).grow(1.0).shrink().truncate());
    let mut download_btn = row().key("season-download-start").h(if on_tv() { tv_metrics::SHEET_BTN_H } else { 40.0 }).px(if on_tv() { tv_metrics::SHEET_BTN_PX } else { 16.0 }).gap(if on_tv() { 7.0 } else { 8.0 }).radius(20.0).items_center().shrink()
        .fill(if can_download { Color::WHITE } else { white(0.12) })
        .hover_fill(if can_download { white(0.88) } else { white(0.12) })
        .cursor(if can_download { Cursor::Pointer } else { Cursor::Default })
        .no_focus_ring().focus_fill(white(0.16));
    if can_download {
        download_btn = download_btn.focusable(true).press_on_return().tv().focus_fill(black(0.12))
            .on_act(|s: &mut State| s.download_show_season());
    }
    download_btn = download_btn
        .child(icon(&icons::DOWNLOAD, 16.0).color(if can_download { Color::BLACK } else { white(0.45) }))
        .child(label(download_label, 13.5, 700.0, if can_download { Color::BLACK } else { white(0.45) }).truncate().shrink());
    footer = footer.child(download_btn);

    let note_el = s.show_season_note.as_ref().map(|note| {
        label(note.text.clone(), 12.5, 500.0, downloads::tone_color(note.tone)).w_full()
            .px(if short { 16.0 } else { 20.0 }).pb(if short { 12.0 } else { 14.0 }).wrap().max_lines(2)
    });
    (body, footer, note_el)
}

fn plural_versions(n: usize) -> String { format!("{n} version{}", if n == 1 { "" } else { "s" }) }

#[cfg(test)]
thread_local! { static PILL_FORMATS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// "Instant · TorBox" for a cached torrent, else None; the service is shown in its own spelling.
fn instant_pill(src: &Source) -> Option<Cow<'static, str>> {
    let s = src.instant.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
    Some(match s {
        "torbox" => Cow::Borrowed("Instant · TorBox"),
        "premiumize" => Cow::Borrowed("Instant · Premiumize"),
        "realdebrid" => Cow::Borrowed("Instant · Real-Debrid"),
        other => {
            #[cfg(test)]
            PILL_FORMATS.with(|c| c.set(c.get() + 1));
            Cow::Owned(format!("Instant · {other}"))
        }
    })
}

/// What an add-on's copies are listed under together: the add-on, how good they are, and whether they are ready. Empty for
/// any other source, which has one copy.
fn version_of(src: &Source) -> String {
    if src.origin != "addon" { return String::new(); }
    let bad = src.did.as_deref().is_some_and(|d| d != "played");
    format!("{}|{}|{}|{}", src.from, src.version, src.waiting, bad)
}

/// One copy: its quality wordmark in a frosted badge; what it is (the version and its markers on one
/// line, one compact technical line on the next, and a third status line with a progress bar only
/// while a download is queued, running or failed); then Download, Set and Play — wrapped under the
/// facts as compact chips on a narrow sheet, where they stay reachable without crowding the text.
fn source_line(s: &State, card: &Card, src: &Source, is_default: bool, episode: Option<(i64, i64)>, short: bool, download: Option<&DownloadItem>, show_from: bool, panel_narrow: bool) -> El {
    let narrow = short || compact() || panel_narrow;
    let probe = src.probe.clone().or_else(|| s.probes.get(&src.key).cloned().flatten());
    let playing_now = s.play.as_ref().is_some_and(|p| p.copy.as_deref().unwrap_or(&p.item.media_key) == src.key);
    let expanded = s.source_expanded.as_deref() == Some(src.key.as_str());
    let emph = is_default || src.preferred || playing_now;
    let measured = probe.as_ref().and_then(|p| p.width.map(|w| match w {
        w if w >= 7500 => 4320, w if w >= 3700 => 2160, w if w >= 2450 => 1440,
        w if w >= 1850 => 1080, w if w >= 1200 => 720, w if w >= 640 => 480, _ => p.height.unwrap_or(480),
    }));
    let height = measured.unwrap_or_else(|| if src.resolution > 0 { src.resolution } else {
        match src.res { 4 => 2160, 3 => 1080, 2 => 720, 1 => 480, _ => 0 }
    });
    // The same wordmark television cards carry, in a frosted badge; how that resolution is known
    // (and the file's own name) lives in its tooltip rather than taking a line of the row.
    let res_help = if probe.as_ref().is_some_and(|p| p.metadata_origin.as_deref() == Some("provider")) { "Provider metadata" }
        else if measured.is_some() || src.verified { "Verified stream resolution" } else { "Resolution inferred from the source name" };
    let badge_help = match src.file.as_deref().filter(|f| !f.is_empty()) {
        Some(f) => format!("{res_help} · {f}"), None => res_help.to_string(),
    };
    let res_badge = frost(el().w(if on_tv() { if narrow { 37.0 } else { 49.0 } } else if narrow { 44.0 } else { 58.0 }).h(if on_tv() { if narrow { 20.0 } else { 22.0 } } else if narrow { 24.0 } else { 26.0 }).radius(if on_tv() { 7.0 } else { 8.0 }).center())
        .help(badge_help)
        .child(quality_wordmark(&quality_label(height), if on_tv() { if narrow { 7.5 } else { 10.0 } } else if narrow { 9.0 } else { 12.0 }));
    let marker = |text: &str, on_white: bool| el().h(if on_tv() { 17.0 } else { 20.0 }).px(if on_tv() { 7.0 } else { 8.0 }).radius(if on_tv() { 8.5 } else { 10.0 }).center().fill(if on_white { white(0.9) } else { white(0.12) })
        .child(label(text.to_string(), if on_tv() { 8.5 } else { 10.0 }, 700.0, if on_white { Color::BLACK } else { Color::WHITE }));
    let mut name = row().gap(if on_tv() { 7.0 } else { 8.0 }).items_center().child(label(&src.version, if on_tv() { if narrow { tv_metrics::BODY } else { tv_metrics::CONTROL_LABEL } } else if narrow { 14.0 } else { 15.0 }, 600.0, Color::WHITE).truncate().shrink());
    // One white marker, never two saying the same thing: the playing copy is the default where Play
    // would start anyway, and a Preferred copy is the default by construction (see the sheet), so
    // it carries both words in the one pill rather than a Preferred pill hiding that it defaults.
    if playing_now && is_default {
        name = name.child(marker("Playing · Default", true));
    } else if playing_now {
        name = name.child(marker("Playing", true));
    } else if src.preferred && is_default {
        name = name.child(marker("Preferred · Default", true));
    } else if src.preferred {
        name = name.child(marker("Preferred", true));
    } else if src.pick {
        name = name.child(marker("Best torrent", is_default));
    } else if is_default {
        name = name.child(marker("Default", true));
    }
    if let Some(pill) = instant_pill(src) { name = name.child(marker(&*pill, false)); }
    else if src.origin == "torrent" { name = name.child(marker("Torrent", false)); }
    if src.pack { name = name.child(marker("Season pack", false)); }
    // The one technical line: codec, HDR, sound, size, duration, container and where it came from.
    // The probe says most of it where the server has read the file; else the file's (and version's)
    // own name says what it can, and size falls back to the probe's bitrate over its duration.
    let mut bits: Vec<String> = Vec::new();
    // A torrent's first question is whether it will play at all.
    if let Some(n) = src.seeders { bits.push(health(n, src.goes.as_deref()).into()); bits.push(sharing(n, src.leechers)); }
    match &probe {
        Some(p) => {
            if let Some(v) = p.video.as_deref() {
                bits.push(match v { "hevc" | "h265" => "HEVC".into(), "h264" => "H.264".into(), "av1" => "AV1".into(), o => o.to_uppercase() });
            }
            if let Some(hdr) = p.hdr.as_deref().filter(|h| !h.is_empty()) { bits.push(hdr.to_string()); }
            let audio = p.audio.as_deref().map(|a| match a { "eac3" => "DD+".to_string(), "ac3" => "DD".into(), "aac" => "AAC".into(), "truehd" => "TrueHD".into(),
                "dts" => "DTS".into(), "opus" => "Opus".into(), o => o.to_uppercase() });
            let sound = p.channels.map(|c| match c { 8 => "7.1".to_string(), 6 => "5.1".into(), 2 => "Stereo".into(), 1 => "Mono".into(), n => format!("{n} ch") });
            match (audio, sound) {
                (Some(a), Some(st)) => bits.push(format!("{a} {st}")), (Some(a), None) => bits.push(a),
                (None, Some(st)) => bits.push(st), (None, None) => {}
            }
        }
        None => {
            bits.extend(src.file.as_deref().map(name_tech).unwrap_or_default().into_iter().map(String::from));
            let hay = format!("{} {}", src.file.clone().unwrap_or_default(), src.version).to_ascii_lowercase().replace("hdrip", "");
            let hdr = if hay.contains("dolby vision") { Some("DV") } else if hay.contains("hdr10+") { Some("HDR10+") }
                else if hay.contains("hdr10") { Some("HDR10") } else if hay.contains("hdr") { Some("HDR") }
                else if hay.contains("hlg") { Some("HLG") } else { None };
            if let Some(hdr) = hdr { bits.push(hdr.into()); }
            let audio = if hay.contains("truehd") { Some("TrueHD") } else if hay.contains("dd+") || hay.contains("ddp") || hay.contains("eac3") { Some("DD+") }
                else if hay.contains("dts") { Some("DTS") } else if hay.contains("aac") { Some("AAC") }
                else if hay.contains("ac3") { Some("DD") } else { None };
            if let Some(a) = audio { if !bits.iter().any(|b| b.as_str() == a) { bits.push(a.into()); } }
            if s.probes.get(&src.key).is_some_and(|p| p.is_none()) { bits.push("reading the file…".into()); }
            else if probe.is_none() && src.origin == "playlist" { bits.push("details not read yet".into()); }
        }
    }
    if let Some(size) = source_size_text(src, probe.as_ref()) { bits.push(size); }
    if let Some(p) = &probe {
        if p.duration > 0.0 {
            let m = (p.duration / 60.0).round() as i64;
            if m > 0 { bits.push(if m >= 60 { format!("{}h {}m", m / 60, m % 60) } else { format!("{m}m") }); }
        }
    }
    if let Some(cn) = src.container.as_deref().filter(|x| !x.is_empty()) { bits.push(cn.to_string()); }
    if let Some(on) = &src.on { bits.push(format!("on {}", if src.here { "this device" } else { on.as_str() })); }
    if src.waiting { bits.push("not ready yet".into()); }
    match src.did.as_deref() {
        Some("played") => bits.push("has played".into()),
        Some("refused") => bits.push("removed by its service".into()),
        Some("fetching") => bits.push("being fetched".into()),
        Some("broken") => bits.push("didn’t open".into()),
        _ => {}
    }
    if (matches!(src.origin.as_str(), "torrent" | "addon") || show_from) && !src.from.trim().is_empty() { bits.push(src.from.clone()); }
    if let Some(p) = src.position.as_ref().and_then(|p| if p.d > 0 && p.p as f64 / p.d as f64 > 0.95 { Some("Watched".into()) } else { time_left(p) }) { bits.push(p); }
    let mut words = col().grow(1.0).shrink().min_w(0.0).gap(3.0).child(name);
    if !bits.is_empty() {
        words = words.child(label(bits.join(" · "), if on_tv() { if narrow { tv_metrics::CAPTION } else { tv_metrics::CONTROL_LABEL_SM } } else if narrow { 12.0 } else { 13.0 }, 500.0, c(0xDADADA)).truncate());
    }
    if let Some(why) = src.reason.as_deref().filter(|r| !r.trim().is_empty()) {
        words = words.child(row().key(format!("reason-{}", src.key)).gap(5.0).items_center()
            .child(icon(&icons::INFO, if on_tv() { 11.0 } else { 13.0 }).color(c(0x7BD88F)))
            .child(label(why.to_string(), if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 500.0, c(0x7BD88F)).truncate()));
    }
    // A finished copy's state is its pill (below); only an unsettled or failed one earns a third line.
    if let Some(d) = download {
        match d.state.as_str() {
            "queued" | "running" | "failed" => {
                let failed = d.state == "failed";
                words = words.child(label(download_status_text(d), if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 500.0, if failed { c(0xFF9A8A) } else { c(0xDADADA) }).wrap().max_lines(2));
                if d.state != "queued" && d.size > 0.0 {
                    words = words.child(download_bar(download_frac(d), if on_tv() { if narrow { 119.0 } else { 153.0 } } else if narrow { 140.0 } else { 180.0 }, if failed { c(0xFF9A8A) } else { Color::WHITE }));
                }
            }
            "done" => {}
            _ => { words = words.child(label(download_status_text(d), if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 500.0, c(0xDADADA)).truncate()); }
        }
    }
    let previous = s.open.last().and_then(|o| o.page.as_ref()).and_then(|p| p.continuation.as_ref())
        .filter(|w| episode == w.season.zip(w.episode)).and_then(|w| w.play.as_ref());
    let title = if let Some((season, number)) = episode {
        format!("S{season} E{number}")
    } else { card.title.clone() };
    let item = Playing { url: String::new(), media_key: src.key.clone(), title,
        tmdb: card.tmdb, show: card.show, season: episode.map(|e| e.0), episode: episode.map(|e| e.1),
        subtitle: card.show.then(|| card.title.clone()),
        start: src.position.as_ref().filter(|p| !p.finished()).map(|p| p.p)
            .or_else(|| previous.and_then(|p| p.start)).filter(|at| probe.as_ref().is_none_or(|p| p.duration <= 0.0 || *at < (p.duration * 1000.0) as i64)),
        ..Default::default() };
    let file = src.file.clone().unwrap_or_default();
    let btn_h = if on_tv() { tv_metrics::SHEET_CHIP_H } else if compact() { TOUCH } else if narrow { 32.0 } else { 36.0 };
    // This copy's download, in place of the Download button while core holds one: a finished copy
    // reads Downloaded, an unsettled one its share (its bar and words are on the row), and a failed
    // one offers Retry — asking for this same source again, which re-queues it on the server.
    let download_action: Option<El> = match download {
        Some(d) if d.state == "done" => Some(
            row().key(format!("dl-done-{}", src.key)).h(btn_h).px(if on_tv() { 10.0 } else { 12.0 }).gap(if on_tv() { 5.0 } else { 6.0 }).radius(if on_tv() { 15.0 } else { 18.0 }).items_center().fill(white(0.14))
                .help(format!("Downloaded on {}", d.at.as_deref().unwrap_or("this device")))
                .child(icon(&icons::CHECK, 16.0).color(Color::WHITE)).child(label("Downloaded", 12.0, 600.0, Color::WHITE))),
        Some(d) if d.state == "queued" => Some(
            row().key(format!("dl-queued-{}", src.key)).h(btn_h).px(if on_tv() { 10.0 } else { 12.0 }).gap(if on_tv() { 5.0 } else { 6.0 }).radius(if on_tv() { 15.0 } else { 18.0 }).items_center().fill(white(0.08))
                .help(download_status_text(d))
                .child(label("Queued", 12.0, 600.0, Color::WHITE))),
        Some(d) if d.state == "running" => {
            let text = if d.size > 0.0 { format!("{:.0}%", download_frac(d) * 100.0) } else { "Downloading".into() };
            Some(row().key(format!("dl-running-{}", src.key)).h(btn_h).px(if on_tv() { 10.0 } else { 12.0 }).gap(if on_tv() { 5.0 } else { 6.0 }).radius(if on_tv() { 15.0 } else { 18.0 }).items_center().fill(white(0.08))
                .help(download_status_text(d))
                .child(label(text, 12.0, 600.0, Color::WHITE)))
        }
        Some(d) if d.state == "failed" => {
            let save = src.clone();
            let info = download_status_text(d);
            Some(row().key(format!("dl-retry-{}", src.key)).h(btn_h).px(if on_tv() { 10.0 } else { 12.0 }).gap(if on_tv() { 5.0 } else { 6.0 }).radius(if on_tv() { 15.0 } else { 18.0 }).items_center().cursor(Cursor::Pointer)
                .fill(white(0.08)).hover_fill(white(0.18)).help(info)
                .focusable(true).press_on_return().tv().on_act(move |s: &mut State| s.save_source(&save, episode))
                .child(icon(&icons::RETRY, 16.0).color(Color::WHITE)).child(label("Retry", 12.0, 600.0, Color::WHITE)))
        }
        Some(_) => None,
        // Any copy core can save now downloads this way, including the server's own and Jellyfin
        // copies (/api/save takes their keys too): the button copies it into the library.
        None if !src.key.is_empty() && fetched(s, src) => {
            let save = src.clone();
            Some(row().key(format!("dl-new-{}", src.key)).h(btn_h).px(if on_tv() { 10.0 } else { 12.0 }).gap(if on_tv() { 5.0 } else { 6.0 }).radius(if on_tv() { 15.0 } else { 18.0 }).items_center().cursor(Cursor::Pointer)
                .fill(white(0.08)).hover_fill(white(0.18)).help(format!("Download to {}", s.save_body(serde_json::json!({}), &src.key).1))
                .focusable(true).press_on_return().tv().on_act(move |s: &mut State| s.save_source(&save, episode))
                .child(icon(&icons::DOWNLOAD, 16.0).color(Color::WHITE)).child(label("Download", 12.0, 600.0, Color::WHITE)))
        }
        None => None,
    };
    // Set this copy as the episode's source (persisted in core): Play/resume then default to it,
    // without starting playback now. Pressing again clears the preference.
    let set_action: Option<El> = {
        let set_key = src.key.clone();
        let set_tmdb = card.tmdb;
        let set_show = card.show;
        let preferred_now = src.preferred;
        Some(row().key(format!("set-{}", src.key)).h(btn_h).px(if on_tv() { 10.0 } else { 12.0 }).gap(if on_tv() { 5.0 } else { 6.0 }).radius(if on_tv() { 15.0 } else { 18.0 }).items_center().cursor(Cursor::Pointer)
            .fill(white(if preferred_now { 0.92 } else { 0.08 })).hover_fill(white(if preferred_now { 1.0 } else { 0.18 }))
            .help(if preferred_now { "This is the set source: press again to clear it" } else { "Set this as the source for this episode: Play uses it by default" })
            .focusable(true).press_on_return().tv().focus_fill(if preferred_now { black(0.10) } else { white(0.16) })
            .on_switch(preferred_now, move |s: &mut State| {
                let body = serde_json::json!({ "key": set_key, "tmdb": set_tmdb, "show": set_show,
                    "season": episode.map(|e| e.0), "episode": episode.map(|e| e.1), "saved": !preferred_now }).to_string();
                net::post_then(&s.handle, "/api/sourcepref", body, |s, _, _| {
                    if let Some((path, _)) = s.sources.clone() { s.fetch_sources(&path, false); }
                });
            })
            .child(label(if preferred_now { "Preferred" } else { "Set" }, 12.0, 600.0, if preferred_now { Color::BLACK } else { Color::WHITE })))
    };
    let switch_item = item.clone();
    let play = row().key(format!("play-{}", src.key)).h(btn_h).px(if on_tv() { 10.0 } else if narrow { 12.0 } else { 16.0 }).gap(if on_tv() { 5.0 } else { 6.0 }).radius(if on_tv() { 15.0 } else { 18.0 }).items_center().cursor(Cursor::Pointer)
        .fill(white(if emph { 0.92 } else { 0.16 })).hover_fill(white(if emph { 1.0 } else { 0.26 }))
        .focusable(true).press_on_return().tv().focus_fill(if emph { black(0.12) } else { white(0.16) }).on_act(move |s: &mut State| if s.player_sources { s.switch_source(switch_item.clone()); } else { play_title(s, &item, episode); })
        .child(icon(&icons::PLAY, 15.0).color(if emph { Color::BLACK } else { Color::WHITE }))
        .child(label(if playing_now { "Playing" } else { "Play" }, if narrow { 12.0 } else { 13.0 }, 700.0, if emph { Color::BLACK } else { Color::WHITE }));
    let play = if emph { play.autofocus() } else { play };
    let info_key = src.key.clone();
    let info = row().key(format!("info-{}", src.key)).h(btn_h).px(if narrow { 10.0 } else { 12.0 }).gap(5.0).radius(btn_h / 2.0).items_center().cursor(Cursor::Pointer)
        .fill(white(if expanded { 0.2 } else { 0.08 })).hover_fill(white(0.18))
        .help(if expanded { "Hide this file's details" } else { "Review this file's details" })
        .focusable(true).press_on_return().tv()
        .on_press(move |s: &mut State| {
            s.source_expanded = if s.source_expanded.as_deref() == Some(info_key.as_str()) { None } else { Some(info_key.clone()) };
        })
        .child(icon(&icons::INFO, 16.0).color(Color::WHITE))
        .child(label("Details", if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 600.0, Color::WHITE));
    let main = if narrow {
        let mut actions = row().gap(8.0).items_center().flex_wrap();
        if let Some(a) = download_action { actions = actions.child(a); }
        if let Some(a) = set_action { actions = actions.child(a); }
        let actions = actions.child(info).child(play);
        col().key(format!("source-{}", src.key)).w_full().px(10.0).py(8.0).gap(8.0)
            .radius(12.0).fill(white(if emph { 0.08 } else { 0.0 })).hover(white(0.06)).help(file)
            .child(row().w_full().gap(10.0).items_center().child(res_badge).child(words))
            .child(actions)
    } else {
        let mut line = row().key(format!("source-{}", src.key)).w_full().min_h(56.0).px(12.0).py(9.0).gap(14.0)
            .radius(12.0).items_center().fill(white(if emph { 0.08 } else { 0.0 })).hover(white(0.06))
            .help(file).child(res_badge).child(words).child(info);
        if let Some(a) = download_action { line = line.child(a); }
        if let Some(a) = set_action { line = line.child(a); }
        line.child(play)
    };
    if expanded {
        let details = source_details(src, probe.as_ref(), height, is_default, playing_now, episode, download);
        col().key(format!("source-wrap-{}", src.key)).w_full().gap(4.0)
            .child(main)
            .child(el().w_full().pl(if narrow { 0.0 } else { 72.0 }).pb(4.0).child(details))
    } else {
        main
    }
}

fn guide(s: &State, open: &crate::Open, d: Option<&Details>, w: f32) -> El {
    let inset = if on_tv() { tv_metrics::PAGE_CONTENT_INSET } else if compact() { 16.0 } else { 44.0 };
    let tile_width = if compact() { (w - 2.0 * inset).max(100.0) } else if on_tv() { 255.0 } else { 300.0 };
    let seasons = d.and_then(|d| d.seasons).unwrap_or(1).max(1);
    let chips = row().w_full().scroll_x().gap(8.0).pl(page_start() + inset).pr(page_right(inset)).py(if on_tv() { TV_RING_ROW_PY } else { 0.0 }).children((1..=seasons).map(|n| {
        let on = n == open.season;
        el().key(format!("gs-{n}")).h(if on_tv() { tv_metrics::EP_SOURCE_H } else { 34.0 }).px(if on_tv() { 15.0 } else { 14.0 }).radius(if on_tv() { 19.0 } else { 17.0 }).center().fill(if on { Color::WHITE } else { white(0.1) }).cursor(Cursor::Pointer)
            .tv().focus_fill(if on { black(0.10) } else { white(0.16) }).on_choose(move |s: &mut State| { let at = s.open.len() - 1; s.load_guide(at, n); })
            .child(label(format!("Season {n}"), if on_tv() { tv_metrics::CONTROL_LABEL_SM } else { 13.0 }, 600.0, if on { Color::BLACK } else { Color::WHITE }))
    }));
    let list = row().w_full().flex_wrap().gap(if on_tv() { 14.0 } else { 16.0 }).pl(page_start() + inset).pr(page_right(inset)).children(open.guide.iter().map(|e| {
        col().key(format!("g-{}-{}", e.season, e.episode)).w(tile_width).gap(6.0)
            .child(art(s, e.still.as_deref(), "w300", el().w(tile_width).h(tile_width * 9.0 / 16.0).radius(if on_tv() { 8.5 } else { 10.0 }).clip_rounded(if on_tv() { 8.5 } else { 10.0 }).fill(c(0x1B2635))))
            .child(label(format!("E{} · {}", e.episode, e.name.clone().unwrap_or_default()), if on_tv() { tv_metrics::BODY } else { 14.0 }, 600.0, c(INK)).truncate())
            .child(label(e.overview.clone().unwrap_or_default(), if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 400.0, c(DIM)).wrap().max_lines(2))
    }));
    col().w_full().gap(if on_tv() { 12.0 } else { 14.0 }).child(section_title("Episodes").pl(page_start() + inset).pr(page_right(inset))).child(chips).child(list)
}

fn cast_card(s: &State, p: &Person, n: usize, rotating: bool) -> El {
    let who = p.clone();
    let key = format!("cast-{n}");
    // Same fast growth as media cards; enlargement plus the photo's TV ring (below)
    // is the focus treatment (no wash on the card itself).
    let grow_curve = card_grow_curve();
    let focus_key = key.clone();
    let hover_key = key.clone();
    let card_w = if on_tv() { 94.0 } else { 110.0 };
    // TV focus ring on the photo itself (a visual child of the focused card, like
    // `media_card`'s art ring): flush inside the circle, so it cannot clip at a
    // shelf edge or overlap the next card while the card grows paint-only.
    let photo = art(s, p.photo.as_deref(), "w185", el().size(if on_tv() { 82.0 } else { 96.0 }, if on_tv() { 82.0 } else { 96.0 }).radius(if on_tv() { 41.0 } else { 48.0 }).clip_rounded(if on_tv() { 41.0 } else { 48.0 }).fill(c(0x1B2635)));
    let photo = if on_tv() { photo.focus_ring(TV_CARD_RING_W, tv_card_ring_offset(), Color::WHITE) } else { photo };
    let card = col().key(key.clone()).w(card_w).gap(if on_tv() { 5.0 } else { 6.0 }).items_center().cursor(Cursor::Pointer)
        .hover_scale(card_grow(s)).hover_motion(grow_curve, grow_curve)
        .focusable(true).press_on_return().no_focus_ring().focus_fill(Color::TRANSPARENT)
        .on_focus_change(move |s: &mut State, on: bool, tx: &mut Tx| {
            if on { s.card_grow_focus = Some(focus_key.clone()); }
            else if s.card_grow_focus.as_deref() == Some(focus_key.as_str()) { s.card_grow_focus = None; }
            // TV slots below are focus-independent, so this changes nothing `view` reads.
            if on_tv() { tx.live_only(); }
        })
        .on_hover_change(move |s: &mut State, on: bool, tx: &mut Tx| {
            if on { s.card_grow_hover = Some(hover_key.clone()); }
            else if s.card_grow_hover.as_deref() == Some(hover_key.as_str()) { s.card_grow_hover = None; }
            if on_tv() { tx.live_only(); }
        })
        .on_press(move |s: &mut State, tx: &mut Tx| s.open_person(&who, tx))
        .child(photo)
        .child(label(p.name.clone(), if on_tv() { tv_metrics::CONTROL_LABEL_SM } else { 13.0 }, 600.0, c(INK)).truncate().max_w(card_w))
        .child(label(p.role.clone().unwrap_or_default(), if on_tv() { tv_metrics::SMALL_CAPTION } else { 11.0 }, 400.0, c(DIM)).truncate().max_w(card_w));
    // Growth slot like media cards: constant vertical padding (row height never changes, the
    // scaled card paints inside it and cannot clip), horizontal padding only while active —
    // except in a rotating carousel, where every slot reserves the grown width constantly,
    // and on TV, where the slot is focus-independent at the ungrown width and the paint
    // scale grows into the row gap instead (see `media_card`).
    let extra = (card_grow(s) - 1.0).max(0.0);
    let pad_y = (if on_tv() { 119.0 } else { 140.0 }) * extra * 0.5 + 1.0;
    let pad_x = if rotating {
        card_w * extra * 0.5
    } else if still_slots() {
        0.0
    } else if card_grow_pads(s, &key) {
        card_w * extra * 0.5
    } else {
        0.0
    };
    let slot = el().key(format!("{key}-slot")).w(card_w + 2.0 * pad_x)
        .pl(pad_x).pr(pad_x).pt(pad_y).pb(pad_y)
        .motion(rune::Spring::new(0.08, 0.0)).frame_motion(grow_curve);
    let slot = if rotating || on_tv() { slot } else { slot.animate_layout() };
    slot.child(card)
}

/// A cast or crew member: their photo, name, what they're known for and when they were born, the biography, then
/// the titles they're best known for (a press opens one), as the Compose app's PersonScreen has it.
fn person_page(s: &State, card: &Card, page: Option<&PersonPage>, w: f32) -> El {
    // A phone uses the same 16pt inset as every other page (44pt left-only squeezed it).
    let inner = if on_tv() { tv_metrics::PAGE_CONTENT_INSET } else if compact() { 16.0 } else { 44.0 };
    let inset = page_start() + inner;
    let photo = art(s, page.and_then(|p| p.photo.as_deref()).or(card.poster.as_deref()), "w342",
        el().w(if on_tv() { 153.0 } else { 180.0 }).h(if on_tv() { 230.0 } else { 270.0 }).radius(if on_tv() { 12.0 } else { 14.0 }).clip_rounded(if on_tv() { 12.0 } else { 14.0 }).fill(c(0x1B2635)));
    let mut facts = col().grow(1.0).shrink().gap(if on_tv() { 9.0 } else { 10.0 }).max_w(if on_tv() { 646.0 } else { 760.0 })
        .child(label(page.map(|p| p.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| card.title.clone()), if on_tv() { 29.0 } else { 34.0 }, 700.0, c(INK)).wrap());
    let Some(p) = page else {
        return col().w_full().pt(page_header() + if on_tv() { 27.0 } else { 32.0 }).pb(if on_tv() { tv_metrics::PAGE_BOTTOM_PAD } else { 48.0 }).gap(if on_tv() { 20.0 } else { 24.0 })
            .child(row().pl(inset).pr(page_right(inner)).gap(if on_tv() { 24.0 } else { 28.0 }).items_start().child(photo).child(facts.child(label("Loading…", if on_tv() { tv_metrics::BODY } else { 14.0 }, 400.0, c(DIM)))));
    };
    let sub = [p.department.clone(), p.born.clone()].into_iter().flatten().collect::<Vec<_>>().join("  ·  ");
    if !sub.is_empty() { facts = facts.child(label(sub, if on_tv() { tv_metrics::BODY } else { 14.0 }, 500.0, c(DIM)).wrap()); }
    if let Some(bio) = &p.bio {
        // A focus stop, so a TV remote can rest on it; the outside TV ring is
        // its only focus treatment, so resting focus is visible. (Outside, not
        // inner: the label has no internal padding for an inner ring to sit in,
        // and the gaps around it absorb the ring extent.) Desktop gets the
        // standard `.tv()` wash instead of transparent; phone unchanged.
        facts = facts.child(label(bio.chars().take(1400).collect::<String>(), if on_tv() { tv_metrics::BODY } else { 14.0 }, 400.0, white(0.8)).wrap().max_lines(10).key("bio").focusable(true).press_on_return().tv().focus_fill(if on_tv() || compact() { Color::TRANSPARENT } else { white(0.16) }));
    }
    let header = if w - inset < if on_tv() { 442.0 } else { 520.0 } { col().pl(inset).pr(right_pad()).gap(if on_tv() { 15.0 } else { 18.0 }).child(photo).child(facts) }
        else { row().pl(inset).pr(page_right(inner)).gap(if on_tv() { 24.0 } else { 28.0 }).items_start().child(photo).child(facts) };
    let mut body = col().w_full().pt(page_header() + if on_tv() { 27.0 } else { 32.0 }).pb(if on_tv() { tv_metrics::PAGE_BOTTOM_PAD } else { 48.0 }).gap(if on_tv() { 15.0 } else { 18.0 }).child(header);
    if !p.credits.is_empty() {
        body = body.child(section_title("Known for").pl(inset).pr(page_right(inner)).pt(14.0))
            .child(row().w_full().scroll_x().scroll_x_wheel(crate::components::wheel_turns_rows()).scroll_mouse_drag(true).gap(16.0).pl(inset).pr(page_right(inner))
                .children(p.credits.iter().enumerate().map(|(n, r)| ref_card(s, r, format!("known-{n}"), false))));
    }
    body
}

fn ref_card(s: &State, r: &TitleRef, key: String, rotating: bool) -> El {
    let rr = r.clone();
    let meta = [r.year.map(|y| y.to_string()), score_words(s, !r.movie, Some(r.tmdb), r.rating)].into_iter().flatten().collect::<Vec<_>>().join("  ·  ");
    // Same growth slot and wash-free focus treatment as cast_card/media cards (see there).
    let grow_curve = card_grow_curve();
    let focus_key = key.clone();
    let hover_key = key.clone();
    let card_w = if on_tv() { 128.0 } else { 150.0 };
    // TV focus ring on the poster itself (see `cast_card`): flush inside the art
    // box, so it cannot clip at a shelf edge or overlap the next card.
    let poster = art(s, r.poster.as_deref(), "w342", el().w(card_w).h(if on_tv() { 191.0 } else { 225.0 }).radius(if on_tv() { 8.5 } else { 10.0 }).clip_rounded(if on_tv() { 8.5 } else { 10.0 }).fill(c(0x1B2635)));
    let poster = if on_tv() { poster.focus_ring(TV_CARD_RING_W, tv_card_ring_offset(), Color::WHITE) } else { poster };
    let card = col().key(key.clone()).w(card_w).gap(if on_tv() { 5.0 } else { 6.0 }).cursor(Cursor::Pointer)
        .hover_scale(card_grow(s)).hover_motion(grow_curve, grow_curve)
        .focusable(true).press_on_return().no_focus_ring().focus_fill(Color::TRANSPARENT)
        .on_focus_change(move |s: &mut State, on: bool, tx: &mut Tx| {
            if on { s.card_grow_focus = Some(focus_key.clone()); }
            else if s.card_grow_focus.as_deref() == Some(focus_key.as_str()) { s.card_grow_focus = None; }
            // TV slots below are focus-independent, so this changes nothing `view` reads.
            if on_tv() { tx.live_only(); }
        })
        .on_hover_change(move |s: &mut State, on: bool, tx: &mut Tx| {
            if on { s.card_grow_hover = Some(hover_key.clone()); }
            else if s.card_grow_hover.as_deref() == Some(hover_key.as_str()) { s.card_grow_hover = None; }
            if on_tv() { tx.live_only(); }
        })
        .on_press(move |s: &mut State, tx: &mut Tx| s.open_ref(&rr, tx))
        .child(poster)
        .child(label(r.title.clone(), if on_tv() { tv_metrics::CONTROL_LABEL_SM } else { 13.0 }, 600.0, c(INK)).truncate())
        .child(label(meta, if on_tv() { tv_metrics::SMALL_CAPTION } else { 11.0 }, 400.0, c(DIM)));
    let extra = (card_grow(s) - 1.0).max(0.0);
    let pad_y = (if on_tv() { 228.0 } else { 268.0 }) * extra * 0.5 + 1.0;
    // As `cast_card`: rotating slots reserve the grown width constantly; on TV the slot is
    // focus-independent at the ungrown width and the paint scale grows into the row gap.
    let pad_x = if rotating {
        card_w * extra * 0.5
    } else if still_slots() {
        0.0
    } else if card_grow_pads(s, &key) {
        card_w * extra * 0.5
    } else {
        0.0
    };
    let slot = el().key(format!("{key}-slot")).w(card_w + 2.0 * pad_x)
        .pl(pad_x).pr(pad_x).pt(pad_y).pb(pad_y)
        .motion(rune::Spring::new(0.08, 0.0)).frame_motion(grow_curve);
    let slot = if rotating || on_tv() { slot } else { slot.animate_layout() };
    slot.child(card)
}

/// What else there is to know of a title, if anything.
fn about(d: &Details, anime: Option<&anime::Anime>) -> Option<El> {
    let mut rows: Vec<(String, String)> = Vec::new();
    for p in &d.crew { rows.push((p.role.clone().unwrap_or_default(), p.name.clone())); }
    if !d.genres.is_empty() { rows.push(("Genres".into(), d.genres.join(", "))); }
    // An anime's is known to the minute.
    if let Some(n) = d.next_episode.as_ref().filter(|_| anime.is_none_or(|a| a.next.is_none())) { rows.push(("Next episode".into(), n.clone())); }
    rows.extend(anime.map(anime::facts).unwrap_or_default());
    if !d.networks.is_empty() { rows.push(("Networks".into(), d.networks.join(", "))); }
    if let (Some(s), Some(v)) = (d.tmdb_score, d.votes) { rows.push(("TMDB".into(), format!("{s:.1} from {v} votes"))); }
    if rows.is_empty() && d.review.is_none() { return None; }
    // A focus stop of its own, so a TV remote scrolls down to read it; the
    // inner TV ring sits in this column's own padding, so resting focus shows
    // without an outside ring clipping at the page edges. Desktop gets the
    // standard `.tv()` wash instead of transparent; phone unchanged.
    let inset = if on_tv() { tv_metrics::PAGE_CONTENT_INSET } else if compact() { 16.0 } else { 44.0 };
    let mut col_ = col().key("about").gap(if on_tv() { 9.0 } else { 10.0 }).pl(page_start() + inset).pr(page_right(inset)).pt(if on_tv() { 9.0 } else { 10.0 }).focusable(true).press_on_return().tv_inner_ring().focus_fill(if on_tv() || compact() { Color::TRANSPARENT } else { white(0.16) }).child(section_title("About"));
    for (k, v) in rows {
        col_ = col_.child(row().gap(if on_tv() { 14.0 } else { 16.0 }).child(label(k, if on_tv() { tv_metrics::CONTROL_LABEL_SM } else { 13.0 }, 500.0, c(DIM)).w(if compact() { 96.0 } else if on_tv() { 119.0 } else { 140.0 })).child(label(v, if on_tv() { tv_metrics::CONTROL_LABEL_SM } else { 13.0 }, 400.0, c(INK)).wrap().max_w(if on_tv() { 595.0 } else { 700.0 }).grow(1.0).shrink()));
    }
    if let Some(r) = &d.review {
        col_ = col_.child(col().gap(if on_tv() { 7.0 } else { 8.0 }).mt(if on_tv() { 7.0 } else { 8.0 }).padding(if on_tv() { 15.0 } else { 18.0 }).radius(if on_tv() { 12.0 } else { 14.0 }).fill(white(0.06)).max_w(if on_tv() { 697.0 } else { 820.0 })
            .child(label(format!("{}{}", r.author, r.rating.map(|x| format!("  ·  ★ {x:.0}/10")).unwrap_or_default()), if on_tv() { tv_metrics::CONTROL_LABEL_SM } else { 13.0 }, 600.0, c(INK)))
            .child(label(r.text.chars().take(900).collect::<String>(), if on_tv() { tv_metrics::CONTROL_LABEL_SM } else { 13.0 }, 400.0, white(0.78)).wrap().max_lines(8)));
    }
    Some(col_)
}

// ---- the player --------------------------------------------------------------------------------------------------

pub(crate) fn clock_text(t: f64) -> String {
    let t = t.max(0.0) as i64;
    if t >= 3600 { format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60) } else { format!("{}:{:02}", t / 60, t % 60) }
}

/// Width (pt) a single clock label needs (current or remaining time on the phone's inline
/// scrub row): per-character overestimates like `player_time_width`, without its reserved
/// 6pt padding or the VOD slash pair.
fn clock_text_width(text: &str, size: f32) -> f32 {
    let em: f32 = text
        .chars()
        .map(|c| match c {
            '0'..='9' => 0.68,
            ':' => 0.34,
            '-' => 0.42,
            ' ' => 0.32,
            '●' => 1.0,
            _ => 0.62,
        })
        .sum();
    ((em * size) * 2.0).ceil() / 2.0 + 2.0
}

/// The phone player's sizes on the desktop's two rows: 44pt touch targets, 8pt apart.
const PHONE_BTN: f32 = TOUCH;
const PHONE_BOTTOM_PAD: f32 = 12.0;
const PHONE_ROW_GAP: f32 = 8.0;
/// The TV row's labelled More pill.

/// The transport row's time text: `elapsed / duration` for VOD (an unknown duration
/// reads as `0:00` from `clock_text`, as before) and the live badge for a live stream.
fn player_time_text(at: f64, dur: f64, live: bool) -> String {
    if live {
        "● Live −00:00".to_string()
    } else {
        format!("{} / {}", clock_text(at), clock_text(dur))
    }
}

/// Width (pt) the time text must be *reserved* at `size`, including its 6pt left
/// padding in the row. Per-character em widths are deliberate overestimates for the
/// proportional font at these sizes (digits are the widest glyphs the format can
/// produce, at 0.68em; colons, spaces and the slash are narrow), rounded up to the
/// next half point, so the reserve covers every digit string `clock_text` can emit
/// for the same character count — `14:50 / 46:33` reserves 92pt at the 12pt TV size
/// against ~83pt measured, and each extra hour digit on both sides adds its width
/// on both sides. The label is given exactly this width with no shrink (see the
/// time label in `player`), so flex can never trade digits for space.
fn player_time_width(text: &str, size: f32) -> f32 {
    let em: f32 = text
        .chars()
        .map(|c| match c {
            '0'..='9' => 0.68,
            ':' => 0.34,
            '/' => 0.38,
            ' ' => 0.32,
            '●' => 1.0,
            _ => 0.62,
        })
        .sum();
    ((em * size + 6.0) * 2.0).ceil() / 2.0
}

/// What the Play/Pause pill says. Where it failed, pressing it tries again (`Play::toggle`), and while the ring turns there
/// is nothing to play yet.
fn pause_face(failed: bool, playing: bool, waiting: bool) -> (Option<&'static rune::Icon>, &'static str) {
    if failed { (Some(&icons::RETRY), "Retry") } else if playing { (Some(&icons::PAUSE), "Pause") }
    else if waiting { (None, "Loading") } else { (Some(&icons::PLAY), "Play") }
}

/// Widest TV Play/Pause pill in the row: the "Pause" label at the TV pill tokens
/// (22pt icon, 6pt gap, 13.5pt label, 12/17pt side padding, border) measures 97pt.
const PLAYER_TV_PAUSE_W: f32 = 97.0;
/// Extra width of the labelled sleep pill ("90 min" worst case) over its 41pt circle.
const PLAYER_TV_SLEEP_EXTRA_W: f32 = 44.0;
/// Worst-case TV transport row at the native tokens: the Play pill, eleven 41pt
/// circles (rewind, forward, next, mute, devices, audio, speed, sources, episodes,
/// sleep, aspect), the volume slider, the reserved time text, 14 inter-item gaps,
/// and the sleep pill's labelled extra. Every conditional control is present, so
/// this is the row `player_row_density` must fit one line at the designed width.
fn player_tv_worst_row(time_w: f32, gap: f32) -> f32 {
    PLAYER_TV_PAUSE_W + 11.0 * tv_metrics::PLAYER_BTN + tv_metrics::PLAYER_VOLUME_W + time_w + 14.0 * gap + PLAYER_TV_SLEEP_EXTRA_W
}

/// Bottom transport-row density for the usable width `bar_w` (the player width minus its
/// horizontal padding, in native points) and the reserved time-text width `time_w`
/// (see `player_time_width`). On TV the row is sized by the `tv_metrics` player tokens
/// (41pt buttons, 5pt gap at the designed 960pt width: bar_w = 878 inside the 41pt TV
/// side insets), and the full VOD row (Play pill, ±10 s, Next, Mute, volume slider,
/// time, Devices, Audio & subtitles, Speed, Sources, Episodes, Sleep, Aspect) fits it
/// without wrapping (see the `player_row_tests` worst cases below). The TV gap is the
/// widest of 5 / 4 / 3.5pt whose worst-case row — reserved time text included — still
/// fits `bar_w`, so a long duration (each hour digit widens both sides of the time
/// text) tightens the gaps instead of clipping digits; the 3.5pt floor is flush with
/// the focus ring's extent, as in the narrow tier. Below the narrow threshold (or
/// when even the tightest gap cannot fit an absurd duration) the secondary controls
/// (time text, Devices, Speed, Sources/Episodes, Sleep) drop out and the core
/// transport shrinks to fit one row. Returns `(btn, gap, show_secondary)`.
fn player_row_density(bar_w: f32, tv: bool, phone: bool, time_w: f32) -> (f32, f32, bool) {
    if tv && bar_w < tv_metrics::PLAYER_NARROW_W {
        (tv_metrics::PLAYER_BTN_SM, tv_metrics::PLAYER_GAP_SM, false)
    } else if tv {
        for gap in [tv_metrics::PLAYER_GAP, 4.0, tv_metrics::PLAYER_GAP_SM] {
            if player_tv_worst_row(time_w, gap) <= bar_w {
                return (tv_metrics::PLAYER_BTN, gap, true);
            }
        }
        (tv_metrics::PLAYER_BTN_SM, tv_metrics::PLAYER_GAP_SM, false)
    } else if phone {
        // Whatever doesn't fit goes behind More (desktop_dense_plan).
        (PHONE_BTN, PHONE_ROW_GAP, true)
    } else if bar_w < 560.0 {
        (36.0, 4.0, false)
    } else {
        (44.0, 10.0, true)
    }
}

/// Slider fraction for `volume` under an engine ceiling `max` (2.0 where boost
/// exists, 1.0 on Android): the track always spans the engine's real range, so
/// at max 1.0 the whole track is 0..100% and there is no dead boost half.
fn volume_fraction(volume: f32, max: f32) -> f32 {
    if max.is_finite() && max > 0.0 { (volume / max).clamp(0.0, 1.0) } else { 0.0 }
}

/// The volume a slider fraction `frac` (0..1 of the track) targets under `max`.
fn volume_from_fraction(frac: f32, max: f32) -> f32 {
    if max.is_finite() && max > 0.0 { frac.clamp(0.0, 1.0) * max } else { 0.0 }
}

/// Volume-slider geometry for `frac` (0..1 of the engine's volume range): returns
/// `(track_x, track_w, knob_x, fill_w)` inside a `vw`-wide slider. The knob is a
/// logical 10pt box drawn with `group_scale(1.5)` on TV, so its *visual* size is
/// 15pt there and 10pt elsewhere; the track is inset by the visual half-knob on
/// both sides and the knob centre travels only between those insets. The knob
/// therefore stays fully inside the slider at both ends (the old centre-at-`frac`
/// mapping put half the scaled knob past the parent edge at 0% and 200%), and the
/// fill ends exactly under the knob centre. `knob_x` is the pin for the logical
/// 10pt box (centre minus its logical half).
fn volume_slider_geometry(vw: f32, frac: f32, tv: bool) -> (f32, f32, f32, f32) {
    let frac = frac.clamp(0.0, 1.0);
    let knob: f32 = 10.0;
    let visual: f32 = knob * if tv { 1.5 } else { 1.0 };
    let half: f32 = (visual / 2.0).min(vw.max(0.0) / 2.0);
    let track_w = (vw - 2.0 * half).max(0.0);
    let centre = half + frac * track_w;
    (half, track_w, centre - knob / 2.0, track_w * frac)
}

/// Whether the volume slider is a keyboard/Dpad focus stop: never, on any form
/// factor. As a focus stop it trapped Left/Right — the key handler consumed them
/// to adjust volume (lib.rs `Some("volume-slider")`) instead of moving focus, so
/// the Dpad could not traverse past it from the mute button to the controls on
/// its right. It stays a pointer/touch drag control and a level indicator
/// (on TV the remote's own volume keys drive the system volume); directional
/// focus skips straight from Mute to the next focusable control.
fn volume_slider_focusable(_tv: bool) -> bool { false }

#[cfg(test)]
mod player_row_tests {
    use super::{player_controls_fit, player_row_density, player_time_text, player_time_width, player_tv_worst_row, tv_metrics, volume_fraction, volume_from_fraction, volume_slider_focusable, volume_slider_geometry};

    #[test]
    fn player_controls_fit_hides_only_small_windows() {
        assert!(player_controls_fit(400.0, 299.0));
        assert!(player_controls_fit(399.0, 300.0));
        assert!(player_controls_fit(960.0, 540.0));
        assert!(!player_controls_fit(399.0, 299.0));
        assert!(!player_controls_fit(320.0, 180.0));
    }

    #[test]
    fn tv_row_fits_the_native_960pt_bar_without_wrapping() {
        // Fire TV at native scale: 960x540pt logical (1920x1080 physical), 41pt TV
        // padding each side (immersive, no safe inset) -> bar_w = 878.
        let bar_w = 960.0 - 2.0 * tv_metrics::PLAYER_PAD_X;
        assert_eq!(bar_w, 878.0);
        // The reported clip: "14:50 / 46:33" at the 12pt TV time size reserves 92pt
        // (8 digits, 2 colons, 2 spaces, a slash, plus the 6pt left pad).
        let text = player_time_text(890.0, 2793.0, false);
        assert_eq!(text, "14:50 / 46:33");
        let time_w = player_time_width(&text, tv_metrics::PLAYER_TIME);
        assert_eq!(time_w, 92.0);
        let (btn, gap, secondary) = player_row_density(bar_w, true, false, time_w);
        assert_eq!((btn, gap, secondary), (tv_metrics::PLAYER_BTN, tv_metrics::PLAYER_GAP, true));
        // Worst-case VOD row (see player_tv_worst_row): 97pt Pause pill, eleven 41pt
        // circles, the 88pt volume slider, the 92pt reserved time text, 14 gaps at
        // 5pt and the labelled sleep pill's extra 44pt over its circle: 842pt in the
        // 878pt bar, spacer to nothing still leaving 36pt of slack.
        let worst = player_tv_worst_row(time_w, gap);
        assert_eq!(worst, 842.0);
        assert!(worst < bar_w, "worst-case row {worst}pt must fit bar {bar_w}pt");
    }

    #[test]
    fn tv_row_gap_tightens_for_long_durations_instead_of_clipping_time() {
        let bar_w = 960.0 - 2.0 * tv_metrics::PLAYER_PAD_X;
        // Over an hour both sides carry an hour digit: 116.5pt reserved, still the
        // full 5pt gap (97 + 451 + 88 + 116.5 + 70 + 44 = 866.5pt <= 878pt).
        let text = player_time_text(5033.0, 6393.0, false);
        assert_eq!(text, "1:23:53 / 1:46:33");
        let time_w = player_time_width(&text, tv_metrics::PLAYER_TIME);
        assert_eq!(time_w, 116.5);
        assert_eq!(player_row_density(bar_w, true, false, time_w), (tv_metrics::PLAYER_BTN, tv_metrics::PLAYER_GAP, true));
        assert!(player_tv_worst_row(time_w, tv_metrics::PLAYER_GAP) <= bar_w);
        // Ten hours and over: 132.5pt reserved overflows the bar at a 5pt gap
        // (882.5pt) but fits at 4pt (868.5pt), so the gap tightens and the time
        // text keeps every digit.
        let text = player_time_text(36_000.0, 36_000.0, false);
        assert_eq!(text, "10:00:00 / 10:00:00");
        let time_w = player_time_width(&text, tv_metrics::PLAYER_TIME);
        assert_eq!(time_w, 132.5);
        assert!(player_tv_worst_row(time_w, tv_metrics::PLAYER_GAP) > bar_w);
        assert_eq!(player_row_density(bar_w, true, false, time_w), (tv_metrics::PLAYER_BTN, 4.0, true));
        assert!(player_tv_worst_row(time_w, 4.0) <= bar_w);
        // A hundred hours (both sides three hour digits): 149pt reserved fits only
        // at the 3.5pt floor gap, exactly flush with the 878pt bar.
        let text = player_time_text(360_000.0, 360_000.0, false);
        assert_eq!(text, "100:00:00 / 100:00:00");
        let time_w = player_time_width(&text, tv_metrics::PLAYER_TIME);
        assert_eq!(time_w, 149.0);
        assert_eq!(player_row_density(bar_w, true, false, time_w), (tv_metrics::PLAYER_BTN, tv_metrics::PLAYER_GAP_SM, true));
        assert!(player_tv_worst_row(time_w, tv_metrics::PLAYER_GAP_SM) <= bar_w);
        // Beyond any real duration (a thousand hours) even the tightest gap cannot
        // fit the row, so secondaries drop out rather than clipping digits.
        let text = player_time_text(3_600_000.0, 3_600_000.0, false);
        let time_w = player_time_width(&text, tv_metrics::PLAYER_TIME);
        assert_eq!(player_row_density(bar_w, true, false, time_w), (tv_metrics::PLAYER_BTN_SM, tv_metrics::PLAYER_GAP_SM, false));
    }

    #[test]
    fn live_and_unknown_duration_time_texts_reserve_their_own_width() {
        let bar_w = 960.0 - 2.0 * tv_metrics::PLAYER_PAD_X;
        // Live: the badge replaces the times, with room for how far behind it is.
        assert_eq!(player_time_text(890.0, 0.0, true), "● Live −00:00");
        let time_w = player_time_width("● Live −00:00", tv_metrics::PLAYER_TIME);
        assert_eq!(time_w, 100.0);
        assert_eq!(player_row_density(bar_w, true, false, time_w), (tv_metrics::PLAYER_BTN, tv_metrics::PLAYER_GAP, true));
        // Unknown VOD duration: clock_text(0) as before, reserved like any MM:SS pair
        // (7 digits here, one fewer than a two-digit minute count on the right).
        assert_eq!(player_time_text(890.0, 0.0, false), "14:50 / 0:00");
        assert_eq!(player_time_width("14:50 / 0:00", tv_metrics::PLAYER_TIME), 84.0);
    }

    #[test]
    fn narrow_and_phone_tiers_shrink_instead_of_wrapping() {
        // The time width only drives the TV wide tier; the other tiers are unchanged.
        let time_w = 92.0;
        // Portrait phone: ~360pt wide, 16pt padding each side, no secondary controls.
        assert_eq!(player_row_density(328.0, false, true, time_w), (44.0, 8.0, true));
        // TV below the narrow threshold drops secondaries at the small token sizes.
        assert_eq!(player_row_density(400.0, true, false, time_w), (tv_metrics::PLAYER_BTN_SM, tv_metrics::PLAYER_GAP_SM, false));
        // Landscape phone (short): full row at phone sizes.
        assert_eq!(player_row_density(768.0, false, true, time_w), (44.0, 8.0, true));
        // Desktop window: unchanged sizes.
        assert_eq!(player_row_density(1200.0, false, false, time_w), (44.0, 10.0, true));
    }

    #[test]
    fn volume_knob_stays_inside_the_slider_at_every_volume() {
        // (slider width, TV group_scale, visual knob size): TV 88pt with the 10pt
        // logical knob scaled 1.5x to 15pt; phone/desktop 110pt unscaled.
        for (vw, tv, visual) in [(tv_metrics::PLAYER_VOLUME_W, true, 15.0), (110.0, false, 10.0)] {
            for frac in [0.0, 0.25, 0.5, 0.75, 1.0] {
                let (track_x, track_w, knob_x, fill_w) = volume_slider_geometry(vw, frac, tv);
                // The logical pin centres the scaled knob: visual box is centred on it.
                let centre = knob_x + 5.0;
                assert!(centre - visual / 2.0 >= 0.0, "knob left past slider at frac {frac}");
                assert!(centre + visual / 2.0 <= vw, "knob right past slider at frac {frac}");
                // Fill ends under the knob centre; the track spans centre-to-centre
                // travel, so its midpoint (the 100% tick) stays the slider midpoint.
                assert_eq!(track_x + fill_w, centre);
                assert_eq!(track_x + track_w / 2.0, vw / 2.0);
            }
            // Flush with the slider ends at both extremes: no overflow, no clipping gap.
            assert_eq!(volume_slider_geometry(vw, 0.0, tv).2 + 5.0 - visual / 2.0, 0.0);
            assert_eq!(volume_slider_geometry(vw, 1.0, tv).2 + 5.0 + visual / 2.0, vw);
            // Out-of-range fractions clamp to the same ends.
            assert_eq!(volume_slider_geometry(vw, -0.5, tv), volume_slider_geometry(vw, 0.0, tv));
            assert_eq!(volume_slider_geometry(vw, 1.5, tv), volume_slider_geometry(vw, 1.0, tv));
        }
    }

    #[test]
    fn volume_fraction_spans_the_engine_range_without_a_dead_boost_half() {
        // Boost engine (Windows, max 2.0): 100% is the track midpoint, 200% the end.
        assert_eq!(volume_fraction(1.0, 2.0), 0.5);
        assert_eq!(volume_fraction(2.0, 2.0), 1.0);
        assert_eq!(volume_from_fraction(1.0, 2.0), 2.0);
        // Capped engine (Android exo/mpv, max 1.0): 100% is the end, and a volume
        // persisted above the cap saturates there instead of looking like boost.
        assert_eq!(volume_fraction(1.0, 1.0), 1.0);
        assert_eq!(volume_fraction(1.5, 1.0), 1.0);
        assert_eq!(volume_from_fraction(1.0, 1.0), 1.0);
        assert_eq!(volume_from_fraction(0.5, 1.0), 0.5);
        // Out-of-range inputs clamp to the same ends.
        assert_eq!(volume_fraction(-0.5, 2.0), 0.0);
        assert_eq!(volume_from_fraction(1.5, 1.0), 1.0);
        assert_eq!(volume_fraction(1.0, 0.0), 0.0);
    }

    #[test]
    fn volume_slider_is_never_a_focus_stop() {
        // Regression pin for the Dpad trap: as a focus stop the slider consumed
        // Left/Right to adjust volume, so directional focus could not pass it
        // from the mute button to the controls on its right. The slider element
        // is built with `.focusable(volume_slider_focusable(tv))`, so this pins
        // the policy the traversal actually uses on TV and off it alike.
        assert!(!volume_slider_focusable(true));
        assert!(!volume_slider_focusable(false));
    }
}

#[cfg(test)]
mod viewport_tests {
    use super::{browse_viewport_top, tv_metrics};

    #[test]
    fn pages_scroll_behind_their_header_all_but_the_guide() {
        // TV: the page pads by the bar inside its content, and scrolls up behind it.
        assert_eq!(browse_viewport_top(tv_metrics::TOPBAR_BAR_H, tv_metrics::TOPBAR_BAR_H, false), 0.0);
        // Phone: header pad inside the content, viewport at the window top.
        assert_eq!(browse_viewport_top(64.0, 64.0, false), 0.0);
        // Desktop Live guide: viewport below the desktop header, no page pad.
        assert_eq!(browse_viewport_top(56.0, 0.0, false), 56.0);
        // Every other desktop page scrolls from the window top behind the header.
        assert_eq!(browse_viewport_top(56.0, 0.0, true), 0.0);
    }
}

#[cfg(test)]
mod network_logo_tests {
    use super::*;
    use crate::{first_state, prefs, ImageSlot};

    /// The first title found, as its page and as a card have it.
    fn both(s: &State, _: &mut Cx<State>) -> El {
        let card = &s.results.as_ref().unwrap()[0];
        col().size(400.0, 200.0).gap(60.0).child(title_badges(s, card, None, None, 400.0, false)).child(el().size(200.0, 60.0).child(network_quality_pill(s, card, 0.0, "t").unwrap()))
    }

    /// In white, a logo with nothing see-through in it is a plain white box: it shows as it is, on a card and on its title's page.
    #[test]
    fn a_solid_network_logo_is_never_a_white_box() {
        let png = |solid: bool, alpha: bool| {
            let img = ::image::RgbaImage::from_fn(154, 77, |x, _| ::image::Rgba([220, 20, 30, if solid || x % 20 < 8 { 255 } else { 0 }]));
            let mut out = std::io::Cursor::new(Vec::new());
            let img = ::image::DynamicImage::ImageRgba8(img);
            let img = if alpha { img } else { ::image::DynamicImage::ImageRgb8(img.to_rgb8()) };
            img.write_to(&mut out, ::image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        for (name, bytes, white) in [("clear", png(false, true), true), ("full", png(true, true), false), ("rgb", png(true, false), false)] {
            let card = Card { key: "show:1".into(), title: "Show".into(), show: true, quality: 400, network: Some("Net".into()), network_logo: Some(format!("/{name}-logo.png")), ..Default::default() };
            let url = net::image(card.network_logo.as_ref().unwrap(), "w154");
            net::note_solid_logo(&url, &bytes);
            let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
            let image = cache.load(bytes);
            image.wait().unwrap();
            let app = rune::App::new(rune::AppSpec::without_init("t", (400.0, 200.0), crate::ui::view));
            let mut s = first_state(app.handle(), prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
            s.images.slots.borrow_mut().insert(url, ImageSlot { image: Some(image), prev: None, used: 0, generation: 0, epoch: 0, retry_at: None, retries: 0, priority: net::ImagePriority::Visible, token: 0 });
            s.results = Some(vec![card]);
            let mut rt = rune::Runtime::new(s, both, (400.0, 200.0), rune::Env::new(true, 1.5));
            for _ in 0..40 { rt.frame(1.0 / 60.0); }
            let logos: Vec<bool> = rt.core().instances.iter().filter(|i| i.kind() == Some(rune::render::Kind::Image)).map(|i| i.fill[0] > 0.5).collect();
            assert_eq!(logos, [white, white], "{name}: drawn in white");
        }
    }
}

#[cfg(test)]
mod focus_ring_tests {
    use super::{
        TV_CARD_RING_DARK_W, TV_CARD_RING_W, TV_CHIP_RADIUS, TV_FOCUS_RING_GAP, TV_FOCUS_RING_W, TV_RING_ROW_PY,
        tv_card_dark_ring_offset, tv_card_ring_offset, tv_metrics,
    };

    #[test]
    fn control_ring_extent_fits_the_native_tv_gaps() {
        // Outside extent = gap + width past the control's box. It must fit the gaps that
        // surround focused controls at native scale without reaching a neighbour: the
        // player's 5pt row gap (3.5pt even in the narrow tier, flush), the 7pt segmented
        // and keyboard gaps, and the settings row's 14pt horizontal padding.
        let extent = TV_FOCUS_RING_GAP + TV_FOCUS_RING_W;
        assert_eq!(extent, 3.5);
        assert!(extent <= tv_metrics::PLAYER_GAP);
        assert!(extent <= tv_metrics::PLAYER_GAP_SM);
        assert!(extent <= tv_metrics::SEG_CHIP_GAP);
        assert!(extent <= 7.0, "keyboard/context-menu row gaps are 7pt");
        assert!(extent < tv_metrics::PLAYER_PAD_X, "end buttons keep their ring inside the 41pt player inset");
    }

    #[test]
    fn card_ring_is_flush_inside_the_art_with_an_adjacent_dark_line() {
        // White band: outer edge flush with the art box (offset + width == 0), so it sits
        // inside the card at every growth setting and can never clip at a shelf edge.
        assert_eq!(tv_card_ring_offset() + TV_CARD_RING_W, 0.0);
        // Dark line: its outer edge meets the white band's inner edge (no art showing
        // between them), and the pair spans 4pt inside the art edge at native scale.
        assert_eq!(tv_card_dark_ring_offset() + TV_CARD_RING_DARK_W, tv_card_ring_offset());
        assert_eq!(-tv_card_dark_ring_offset(), TV_CARD_RING_W + TV_CARD_RING_DARK_W);
        // Concentric inner radii at the native card tokens stay positive: the white band's
        // inner corner follows the card radius shrunk by the band width.
        assert_eq!(tv_metrics::CARD_RADIUS - TV_CARD_RING_W, 4.0);
        assert_eq!(tv_metrics::CARD_RADIUS_WIDE - TV_CARD_RING_W, 5.5);
    }

    #[test]
    fn scroll_row_clearance_keeps_outside_rings_inside_the_clip() {
        // Library filter row (scroll_x, gap 8, chips/dropdowns/toggles 41pt tall on TV):
        // the row reserves TV_RING_ROW_PY above and below its chips, so a focused chip's
        // outside ring (extent 3.5pt past its box) sits 1pt inside the row's top and
        // bottom clip edges instead of being clipped to its left/right bars. The same
        // extent fits the row's 8pt inter-chip gap horizontally.
        let extent = TV_FOCUS_RING_GAP + TV_FOCUS_RING_W;
        assert_eq!(TV_RING_ROW_PY - extent, 1.0);
        assert_eq!(tv_metrics::CHIP_H + 2.0 * TV_RING_ROW_PY, 50.0);
        assert!(extent <= 8.0, "library filter row gap is 8pt");
        // The filter toggle carries the neighbouring chips' shared 20pt pill radius
        // (TV_CHIP_RADIUS, used by chip/chip_count/filter_toggle alike), so its focused
        // wash and outside ring are concentric with theirs at the 41pt chip height.
        assert_eq!(tv_metrics::CHIP_H, 41.0);
        assert_eq!(TV_CHIP_RADIUS, 20.0);
        assert!(2.0 * TV_CHIP_RADIUS <= tv_metrics::CHIP_H, "chip radius stays pill-shaped at CHIP_H");
    }

    #[test]
    fn toggle_ring_extent_fits_inside_the_outer_hit_box() {
        // The TV toggle's ring is drawn on the track child: horizontal air around the track
        // inside the 48pt outer box is (48 - 37) / 2 = 5.5pt, vertical (41 - 22) / 2 = 9.5pt.
        let extent = TV_FOCUS_RING_GAP + TV_FOCUS_RING_W;
        assert!(extent <= (tv_metrics::TOGGLE_OUTER_W - tv_metrics::TOGGLE_TRACK_W) / 2.0);
        assert!(extent <= (tv_metrics::TOGGLE_OUTER_H - tv_metrics::TOGGLE_TRACK_H) / 2.0);
    }
}

/// The player's round button: Compose's over-video plain white .20 fill, no sheen, rim or
/// backdrop blur (blurring live 4K video each frame costs too much).
/// The player's one material: every button and pill over the picture.
fn player_glass(e: El) -> El { e.fill(white(0.20)).hover_fill(white(0.32)).border(1.0, white(0.18)) }

/// The same material for the player's popovers and sheets: `player_glass` over a shade that keeps text readable,
/// as one colour. Over a dark picture it is exactly the buttons' grey. (Android's picture is a surface under this
/// app's own, so there is nothing here to blur.)
pub(crate) fn player_panel(e: El) -> El { e.fill(c(0x404040).alpha(0.80)).border(1.0, white(0.18)) }

/// A sheet other pages share: over a phone's picture the player's material, elsewhere the usual glass.
pub(crate) fn sheet_glass(s: &State, e: El, sigma: f32, tint: f32) -> El {
    if s.play.is_some() && phone_layout() { player_panel(e) } else { glass_sheet(e, sigma, tint) }
}

fn player_circle(i: &'static rune::Icon, help: &str, size: f32) -> El {
    player_glass(el().size(size, size).radius(size / 2.0).center())
        .cursor(Cursor::Pointer).help(help).tv()
        .child(icon(i, size * 0.46).color(c(0xF2F2F2)))
}

// Conservative desktop dense-row reserves (measured label pills plus margin, so a different
// font hint/metrics cannot tip the row into overflow/wrap).
const DESKTOP_PAUSE_W: f32 = 124.0;
const DESKTOP_VOLUME_W: f32 = 110.0;
const DESKTOP_TRACK_PILL_W: f32 = 216.0;
const DESKTOP_SLEEP_EXTRA_W: f32 = 64.0;
const DESKTOP_DENSE_OVERFLOW_MORE_W: f32 = 84.0;

/// Which desktop dense-row controls remain directly on the second (controls) row. Desktop
/// always keeps the two-row chrome (`seek` above the controls); overflow controls are replaced
/// by the More pill on that same controls row and stay available in the More sheet. A phone uses
/// the same rows with play/pause and the ten-second skips in the middle of the picture instead.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct DesktopDensePlan {
    /// Play/pause is in this row, not in the middle of the picture.
    pause: bool,
    skips: bool,
    next: bool,
    mute: bool,
    time: bool,
    volume: bool,
    devices: bool,
    tracks: bool,
    tracks_label: bool,
    speed: bool,
    sources: bool,
    episodes: bool,
    sleep: bool,
    aspect: bool,
    fullscreen: bool,
    pip: bool,
    /// Watch alongside fits directly on the toolbar (only a computer's toolbar draws it).
    alongside: bool,
    /// Watch together sits in the bottom row beside Devices only when it fits beside every control planned without it;
    /// otherwise it is behind More if the row already has it, else on the devices sheet when there is one.
    room: bool,
    more: bool,
    more_label: bool,
}

/// Conservative one-row width for `plan` using the same child sequence widths and gaps the
/// desktop dense row builds (Pause pill, optional controls, flexible spacer, More pill).
fn desktop_dense_plan_width(
    plan: &DesktopDensePlan,
    btn: f32,
    gap: f32,
    time_w: f32,
    sleep_active: bool,
) -> f32 {
    let (mut width, mut children) = if plan.pause { (DESKTOP_PAUSE_W, 1.0f32) } else { (0.0, 0.0) };
    if plan.skips {
        width += btn * 2.0;
        children += 2.0;
    }
    if plan.next { width += btn; children += 1.0; }
    if plan.mute { width += btn; children += 1.0; }
    if plan.volume { width += DESKTOP_VOLUME_W; children += 1.0; }
    if plan.time { width += time_w + 6.0; children += 1.0; }
    children += 1.0; // flexible spacer (width 0, still a gap)
    if plan.devices { width += btn; children += 1.0; }
    if plan.tracks { width += if plan.tracks_label { DESKTOP_TRACK_PILL_W } else { btn }; children += 1.0; }
    if plan.speed { width += btn; children += 1.0; }
    if plan.sources { width += btn; children += 1.0; }
    if plan.episodes { width += btn; children += 1.0; }
    if plan.sleep { width += if sleep_active { btn + DESKTOP_SLEEP_EXTRA_W } else { btn }; children += 1.0; }
    if plan.aspect { width += btn; children += 1.0; }
    if plan.fullscreen { width += btn; children += 1.0; }
    if plan.pip { width += btn; children += 1.0; }
    if plan.alongside { width += btn; children += 1.0; }
    if plan.room { width += btn; children += 1.0; }
    if plan.more { width += if plan.more_label { DESKTOP_DENSE_OVERFLOW_MORE_W } else { btn }; children += 1.0; }
    width + gap * (children - 1.0).max(0.0)
}

#[cfg(test)]
thread_local! { static DENSE_PLANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// How many times the player's control row was planned since the last call.
#[cfg(test)]
pub(crate) fn take_dense_plans() -> usize { DENSE_PLANS.with(|c| c.replace(0)) }

/// Fits all applicable desktop dense controls if they fit with room; otherwise keeps the
/// highest-priority core controls, replaces the rest with a More pill, and guarantees the
/// modelled row fits `bar_w` (no wrap to a third line). The More sheet behind the pill carries
/// every collapsed control.
#[allow(clippy::too_many_arguments)]
fn desktop_dense_plan(
    bar_w: f32,
    btn: f32,
    gap: f32,
    time_w: f32,
    compact: bool,
    row_secondary: bool,
    live: bool,
    has_next: bool,
    has_video: bool,
    has_tmdb: bool,
    is_show: bool,
    embedded: bool,
    fullscreen: bool,
    sleep_active: bool,
    // A phone: the transport is in the middle of the picture.
    centre: bool,
    pip: bool,
    // A TV: no volume slider, and icons before anything goes behind More.
    tv: bool,
    // Muted, or turned down in the app.
    quiet: bool,
    // A live stream that can be gone back in.
    rewinds: bool,
    // Watch alongside is offered for this picture.
    alongside: bool,
) -> DesktopDensePlan {
    #[cfg(test)]
    DENSE_PLANS.with(|c| c.set(c.get() + 1));
    let labels = row_secondary && !compact;
    let skips = (!live || rewinds) && !centre;
    let direct_alongside = alongside && !centre && !tv;
    let more_for_alongside = alongside && (centre || tv);
    let all = DesktopDensePlan {
        pause: !centre,
        skips,
        next: has_next,
        mute: !tv || quiet,
        time: row_secondary,
        volume: !compact && !tv,
        devices: embedded && row_secondary,
        tracks: has_video,
        tracks_label: has_video && labels,
        speed: has_video && row_secondary,
        // Of a film or an episode its sources, of a live game or channel its streams.
        sources: has_tmdb && row_secondary,
        // Of a show its episodes, of a live stream what else is on.
        episodes: (has_tmdb || live) && is_show && row_secondary,
        sleep: row_secondary,
        aspect: true,
        fullscreen,
        pip,
        alongside: direct_alongside,
        room: false,
        more: more_for_alongside,
        more_label: more_for_alongside && bar_w >= 480.0,
    };
    let width_of = |p: &DesktopDensePlan| desktop_dense_plan_width(p, btn, gap, time_w, sleep_active);
    // Watch together gets the last place: it never moves or pushes out a control already in the row. If the row needs
    // More anyway, More carries it; if the Devices button is there, the devices sheet is its place (devices/view.rs).
    // With neither, fall through to the More plan so the button is still reachable.
    let with_room = |p: DesktopDensePlan| {
        let with = DesktopDensePlan { room: true, ..p };
        if width_of(&with) <= bar_w { return Some(with); }
        (p.more || p.devices).then_some(p)
    };
    if width_of(&all) <= bar_w {
        if let Some(p) = with_room(all) { return p; }
    }
    let icons = DesktopDensePlan { tracks_label: false, ..all };
    if tv && width_of(&icons) <= bar_w {
        if let Some(p) = with_room(icons) { return p; }
    }

    let mut picked = DesktopDensePlan { pause: !centre, more: true, more_label: bar_w >= 480.0, ..Default::default() };
    // Priority for what stays direct when room runs out: position/time, transport, then right
    // side secondary controls. Visual/DOM order remains the fixed order built below.
    macro_rules! enable {
        ($field:ident = $value:expr) => {{
            let before = picked;
            picked.$field = $value;
            if width_of(&picked) > bar_w { picked = before; }
        }};
    }
    enable!(time = row_secondary);
    enable!(skips = skips);
    // A phone has volume keys, so there the sound button is the first to give way.
    enable!(mute = !centre && (!tv || quiet));
    enable!(next = has_next);
    enable!(aspect = true);
    enable!(fullscreen = fullscreen);
    enable!(volume = !compact && !tv);
    if has_video {
        let before = picked;
        picked.tracks = true;
        picked.tracks_label = labels;
        if width_of(&picked) > bar_w {
            picked.tracks_label = false;
            if width_of(&picked) > bar_w { picked = before; }
        }
    }
    enable!(speed = has_video && row_secondary);
    enable!(devices = embedded && row_secondary);
    enable!(sources = has_tmdb && row_secondary);
    enable!(episodes = (has_tmdb || live) && is_show && row_secondary);
    enable!(sleep = row_secondary);
    enable!(pip = pip);
    enable!(mute = !tv || quiet);
    enable!(alongside = direct_alongside);
    with_room(picked).unwrap_or(picked)
}

#[cfg(test)]
mod desktop_player_tests {
    use super::{desktop_dense_plan, desktop_dense_plan_width, DesktopDensePlan};

    #[test]
    fn wide_desktop_keeps_full_dense_controls_without_more() {
        let full = desktop_dense_plan(1544.0, 44.0, 10.0, 110.5, false, true, false, true, true, true, false, true, true, false, false, false, false, false, false, false);
        assert!(!full.more);
        assert!(full.skips && full.next && full.mute && full.volume && full.time);
        assert!(full.devices && full.tracks && full.tracks_label && full.speed);
        assert!(full.sources && full.sleep && full.aspect && full.fullscreen);
        assert!(desktop_dense_plan_width(&full, 44.0, 10.0, 110.5, false) <= 1544.0);
    }

    #[test]
    fn narrow_desktop_collapses_over_right_side_controls_into_more() {
        // 800pt usable bar: make room for More and keep transport/time/seek chrome; right side
        // controls overflow on the same controls row rather than wrapping to a third line.
        let p = desktop_dense_plan(800.0, 44.0, 10.0, 110.5, true, true, false, true, true, true, true, true, true, false, false, false, false, false, false, false);
        assert!(p.more);
        assert!(p.time && p.skips && p.mute && p.next);
        assert!(p.aspect && p.fullscreen);
        assert!(p.tracks && p.speed && !p.devices && !p.sources);
        assert!(desktop_dense_plan_width(&p, 44.0, 10.0, 110.5, false) <= 800.0);
    }

    #[test]
    fn very_narrow_desktop_still_fits_pause_time_and_more() {
        let p = desktop_dense_plan(560.0, 44.0, 10.0, 110.5, true, true, false, true, true, true, true, true, true, false, false, false, false, false, false, false);
        assert!(p.more);
        assert!(p.time);
        assert!(desktop_dense_plan_width(&p, 44.0, 10.0, 110.5, false) <= 560.0);
        // At an absurd width only the mandatory Pause pill, spacer and More pill remain.
        let tiny = desktop_dense_plan(240.0, 44.0, 10.0, 110.5, true, true, false, true, true, true, true, true, true, false, false, false, false, false, false, false);
        let expected = DesktopDensePlan { pause: true, more: true, more_label: false, ..Default::default() };
        assert_eq!(tiny, expected);
    }

    #[test]
    fn active_sleep_pill_is_budgeted() {
        let wide = desktop_dense_plan(1544.0, 44.0, 10.0, 110.5, false, true, false, true, true, true, true, true, true, true, false, false, false, false, false, false);
        assert!(wide.sleep && !wide.more);
        // Measure the row without Watch together: its own missing place must not add More.
        let bar_w = desktop_dense_plan_width(&DesktopDensePlan { room: false, ..wide }, 44.0, 10.0, 110.5, true) - 1.0;
        let tight = desktop_dense_plan(bar_w, 44.0, 10.0, 110.5, false, true, false, true, true, true, true, true, true, true, false, false, false, false, false, false);
        assert!(tight.more);
        assert!(desktop_dense_plan_width(&tight, 44.0, 10.0, 110.5, true) <= bar_w);
    }

    #[test]
    fn watch_alongside_is_direct_only_with_slack_and_otherwise_behind_more() {
        let wide = desktop_dense_plan(1544.0, 44.0, 10.0, 110.5, false, true, false, true, true, true, true, true, true, true, false, false, false, false, false, true);
        assert!(wide.alongside && !wide.more, "a wide toolbar shows it directly: {wide:?}");
        // A row that fits without Watch alongside but not with it must show the More pill so the sheet keeps it reachable.
        let standard = desktop_dense_plan(1544.0, 44.0, 10.0, 110.5, false, true, false, true, true, true, true, true, true, true, false, false, false, false, false, false);
        let exact = desktop_dense_plan_width(&DesktopDensePlan { room: false, ..standard }, 44.0, 10.0, 110.5, false);
        let tight = desktop_dense_plan(exact, 44.0, 10.0, 110.5, false, true, false, true, true, true, true, true, true, true, false, false, false, false, false, true);
        assert!(tight.more, "the row makes room for More: {tight:?}");
        assert!(!tight.alongside, "the direct button gives way to the More sheet: {tight:?}");
        assert!(desktop_dense_plan_width(&tight, 44.0, 10.0, 110.5, false) <= exact);
        // A phone on its side and a TV fit the ordinary row without More, so the More pill must be added for it.
        let phone = desktop_dense_plan(732.0, 44.0, 8.0, 110.5, true, true, false, true, true, true, true, true, false, true, true, false, false, false, false, true);
        assert!(phone.more && desktop_dense_plan_width(&phone, 44.0, 8.0, 110.5, true) <= 732.0);
        let tv = desktop_dense_plan(878.0, 41.0, 5.0, 92.0, false, true, false, true, true, true, true, true, false, false, false, false, true, false, false, true);
        assert!(tv.more && desktop_dense_plan_width(&tv, 41.0, 5.0, 92.0, false) <= 878.0);
    }

    #[test]
    fn a_phone_on_its_side_shows_every_control_without_more() {
        // 732pt: a Galaxy S25 on its side, clear of the camera on both sides. An episode with one to follow and a
        // sleep timer running is the widest row there is.
        let p = desktop_dense_plan(732.0, 44.0, 8.0, 110.5, true, true, false, true, true, true, true, true, false, true, true, true, false, false, false, false);
        assert!(!p.more, "{p:?}");
        assert!(!p.pause && !p.skips, "those are in the middle of the picture");
        assert!(p.tracks && p.speed && p.sources && p.episodes && p.sleep && p.aspect && p.pip && p.devices && p.next && p.mute);
        // Upright, the rest waits behind More and the row still fits.
        let up = desktop_dense_plan(328.0, 44.0, 8.0, 110.5, true, true, false, true, true, true, true, true, false, false, true, true, false, false, false, false);
        assert!(up.more && !up.mute);
        assert!(desktop_dense_plan_width(&up, 44.0, 8.0, 110.5, false) <= 328.0);
    }

    /// Watch together takes a place only after every other control: in the row with slack, behind More when More is
    /// already there, and otherwise on the devices sheet, without ever pushing picture in picture or mute out.
    #[test]
    fn watch_together_is_last_in_the_row_then_behind_more_then_on_the_devices_sheet() {
        let wide = desktop_dense_plan(1544.0, 44.0, 10.0, 110.5, false, true, false, true, true, true, false, true, true, false, false, false, false, false, false, false);
        assert!(wide.room && !wide.more, "a wide row fits it beside everything: {wide:?}");
        assert!(wide.mute && wide.devices && wide.tracks_label && wide.fullscreen);
        assert!(desktop_dense_plan_width(&wide, 44.0, 10.0, 110.5, false) <= 1544.0);
        let side = desktop_dense_plan(732.0, 44.0, 8.0, 110.5, true, true, false, true, true, true, true, true, false, true, true, true, false, false, false, false);
        assert!(!side.more && !side.room, "with no room and no More it waits on the devices sheet: {side:?}");
        assert!(side.pip && side.mute && side.devices, "Watch together pushes nothing out of the old row");
        assert!(desktop_dense_plan_width(&side, 44.0, 8.0, 110.5, true) <= 732.0);
        let up = desktop_dense_plan(328.0, 44.0, 8.0, 110.5, true, true, false, true, true, true, true, true, false, false, true, true, false, false, false, false);
        assert!(up.more && !up.room, "a row already carrying More keeps it behind More: {up:?}");
        assert!(desktop_dense_plan_width(&up, 44.0, 8.0, 110.5, false) <= 328.0);
    }

    /// Without a Devices button (a website scene with no other screens) Watch together is never dropped onto a
    /// devices sheet that cannot be opened: a row with no room for it shows More to carry it instead.
    #[test]
    fn watch_together_stays_reachable_without_devices() {
        let without_room = DesktopDensePlan {
            next: true, mute: true, time: true, tracks: true, speed: true, sources: true, episodes: true,
            sleep: true, aspect: true, pip: true, ..Default::default()
        };
        let full = desktop_dense_plan_width(&without_room, 44.0, 8.0, 110.5, true);
        let with_room = desktop_dense_plan_width(&DesktopDensePlan { room: true, ..without_room }, 44.0, 8.0, 110.5, true);
        let bar_w = (full + with_room) / 2.0;
        // The phone landscape inputs of the test above, with embedded = false (no Devices button).
        let p = desktop_dense_plan(bar_w, 44.0, 8.0, 110.5, true, true, false, true, true, true, true, false, false, true, true, true, false, false, false, false);
        assert!(!p.devices, "there is no Devices button to open a sheet from: {p:?}");
        assert!(p.room || p.more, "Watch together is in the row or behind More: {p:?}");
        assert!(desktop_dense_plan_width(&p, 44.0, 8.0, 110.5, true) <= bar_w, "the row still fits");
    }
}

#[cfg(test)]
#[test]
fn a_phone_fills_itself_with_films_not_broadcasts() {
    let phone = 19.5 / 9.0;
    assert!(crate::only_edges_lost(phone, 2.39) && crate::only_edges_lost(phone, 2.0));
    assert!(!crate::only_edges_lost(phone, 16.0 / 9.0) && !crate::only_edges_lost(phone, 4.0 / 3.0));
    assert!(!crate::only_edges_lost(1.0 / phone, 2.39), "upright");
}

#[cfg(test)]
#[test]
fn aspect_box_shows_all_or_covers() {
    let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01;
    assert!(near(aspect_box(1600.0, 900.0, 4.0 / 3.0, false), (1200.0, 900.0)));
    assert!(near(aspect_box(1600.0, 900.0, 4.0 / 3.0, true), (1600.0, 1200.0)));
    assert!(near(aspect_box(1600.0, 900.0, 2.0, false), (1600.0, 800.0)));
    assert!(near(aspect_box(1600.0, 900.0, 2.0, true), (1800.0, 900.0)));
}

#[cfg(test)]
mod tv_player_row_tests {
    use super::{desktop_dense_plan, desktop_dense_plan_width, player_row_density, player_time_width, tv_metrics};

    #[test]
    fn the_pause_pill_says_what_it_does() {
        let says = |failed, playing, waiting| super::pause_face(failed, playing, waiting).1;
        assert_eq!([says(true, false, true), says(false, true, true), says(false, false, true), says(false, false, false)], ["Retry", "Pause", "Loading", "Play"]);
    }

    /// A TV's row is the desktop's, less the volume slider, at every length a film or episode comes in.
    #[test]
    fn a_tv_has_every_desktop_control_but_the_volume_slider() {
        let bar_w = 960.0 - 2.0 * tv_metrics::PLAYER_PAD_X;
        for time in ["14:50 / 46:33", "1:14:50 / 2:46:33"] {
            for (show, sleeping) in [(false, false), (true, false), (true, true)] {
                let time_w = player_time_width(time, tv_metrics::PLAYER_TIME);
                let (btn, gap, secondary) = player_row_density(bar_w, true, false, time_w);
                let p = desktop_dense_plan(bar_w, btn, gap, time_w, false, secondary, false, show, true, true, show, true, false, sleeping, false, false, true, false, false, false);
                assert!(!p.more && !p.volume, "{time} show {show}: {p:?}");
                assert!(!p.mute, "the remote has it");
                assert!(desktop_dense_plan(bar_w, btn, gap, time_w, false, secondary, false, show, true, true, show, true, false, sleeping, false, false, true, true, false, false).mute, "muted, it can be put back");
                assert!(p.pause && p.skips && p.time && p.devices && p.tracks && p.speed && p.sources && p.sleep && p.aspect);
                assert_eq!((p.next, p.episodes), (show, show));
                assert!(desktop_dense_plan_width(&p, btn, gap, time_w, sleeping) <= bar_w);
            }
        }
    }
}

/// "Live", red while it is. Behind, it's grey and says how far, and pressing it goes back to live.
fn live_mark(s: &State, p: &crate::Play, rewinds: bool, playing: bool, size: f32, h: f32) -> El {
    let behind = p.behind(s.clock);
    let now = playing && behind.is_none();
    let mut e = row().key("player-live").h(h).gap(6.0).items_center().child(el().size(8.0, 8.0).radius(4.0).fill(if now { c(0xFF5A62) } else { white(0.5) }))
        .child(label("Live", size, 700.0, white(if now { 0.95 } else { 0.7 })))
        .children(behind.map(|b| label(format!("−{}", clock_text(b)), size, 500.0, white(0.9))));
    if rewinds {
        e = e.px(8.0).radius(h / 2.0).cursor(Cursor::Pointer).help(if behind.is_some() { "Back to live" } else { "Live" }).tv().on_act(|s: &mut State| s.go_live());
    }
    e
}

/// Where a live stream is in what's held of it, its right end being live: as a film's seek bar, over the last minutes. At
/// least a minute wide, so it doesn't race along as a stream opens.
/// `changes`: how many seconds ago a programme began, which shows as a break. How far back it goes is before it.
fn live_bar(p: &crate::Play, (from, edge): (f64, f64), changes: &[f64], w: f32, h: f32, tv: bool) -> El {
    let wide = (edge - from).max(60.0);
    let left = edge - wide;
    let place = move |at: f64| ((at - left) / wide).clamp(0.0, 1.0) as f32;
    let (start, at) = (place(from), place(p.scrub.unwrap_or(p.time())));
    let knob = if tv { tv_metrics::PLAYER_KNOB } else { 12.0 };
    let part = |x: f32, to: f32, ink: Color| el().pin(Some(w * x), Some((h - 4.0) / 2.0), None, None).size((w * (to - x)).max(0.0), 4.0).radius(2.0).fill(ink);
    // How far behind live the pointer is, or where it's being dragged.
    let tip = p.scrub.or(p.hover_at.map(|x| (left + wide * x as f64).max(from))).map(|to| {
        let text = if edge - to < 3.0 { "Live".to_string() } else { format!("−{}", clock_text(edge - to)) };
        el().pin(Some((w * place(to) - 32.0).clamp(0.0, (w - 64.0).max(0.0))), Some(-22.0), None, None).size(64.0, 22.0).center().child(label(text, 12.5, 600.0, Color::WHITE))
    });
    let bar = el().key("seek").w(w).h(h).cursor(Cursor::Pointer).focusable(tv).press_on_return().tv_inner_ring()
        .hover_group().hover_motion(rune::Curve::tween(0.14, rune::Easing::EASE_OUT), rune::Curve::tween(0.16, rune::Easing::EASE_OUT))
        .help(if tv { "Left/Right 10 seconds (hold to accelerate) · Down for controls" } else { "Go back in what has been on" })
        .on_pointer_move_local(|s: &mut State, e: rune::PointerEvent, tx: &mut Tx| {
            tx.instant();
            if let Some(p) = s.play.as_mut().filter(|_| e.w > 0.0) { p.hover_at = Some((e.x / e.w).clamp(0.0, 1.0)); }
        })
        .on_hover_change(|s: &mut State, on: bool, _: &mut Tx| if let Some(p) = s.play.as_mut().filter(|_| !on) { p.hover_at = None; })
        .on_drag(move |s: &mut State, d: &mut rune::Drag, _: &mut Tx| {
            if d.w <= 0.0 { return; }
            let to = (left + wide * f64::from((d.x / d.w).clamp(0.0, 1.0))).max(from);
            let up = d.phase == Phase::Up;
            haptics::sought(d, start, &[]);
            if let Some(p) = &mut s.play {
                p.shown_until = s.clock + 3.0;
                p.scrub = (!up).then_some(to);
            }
            if up { s.seek_to(to); }
        })
        .child(part(0.0, 1.0, white(0.14)))
        .child(part(start, 1.0, white(0.3)))
        .child(part(start, at.max(start), Color::WHITE))
        .children(changes.iter().map(|ago| el().pin(Some(w * place(edge - ago) - 1.5), Some((h - 10.0) / 2.0), None, None).size(3.0, 10.0).radius(1.5).fill(black(0.75))))
        .child(el().pin(Some((w * at - knob / 2.0).clamp(0.0, (w - knob).max(0.0))), Some((h - knob) / 2.0), None, None).size(knob, knob).radius(knob / 2.0)
            .fill(Color::WHITE).shadow(2.0, 6.0, black(0.65)).group_scale(if tv { 1.5 } else { 1.2 }))
        .children(tip);
    row().gap(8.0).items_center().child(label(format!("−{}", clock_text(edge - from)), if tv { tv_metrics::PLAYER_TIME } else { 12.5 }, 500.0, white(0.6))).child(bar)
}

/// The volume over its button, where the row has no room for a slider: up is louder, and the icon under it mutes.
fn volume_menu(p: &crate::Play, h: f32) -> El {
    const INSET: f32 = 8.0;
    // Shorter where the window is too low for all of it over the button.
    let long = (h - 168.0).clamp(56.0, 132.0);
    let max = p.volume_max();
    let level = if p.muted { 0.0 } else { volume_fraction(p.volume, max) };
    let travel = long - 2.0 * INSET;
    let knob = INSET + travel * (1.0 - level);
    let track = |y: f32, h: f32, ink: Color| el().pin(Some(20.0), Some(y), None, None).size(4.0, h).radius(2.0).fill(ink);
    let slider = el().key("volume-menu-slider").size(44.0, long).cursor(Cursor::Pointer).label("Volume")
        .on_drag(move |s: &mut State, d: &mut rune::Drag, _: &mut Tx| {
            let at = 1.0 - (d.y - INSET) / travel;
            haptics::slid(d, at, 1.0, if max > 1.5 { &[0.5] } else { &[] });
            let target = volume_from_fraction(at, max);
            if let Some(p) = &mut s.play {
                p.shown_until = s.clock + 3.0;
                p.adjust_volume(Some(target - p.volume));
            }
        })
        .child(track(INSET, travel, white(0.25)))
        .child(track(knob, INSET + travel - knob, Color::WHITE))
        // 100%, where it goes on to twice that.
        .child(if max > 1.5 { el().pin(Some(16.0), Some(long / 2.0 - 1.0), None, None).size(12.0, 2.0).fill(white(0.4)) } else { el() })
        .child(el().pin(Some(15.0), Some(knob - 7.0), None, None).size(14.0, 14.0).radius(7.0).fill(Color::WHITE));
    let mute = el().key("volume-menu-mute").size(44.0, 40.0).center().radius(20.0).hover_fill(white(0.12)).cursor(Cursor::Pointer)
        .help(shortcuts::hint(if p.muted { "Unmute" } else { "Mute" }, shortcuts::Do::Mute))
        .on_press(|s: &mut State| if let Some(p) = &mut s.play { p.adjust_volume(None); p.shown_until = s.clock + 3.0; })
        .child(icon(if p.muted || p.volume == 0.0 { &icons::MUTE } else { &icons::SOUND }, 20.0).color(c(0xF2F2F2)));
    player_panel(col().key("volume-menu").anchored("player-mute", Side::Top, Align::Center, 8.0).w(56.0).py(8.0).gap(2.0).items_center().radius(28.0))
        .role("dialog").label("Volume")
        .modal(true, |s: &mut State| if let Some(p) = &mut s.play { p.player_menu = None; p.shown_until = s.clock + 3.0; })
        .child(label(format!("{:.0}%", level * max * 100.0), 12.5, 600.0, white(0.85)))
        .child(slider)
        .child(mute)
}

/// The size a picture of shape `aspect` takes in `w` by `h`: all of it showing, or with `fill`, covering it.
fn aspect_box(w: f32, h: f32, aspect: f32, fill: bool) -> (f32, f32) {
    if (w / h > aspect) != fill { (h * aspect, h) } else { (w, w / aspect) }
}

/// A poster of what someone watches elsewhere with their profile's face at its foot, `w` wide; without one, the device.
pub(crate) fn watched_picture(s: &State, on: &On, glyph: &'static rune::Icon, w: f32) -> El {
    let face = (on.name.is_some() || on.mine).then(|| {
        let (size, me) = ((w * 0.52).max(17.0), s.profile().filter(|_| on.mine));
        el().pin(None, None, Some(-size * 0.28), Some(-size * 0.28)).size(size + 4.0, size + 4.0).radius(size / 2.0 + 2.0).center().fill(c(0x1A1918))
            .child(profile_face(me.map_or(on.name.as_deref().unwrap_or(""), |p| &p.name), me.map_or(on.colour, |p| p.colour), size))
    });
    let base = match &on.art {
        Some(src) => art(s, Some(src), "w185", el().size(w, w * 1.5).radius(w * 0.16).clip_rounded(w * 0.16).fill(white(0.08))),
        None => el().size(w, w).radius(w / 2.0).center().fill(white(0.1)).child(icon(glyph, w * 0.5).color(white(0.9))),
    };
    el().size(w, if on.art.is_some() { w * 1.5 } else { w }).child(base).children(face)
}

/// Another device has the playlist's stream: who watches what there, and having it stopped (in_use.rs). Mounted over
/// the single picture, or over the panes or inside the chooser while Multiview is open.
fn in_use_card(s: &State, p: &crate::Play, h: &crate::in_use::Holder, height: f32) -> El {
    #[cfg(engine)]
    let stopping = p.in_use.stopping || (s.multiview.is_some() && s.mv_holder_stopping);
    #[cfg(not(engine))]
    let stopping = p.in_use.stopping;
    col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().px(24.0)
        .child(in_use_panel(s, h, stopping, p.in_use.failed.as_deref(), height))
}

/// The holder card's picture, words and actions without its placement, shared by the single player and Multiview.
fn in_use_panel(s: &State, h: &crate::in_use::Holder, stopping: bool, failed: Option<&str>, height: f32) -> El {
    let (tv, low) = (on_tv(), height < 440.0);
    let on = h.on();
    let who = h.person().unwrap_or("that");
    let under = if stopping { "Stopping it there…".to_string() }
        else if let Some(why) = failed { why.to_string() }
        else if h.mine { "Your playlist has no other stream free.".into() }
        else { format!("No other stream is free. Yours starts when {who} stops.") };
    let text = |t: String, size: f32, weight: f32, ink: Color| label(t, size, weight, ink).wrap().align(Align::Center).max_w(520.0);
    let button = |key: &'static str, word: &str, strong: bool| el().key(key).h(if tv { 40.0 } else { 44.0 }).px(22.0).radius(22.0).center().fill(if strong { Color::WHITE } else { white(0.15) }).hover_fill(if strong { white(0.86) } else { white(0.25) })
        .cursor(Cursor::Pointer).tv().child(label(word, 14.5, 600.0, if strong { Color::BLACK } else { Color::WHITE }));
    let leave = button("in-use-leave", &if h.mine { "Back".to_string() } else { h.person().map_or("Leave it playing".into(), |n| format!("Let {n} watch")) }, h.first() == "in-use-leave").on_press(|s: &mut State, tx: &mut Tx| s.stop(tx));
    let take = h.can_stop.then(|| button("in-use-take", if stopping { "Stopping…" } else if h.mine { "Play here instead" } else { "Stop it and play here" }, h.first() == "in-use-take").on_press(|s: &mut State| s.stop_it_there()));
    let buttons = row().gap(10.0).justify_center().flex_wrap();
    let buttons = if h.mine { buttons.children(take).child(leave) } else { buttons.child(leave).children(take) };
    col().items_center().gap(if low { 8.0 } else { 10.0 })
        .children((!low).then(|| el().pb(12.0).child(watched_picture(s, &on, &icons::TV, if tv { 92.0 } else { 104.0 }))))
        .child(text(h.words(), if low { 18.0 } else { 21.0 }, 600.0, Color::WHITE)).children(Some(h.place()).filter(|t| !t.is_empty()).map(|t| text(t, 14.5, 500.0, white(0.75)))).child(text(under, 13.5, 400.0, white(0.6))).child(el().h(if low { 2.0 } else { 8.0 })).child(buttons)
}

/// A ring turning, bright at one end and fading round to nothing.
fn turning_ring(s: &State, size: f32) -> El {
    el().key("opening").size(size, size).radius(size / 2.0).border_gradient(3.5, white(0.95), white(0.0)).rotate((s.clock as f32 * 1.4).fract() * std::f32::consts::TAU)
}

/// The provider refuses the stream for now: the ring goes on turning, over why and how long that usually takes.
/// `over`: there's a picture under it.
fn waiting(s: &State, wait: &crate::in_use::Waiting, ring: f32, over: bool) -> El {
    let (title, under) = wait.words(s.clock);
    let text = |t: String, size: f32, weight: f32, ink: Color| label(t, size, weight, ink).wrap().align(Align::Center).max_w(520.0);
    // The words hang from the ring, which stays in the middle where it was before there were any.
    col().key("waiting").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(black(if over { 0.6 } else { 1.0 })).inert()
        .child(col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().child(turning_ring(s, ring)))
        .child(el().w_full().h_frac(0.5)).child(col().w_full().pt(ring / 2.0 + 18.0).px(24.0).gap(6.0).items_center()
            .child(text(title, 17.0, 600.0, Color::WHITE)).child(text(under, 14.0, 500.0, white(0.85))))
}

/// The stream went to another device while this one played: who has it. Someone else's stays until it is read.
fn taken_card(s: &State, w: f32) -> Option<El> {
    let t = s.taken.as_ref()?;
    let on = On { title: t.title.clone(), name: t.person.clone(), colour: t.colour, mine: t.mine, ..Default::default() };
    let under = if t.title.is_empty() { "Your place here is saved.".to_string() } else { format!("Your place in {} is saved.", t.title) };
    let ok = el().key("taken-ok").h(38.0).px(20.0).radius(19.0).center().fill(Color::WHITE).hover_fill(white(0.86)).cursor(Cursor::Pointer).tv().on_press(|s: &mut State| s.taken = None).child(label("OK", 14.0, 600.0, Color::BLACK));
    let wide = (w - 32.0).min(460.0);
    let card = glass_menu(row().key("taken").w(wide).gap(16.0).items_center().radius(22.0).pl(16.0).pr(14.0).py(14.0), 32.0, if on_tv() { 0.92 } else { 0.6 })
        .child(watched_picture(s, &on, &icons::DEVICES, 40.0))
        .child(col().grow(1.0).shrink().min_w(0.0).gap(3.0).child(label(t.words(), 15.0, 600.0, c(INK)).wrap()).child(label(under, 13.0, 400.0, white(0.62)).wrap().max_lines(2)));
    let foot = 28.0 + foot();
    if t.mine { return Some(col().pin(Some(page_start()), None, Some(0.0), Some(foot)).items_center().inert().child(card)); }
    Some(col().key("taken-scrim").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).instant_entrances().center().fill(black(0.45))
        .child(card.child(ok).role("dialog").label(t.words()).modal(true, |s: &mut State| s.taken = None).directional_focus()))
}

/// Skip intro / Skip credits / Next episode, where the server found them: the words, and where it goes. None: to what's next.
fn skip_offer(p: &Play, t: f64) -> Option<(String, Option<f64>)> {
    let in_range = |r: Option<[f64; 2]>| r.filter(|r| t >= r[0] && t < r[1] - 1.0);
    if let Some(r) = in_range(p.item.intro) {
        Some(("Skip intro".to_string(), Some(r[1])))
    } else if p.in_credits(t)
        && (p.item.credits.is_some() || !p.queue.is_empty() || p.item.subtitle.is_some())
    {
        Some((
            if p.queue.is_empty() {
                "Skip credits".to_string()
            } else {
                "Next episode".to_string()
            },
            None,
        ))
    } else {
        None
    }
}

/// A volume button's words: what it does and how loud. Keyboard keys are named only on a computer, and the
/// arrows only where a volume slider stands beside it.
fn volume_help(muted: bool, percent: f32, desktop: bool, arrows: bool) -> String {
    let words = if muted { "Unmute" } else { "Mute" };
    let mute = if desktop { format!("{words} ({})", shortcuts::key_of(shortcuts::Do::Mute)) } else { words.to_string() };
    if desktop && arrows {
        format!("{mute} · {percent}% ({}/{})", shortcuts::key_of(shortcuts::Do::Volume(1)), shortcuts::key_of(shortcuts::Do::Volume(-1)))
    } else {
        format!("{mute} · {percent}%")
    }
}

/// The quiet line over a stalled film whose line to home is too slow for its copy.
const SLOW_LINE: &str = "Your line to home is too slow for this copy";

/// Whether the single player may offer Watch alongside: only where an engine can play several streams, and not while
/// a Multiview session is already open.
#[cfg(engine)]
fn alongside_here(s: &State) -> bool { s.multiview.is_none() }
#[cfg(not(engine))]
fn alongside_here(_s: &State) -> bool { false }

/// Opens the chooser from the single player. Without an engine the control is not drawn (see `alongside_here`).
fn start_alongside(s: &mut State, tx: &mut Tx, from: &str) {
    if let Some(p) = &mut s.play { p.close_panels(); p.shown_until = s.clock + 3.0; }
    #[cfg(engine)]
    s.open_alongside(from, tx);
    #[cfg(not(engine))]
    let _ = (tx, from);
}

fn player(s: &State, p: &Play, w: f32, h: f32, safe: [f32; 4], touch: bool) -> El {
    let (t, dur) = (p.time(), p.duration);
    // A phone turned sideways is short (about 360-430 pt tall): the desktop chrome at desktop sizes
    // overflows it and runs under the system bars, so the phone player pads less, uses smaller
    // buttons and a smaller centre transport, and keeps clear of any bar that is showing
    // (safe = [top, right, bottom, left], 0 when the bars are hidden in immersive mode).
    let tv = on_tv();
    // Phone tier matches `phone_layout()`: desktop JASKTV_PHONE=1 preview, Android phones and
    // tablets (non-TV touch/window). TV uses the same simplified D-pad-first structure with TV
    // tokens; compact desktop windows also fall back to simplified below (dense desktop only
    // mounts when its actual row fits with room).
    let phone = !tv && phone_layout();
    let pad_x = if phone { 16.0 } else if tv { tv_metrics::PLAYER_PAD_X } else { 28.0 };
    // Horizontal safe insets are mirrored (max of left/right) so the chrome is centred and
    // symmetric on a notched/cut-out landscape phone instead of shifting or shrinking one side.
    let safe_x = safe[3].max(safe[1]);
    let (pad_t, pad_r, pad_b, pad_l) = (safe[0], pad_x + safe_x, safe[2], pad_x + safe_x);
    // One-row transport: density follows the usable bar width and the reserved time-text
    // width (see player_row_density), so the row never wraps onto a second line at the
    // native TV tokens, shrinks into overlap on a narrow (portrait/multi-window) screen,
    // or clips duration digits when the time text grows past an hour.
    let live = p.is_live();
    let playing = p.playing();
    let shown = p.controls_shown(s.clock, playing);
    // The list of devices hangs over its button.
    #[cfg(linked)]
    let shown = shown || s.devices.over_button;
    let bar_w_early = (w - pad_l - pad_r).max(1.0);
    let time_w = if shown {
        player_time_width(
            &player_time_text(p.scrub.unwrap_or(t), dur, live),
            if tv { tv_metrics::PLAYER_TIME } else { 14.0 },
        )
    } else { 0.0 };
    let compact = w < 900.0 && !tv;
    let (dense_btn, bar_gap, row_secondary) = if shown { player_row_density(bar_w_early, tv, phone, time_w) } else { (PHONE_BTN, 8.0, false) };
    // Every platform shares one bottom chrome: the seek bar across the full width and the controls under it, with
    // whatever doesn't fit behind a More pill (see desktop_dense_plan). On a phone play/pause and the skips are in the
    // middle of the picture (`centre`). A TV has the desktop's row without the volume slider: the remote has volume keys.
    let centre = phone;
    let btn = if phone { PHONE_BTN } else { dense_btn };
    let bar_bottom_pad = if phone { PHONE_BOTTOM_PAD } else if tv { tv_metrics::PLAYER_BOTTOM_PAD } else { 22.0 };
    let seek_h = if tv { tv_metrics::PLAYER_SEEK_H } else { 30.0 };
    let row_h = if phone || tv { btn } else { 48.0 };
    let span = if shown { p.live_span(s.clock) } else { None };
    // Controls with a button of their own on a phone and a TV. Video-only controls follow
    // the same engine/live guards as the More sheet. PiP is Android phone/tablet only and only
    // while playing; hiding it paused avoids a dead button (the press handler also guards).
    #[cfg(engine)]
    let direct_video = p.video.is_some() && !live;
    #[cfg(not(engine))]
    let direct_video = false;
    // A live stream has no other sound to go to, but it may have subtitles.
    #[cfg(engine)]
    let live_subtitles = live && shown && p.video.as_ref().is_some_and(|v| v.tracks().iter().any(|t| t.kind == 2 && t.readable));
    #[cfg(not(engine))]
    let live_subtitles = false;
    let direct_tracks = direct_video || live_subtitles;
    let direct_speed = direct_video;
    let direct_pip = cfg!(target_os = "android") && !tv && playing && crate::outside::picture_allowed() || !tv && !phone && crate::small::possible();
    #[cfg(linked)]
    let direct_cast = crate::devices::linked();
    #[cfg(not(linked))]
    let direct_cast = false;
    // Its remote has the volume: a TV has a button only while the app's own sound is down, to put it back.
    let quiet = p.muted || p.volume < 0.99;
    let mut dense_plan = if shown {
        let desktop_time_w = player_time_width(&player_time_text(dur, dur, live), 14.0);
        desktop_dense_plan(
            bar_w_early, btn, bar_gap, desktop_time_w, compact, row_secondary, live,
            !p.queue.is_empty(), direct_tracks, if live { s.can_choose_stream() } else { p.item.tmdb.is_some() }, live || p.item.show,
            direct_cast, cfg!(not(target_os = "android")) && safe == [0.0; 4], s.sleep.is_some(), centre, direct_pip, tv, quiet, span.is_some(),
            alongside_here(s),
        )
    } else { DesktopDensePlan::default() };
    if live { dense_plan.speed = false; }
    let in_room = shown && crate::rooms::in_room(s);
    dense_plan.room &= in_room;
    let seek_w = bar_w_early;
    // From the bottom edge to the top of the bottom chrome: the controls and the seek bar over them.
    let seek_bottom = if shown { pad_b + bar_bottom_pad + row_h + bar_gap + seek_h } else { 0.0 };
    let filled = p.filled(w, h);
    p.drawn_filled.set(filled);
    let fit = if filled {
        SurfaceFit::Fill
    } else {
        SurfaceFit::Fit
    };
    // Exo overlay mode (backend::Backend::overlay, Android only): the picture is the Exo
    // host's SurfaceView under this RuneView, so the root must not paint its opaque black
    // (it would cover the video) and no native_surface quad is drawn — Rune presents only
    // the controls, gradients and text over the hardware surface (translucent RuneView,
    // toggled by the Kotlin host while an exo item is open).
    #[cfg(engine)]
    let overlay_video = p.video.as_ref().is_some_and(|v| v.overlay())
        || s.multiview.as_ref().is_some_and(|m| !m.panes.is_empty() && m.panes.iter().all(|pane| pane.video.overlay()));
    #[cfg(not(engine))]
    let overlay_video = false;
    // Single-player overlays (holder, waits, error, loading, skip and centre transport) belong to the one picture,
    // not over a Multiview grid; each pane shows its own state and the chosen pane's subtitles still draw.
    #[cfg(engine)]
    let single_view = s.multiview.is_none();
    #[cfg(not(engine))]
    let single_view = true;
    // Leaving Multiview hands every Android host its full frame back (the chosen pane may stay open on its lane).
    #[cfg(engine)]
    if s.multiview.is_none() && !crate::rooms::beside(s) { multiview::leave_bounds(); }
    let mut root = el()
        .key("player")
        .w_full()
        .h_full()
        .fill(if overlay_video { Color::TRANSPARENT } else { Color::BLACK })
        .tv_scope()
        .on_pointer_move(|s: &mut State, _| {
            if let Some(p) = &mut s.play {
                p.shown_until = s.clock + 3.0;
            }
        });
    let picture = move || {
        let e = el().key("video");
        // Two quick ones: a computer's window fills the screen or leaves it, a phone skips ten seconds on the side tapped.
        let e = if phone { e.on_double_press(move |s: &mut State, tx: &mut Tx| if let Some(at) = tx.press_point() { s.tapped_twice(at.window_x / w.max(1.0)); }) }
            else if desktop_layout() { e.on_double_press(|s: &mut State, tx: &mut Tx| { tx.instant(); s.set_full_screen(!s.fullscreen, tx); }) }
            else { e };
        e
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .cursor(if shown {
                Cursor::Default
            } else {
                Cursor::Hidden
            })
            .on_press(move |s: &mut State| {
                let mut toggle = false;
                if let Some(p) = &mut s.play {
                    // A tap on a phone (including the desktop JASKTV_PHONE mobile layout)
                    // toggles the chrome; play/pause is the big centre button there. Desktop
                    // keeps click-to-toggle-play.
                    if p.panels_open() {
                        p.close_panels();
                        p.tv_controls_hidden = false;
                        p.shown_until = s.clock + 3.0;
                        return;
                    } else if phone || tv {
                        let on = p.controls_shown(s.clock, p.playing());
                        p.controls_pinned = false;
                        if on {
                            // Persist the hide even while paused or after pointer movement:
                            // controls_shown checks this flag ahead of `!playing`.
                            p.tv_controls_hidden = true;
                            p.shown_until = s.clock;
                        } else {
                            p.tv_controls_hidden = false;
                            p.shown_until = s.clock + 3.0;
                        }
                        return;
                    } else if cfg!(target_os = "android") {
                        let on = p.controls_shown(s.clock, p.playing());
                        p.shown_until = if on { s.clock } else { s.clock + 3.0 };
                        return;
                    } else {
                        toggle = true;
                    }
                    p.shown_until = s.clock + 3.0;
                }
                if toggle { s.toggle_player(); }
            })
    };
    #[cfg(engine)]
    if s.multiview.is_some() {
        root = root.child(multiview::view(s, p, w, h));
    } else if let Some(v) = &p.video {
        root = if v.overlay() {
            // Keep only the tap target (toggle controls on Android); the SurfaceView below
            // RuneView's translucent surface shows the picture itself.
            root.child(picture())
        } else {
            match v.shown_aspect() {
                None => root.child(picture().native_surface(v.surface(), fit)),
                Some(aspect) => {
                    let (pw, ph) = aspect_box(w, h, aspect, filled);
                    root.child(el().pin(Some((w - pw) / 2.0), Some((h - ph) / 2.0), None, None).size(pw, ph).inert()
                            .native_surface(v.surface(), SurfaceFit::Stretch))
                        .child(picture())
                }
            }
        };
    }
    if let Some(pl) = &p.player {
        root = root.child(picture().video(pl, fit));
        if let Some(old) = &p.previous {
            root = root.child(
                el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .video(old, fit),
            );
        }
    }
    if let Some(holder) = p.in_use.holder.as_ref().filter(|_| single_view) {
        root = root.child(in_use_card(s, p, holder, h));
    } else if let Some(wait) = p.waits.as_ref().filter(|_| single_view) {
        root = root.child(waiting(s, wait, if centre { centre_play_size(phone) } else { 44.0 }, p.opened && p.error.is_none()));
    } else if let Some(e) = p.error.as_ref().filter(|_| single_view && !live::moving_on(s, p)) {
        root = root.child(
            col()
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .center()
                .gap(10.0)
                .px(24.0)
                .child(
                    label(crate::why_words(e), 15.0, 500.0, white(0.85))
                        .wrap()
                        .align(Align::Center)
                        .max_w(640.0),
                )
                .child(row().gap(10.0).items_center().justify_center().flex_wrap().child(
                    el().key("retry-playback")
                        .h(40.0)
                        .px(20.0)
                        .radius(20.0)
                        .center()
                        .fill(white(0.15))
                        .hover_fill(white(0.25))
                        .cursor(Cursor::Pointer)
                        .tv()
                        .on_act(|s: &mut State| s.play_again())
                        .child(label(crate::t!("Retry playback"), 14.0, 600.0, Color::WHITE)),
                ).children(p.from_addon().then(|| el().key("error-sources").h(40.0).px(20.0).radius(20.0).center().fill(white(0.15)).hover_fill(white(0.25)).cursor(Cursor::Pointer).tv()
                    .on_press(|s: &mut State| s.open_player_sources()).child(label(crate::t!("Sources"), 14.0, 600.0, Color::WHITE)))).children(live::ways_out(s))),
        );
    } else if single_view && (p.loading() || p.stalled() || p.finding) {
        let ring = if centre { centre_play_size(phone) } else { 44.0 };
        root = root.child(
            col()
                // A TV matching its display to the film may already have a picture up under this (exo.rs).
                .fill(if overlay_video && p.loading() { Color::BLACK } else { Color::TRANSPARENT })
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .center()
                .child(turning_ring(s, ring)),
        );
        if p.loading() { root = root.children(live::opening(s, p, ring, if tv { 0.85 } else { 1.0 })); }
    }
    if single_view {
        if let Some(busy) = p.in_use.mending.filter(|_| p.waits.is_none()) {
            // Clear of the title and the clock, which the controls have at the top.
            root = root.child(row().key("mending").pin(None, Some(if phone { 76.0 } else { 100.0 }), Some(if phone { 16.0 } else { 24.0 }), None).inert().h(34.0).px(14.0).gap(8.0).items_center().radius(17.0).fill(black(0.72))
                .role("status").label(crate::t!("inuse.mending"))
                .child(icon(&icons::NO_SIGNAL, 17.0).color(c(0xFFC861))).child(label(if busy { crate::t!("inuse.mendingBusy") } else { crate::t!("inuse.mending") }, if tv { 16.0 } else { 13.5 }, 600.0, Color::WHITE)));
        }
        if let Some((note, _)) = &p.note {
            // Under the title, which the controls have at the top.
            root = root.child(col().pin(Some(0.0), Some(0.0), Some(0.0), None).pt(if phone { 76.0 } else { 92.0 }).px(20.0).items_center().inert()
                .child(el().key("copy-note").px(16.0).py(9.0).radius(18.0).fill(black(0.72)).child(label(note.clone(), 14.0, 600.0, Color::WHITE).wrap())));
        }
    }
    if let Some(offer) = p.slow_line.as_ref().filter(|_| single_view) {
        // One quiet line over the picture: the way out is a control a remote can reach.
        let h = if phone { TOUCH } else if tv { tv_metrics::SHEET_CHIP_H } else { 34.0 };
        let action = |key: &str, glyph: &'static rune::Icon, name: &str, src: crate::model::Source, go: fn(&mut State, &crate::model::Source)| {
            row().key(key).h(h).px(14.0).gap(7.0).radius(h / 2.0).items_center().shrink().cursor(Cursor::Pointer)
                .fill(white(0.92)).hover_fill(Color::WHITE).focusable(true).press_on_return().tv().focus_fill(black(0.12))
                .on_act(move |s: &mut State| go(s, &src))
                .child(icon(glyph, if tv { 14.0 } else { 15.0 }).color(Color::BLACK))
                .child(label(name.to_string(), if tv { tv_metrics::CAPTION } else { 13.0 }, 600.0, Color::BLACK))
        };
        let mut line = row().key("away-stall").pin(Some(0.0), None, Some(0.0), None).pt(if phone { 76.0 } else { 92.0 }).px(20.0)
            .justify_center().items_center().gap(10.0)
            .child(row().h(h).px(14.0).gap(8.0).radius(h / 2.0).items_center().shrink().fill(black(0.72))
                .child(icon(&icons::INFO, if tv { 14.0 } else { 16.0 }).color(Color::WHITE))
                .child(label(SLOW_LINE, if tv { tv_metrics::CAPTION } else if phone { 13.0 } else { 14.0 }, 600.0, Color::WHITE).truncate().shrink()));
        if let Some(smaller) = &offer.smaller {
            line = line.child(action("away-smaller", &icons::PLAY, crate::t!("Play smaller copy"), smaller.clone(), |s: &mut State, src: &crate::model::Source| s.play_smaller_copy(src)));
        }
        if let Some(save) = &offer.save {
            line = line.child(action("away-save", &icons::DOWNLOAD, crate::t!("Save for later"), save.clone(), |s: &mut State, src: &crate::model::Source| s.save_slow_copy(src)));
        }
        root = root.child(line);
    }
    // The Sources and Episodes popovers, over the picture — mounted last (see mount_sheets
    // calls at the early return and after the controls) so they paint above the control grid
    // instead of underneath it whenever the controls are shown.
    let mount_sheets = |root: El| -> El {
        let mut root = root;
        if s.player_sources {
            if let Some(tmdb) = p.item.tmdb {
                let card = Card {
                    title: p
                        .item
                        .subtitle
                        .clone()
                        .unwrap_or_else(|| p.item.title.clone()),
                    tmdb: Some(tmdb),
                    show: p.item.show,
                    ..Default::default()
                };
                let sheet = crate::SourcesSheet {
                    episode: p.item.season.zip(p.item.episode),
                    expanded: true,
                };
                root = root.child(sources_sheet(
                    s,
                    &card,
                    &TitlePage::default(),
                    sheet,
                    w - pad_r,
                    h,
                    pad_l,
                    pad_r,
                ));
            }
        }
        if s.player_episodes {
            root = root.child(episode_sheet(s, p, w, h));
        }
        root
    };
    let skip = skip_offer(p, t);
    let panels_any = s.player_sources
        || s.player_episodes
        || p.stats_open_active()
        || p.player_menu.is_some()
        || p.streams_open
        || p.player_more;
    let setting_subtitles = p.player_menu == Some(PlayerMenu::Subtitles);
    if !panels_any || setting_subtitles {
        // Clear of the controls, of the skip button at the right over them, and of the title at the top.
        let controls = if shown { seek_bottom + if phone { 8.0 } else { 14.0 } } else { pad_b };
        let foot = if skip.is_some() && !panels_any { controls.max(if phone { pad_b + 24.0 } else { 40.0 }) + 56.0 } else { controls };
        root = root.children(subs::overlay(s, p, t, w, h, if shown { pad_t + 84.0 } else { pad_t }, foot, setting_subtitles));
    }
    if let Some((label_, to)) = skip.filter(|_| !panels_any && single_view) {
        root = root.child(
            row()
                .key("skip")
                .pin(
                    None,
                    None,
                    Some(pad_r),
                    Some(if shown {
                        seek_bottom + if phone { 14.0 } else { 10.0 }
                    } else if phone {
                        pad_b + 24.0
                    } else {
                        40.0
                    }),
                )
                .h(if phone { TOUCH } else if tv { 39.0 } else { 46.0 })
                .px(if phone { 16.0 } else if tv { 19.0 } else { 22.0 })
                .radius(23.0)
                .items_center()
                .gap(8.0)
                .fill(white(0.92))
                .cursor(Cursor::Pointer)
                .hover_fill(Color::WHITE)
                .tv().focus_fill(black(0.12))
                .on_act(move |s: &mut State, tx: &mut Tx| match to {
                    Some(at) => s.seek_to(at),
                    None => s.finish_credits(tx),
                })
                .child(icon(&icons::NEXT, if phone { 14.0 } else if tv { 14.0 } else { 16.0 }).color(Color::BLACK))
                .child(label(label_, if phone { 14.0 } else if tv { tv_metrics::PLAYER_ENDS } else { 15.0 }, 600.0, Color::BLACK)),
        );
    }
    if !shown || ((centre || tv) && (s.player_sources || s.player_episodes)) {
        // A phone's centre play/pause stays up over Multiview after the ordinary chrome hides: the bottom row has
        // no pause pill there, and the Multiview bar has no play action of its own.
        #[cfg(engine)]
        if !shown && centre && s.multiview.is_some() && !panels_any && p.error.is_none() && p.waits.is_none() {
            root = root.child(centre_transport(p, playing, phone, p.live_span(s.clock).is_some()));
        }
        let root = mount_sheets(root);
        return if p.player_more { root.child(player_more_sheet(s, p, w, h, pad_t, pad_b, pad_l, pad_r)) } else { root };
    }
    let at = p.scrub.unwrap_or(t);
    let fraction = if dur > 0.0 { (at / dur) as f32 } else { 0.0 };
    let bar_w = (w - pad_l - pad_r).max(1.0);
    // One line or two, the title, the clock and the badge are each level with the button.
    let mut title = col().h(btn).justify_center().gap(if phone { 2.0 } else { 3.0 }).grow(1.0).min_w(0.0).window_drag();
    let (series, name) = live::player_title(s, p);
    if let Some(series) = series {
        title = title.child(label(series, if phone { 11.0 } else if tv { tv_metrics::PLAYER_SERIES } else { 13.0 }, 500.0, white(0.7)).truncate());
    }
    // Windowed, the row sits below a band that moves the window (Windows' caption buttons sit over its right end),
    // so the clock reaches the corner as in the Compose app.
    // Only a computer has a window to move: a TV or a phone lays out to its edges, wherever it's drawn.
    let windowed = !s.fullscreen && desktop_layout();
    let band = if windowed { 34.0 } else { 0.0 };
    let top = row()
        .key("player-top")
        .transition(rune::Transition::opacity())
        .pin(Some(0.0), Some(0.0), Some(0.0), None)
        .h(if phone { 112.0 } else if tv { tv_metrics::PLAYER_TOP_H + band } else { 180.0 + band })
        .pl(pad_l)
        .pr(pad_r)
        .pt(pad_t + if phone { 4.0 } else if tv { 19.0 + band } else { 22.0 + band })
        .gap(if phone { 10.0 } else { 16.0 })
        .gradient(black(0.72), black(0.0))
        .child(
            player_circle(&icons::BACK, &shortcuts::hint(crate::t!("Back"), shortcuts::Do::Leave), btn)
                .key("player-back")
                .tv()
                .on_press(|s: &mut State, tx: &mut Tx| {
                    #[cfg(engine)]
                    if s.multiview.is_some() { s.alongside_back(tx); return; }
                    s.stop(tx);
                }),
        )
        .child(title.child(label(name, if phone { 18.0 } else if tv { tv_metrics::PLAYER_TITLE } else { 20.0 }, if tv { tv_metrics::PLAYER_TITLE_WEIGHT } else { 600.0 }, Color::WHITE).truncate()));
    #[cfg(engine)]
    let top = {
        // The clock shrinks/truncates against the title (grow + min_w 0 above) and the
        // quality badge instead of painting over them when the title is long.
        let mut clock = col().h(btn).justify_center().items_end().gap(3.0).min_w(0.0).shrink().child(label(
            crate::backend::wall_time(0.0),
            if tv { tv_metrics::PLAYER_CLOCK } else { 18.0 },
            600.0,
            Color::WHITE,
        ).truncate().min_w(0.0));
        if dur > 0.0 {
            let rate = p.video.as_ref().map_or(1.0, |v| v.speed());
            clock = clock.child(label(
                crate::tf!("chrome.endsAt", "time" => crate::backend::wall_time((dur - t) / rate)),
                if tv { tv_metrics::PLAYER_ENDS } else { 13.0 },
                400.0,
                white(0.7),
            ).truncate().min_w(0.0));
        }
        let top = if phone { top } else { top.child(clock) };
        if let Some(badge) = p.video.as_ref().and_then(|v| v.badge()) {
            top.child(
                el().key("quality")
                    .mt((btn - if phone || tv { 24.0 } else { 28.0 }) / 2.0)
                    .h(if phone || tv { 24.0 } else { 28.0 })
                    .px(if phone { 8.0 } else { 10.0 })
                    .center()
                    .radius(8.0)
                    .fill(white(0.20))
                    .border(1.0, white(0.18))
                    .hover_fill(white(0.32))
                    .cursor(Cursor::Pointer)
                    .help(crate::t!("Stream details")).label(crate::t!("Stream details")).role("button")
                    .tv()
                    .on_press(|s: &mut State| {
                        if let Some(p) = &mut s.play {
                            p.stats_open = !p.stats_open;
                            p.player_menu = None;
                            p.player_more = false;
                            p.shown_until = s.clock + 3.0;
                        }
                    })
                    .child({
                        let (resolution, suffix) = badge.split_once(' ').unwrap_or((&badge, ""));
                        let mut marks = row().items_center().gap(6.0)
                            .child(quality_wordmark(resolution, if phone { 10.0 } else { 12.0 }));
                        if !suffix.is_empty() { marks = marks.child(label(suffix, 12.0, 600.0, Color::WHITE)); }
                        marks
                    }),
            )
        } else {
            top
        }
    };
    // The simplified (phone/TV/compact desktop) top row gets an always-visible Stream info
    // circle beside the compact quality badge (both toggle the panel) only when an engine video
    // panel can actually mount; desktop dense keeps the clock + quality-badge entry.
    #[cfg(engine)]
    let stats_available = p.video.is_some();
    #[cfg(not(engine))]
    let stats_available = false;
    let top = if centre && stats_available {
        top.child(
            player_circle(&icons::INFO, crate::t!("Stream info"), btn)
                .key("stream-info")
                .tv()
                .on_press(|s: &mut State| {
                    if let Some(p) = &mut s.play {
                        #[cfg(engine)]
                        if p.video.is_some() {
                            p.stats_open = !p.stats_open;
                        } else {
                            p.stats_open = false;
                        }
                        #[cfg(not(engine))]
                        { p.stats_open = false; }
                        p.player_menu = None;
                        p.player_more = false;
                        p.shown_until = s.clock + 3.0;
                    }
                }),
        )
    } else {
        top
    };
    // TV player scrim: a 150pt black .65 top gradient (Compose's player treatment) so the
    // title/clock stay legible over bright frames. This is player-only — the browse top bar
    // keeps its no-backing-shade rule above. Layout/opacity transition are unchanged.
    let top = if on_tv() { top.gradient(black(0.65), black(0.0)) } else { top };
    // TV-only focus stop (focusable(tv)): the knob's group scale is its focus
    // treatment, so it gets the inner ring (flush inside the bar box, never
    // spilling into the panel padding) plus the 60ms TV growth curve instead of
    // the slower pointer-hover 140/160ms knob track desktop keeps.
    let seek = el()
        .key("seek")
        .w(seek_w)
        .h(seek_h)
        .center()
        .cursor(Cursor::Pointer)
        .focusable(tv).press_on_return().tv_inner_ring()
        .hover_group().hover_motion(
            if tv { card_grow_curve() } else { rune::Anim::new(rune::Curve::tween(0.14, rune::Easing::EASE_OUT)) },
            if tv { card_grow_curve() } else { rune::Anim::new(rune::Curve::tween(0.16, rune::Easing::EASE_OUT)) },
        )
        .help(if tv { crate::t!("chrome.seekTv") } else { crate::t!("Seek") }).label(crate::t!("Seek")).role("slider")
        // Instant: a pointer move otherwise commits on the layout spring, and the tip glided after the cursor.
        .on_pointer_move_local(|s: &mut State, e: rune::PointerEvent, tx: &mut Tx| {
            tx.instant();
            if let Some(p) = &mut s.play {
                if e.w > 0.0 {
                    p.hover_at = Some((e.x / e.w).clamp(0.0, 1.0));
                }
            }
        })
        .on_hover_change(|s: &mut State, on: bool, _: &mut Tx| {
            if !on {
                if let Some(p) = &mut s.play {
                    p.hover_at = None;
                }
            }
        })
        .on_drag(move |s: &mut State, d: &mut rune::Drag, _: &mut Tx| {
            if d.w <= 0.0 { return; }
            let Some(p) = &s.play else { return };
            if p.duration <= 0.0 { return; }
            let dur = p.duration;
            // End of the region at hand, in media seconds: what is in memory plus the disk runway, or all of a file here.
            #[cfg(engine)]
            let precached_end = if p.stream.last.place == crate::backend::Place::Here { dur } else { p.stream.last.read_to + p.stream.last.ahead + p.stream.last.disk_ahead };
            #[cfg(not(engine))]
            let precached_end = 0.0;
            let shown_t = p.time();
            let at = (d.x / d.w).clamp(0.0, 1.0) as f64 * dur;
            let up = d.phase == Phase::Up;
            // Where the intro ends and the credits begin are felt as well as the steady ones.
            let marks: Vec<f32> = p.item.intro.into_iter().flatten().chain(p.item.credits.map(|c| c[0])).map(|t| (t / dur) as f32).collect();
            haptics::sought(d, 0.0, &marks);
            if let Some(p) = &mut s.play {
                p.shown_until = s.clock + 3.0;
                p.scrub = if up { None } else { Some(at) };
            }
            // Live scrub preview inside the precached region: seeking there is a disk-cache hit,
            // so the picture follows the drag with real frames. Outside it, seeking mid-drag would
            // stall on the network, so the preview only lands on release.
            if up || (at <= precached_end && (at - shown_t).abs() > 1.5) {
                s.seek_to(at);
            }
        })
        .child({
            // What's read ahead: RAM buffer (lighter still) inside the disk-cache lead (faintest),
            // behind the played part. The disk segment ends where contiguous cached media runs out;
            // its time position is estimated from bytes (the file's bitrate varies), so it never
            // draws behind the RAM segment it contains.
            #[cfg(engine)]
            let loaded = if dur > 0.0 && p.stream.last.read_to > 0.0 {
                ((p.stream.last.read_to + p.stream.last.ahead) / dur) as f32
            } else {
                0.0
            };
            // A file on this device, or on the user's own server, is all there: the whole track says so, white for
            // here and blue for the server, with what is in memory lighter on top.
            #[cfg(engine)]
            let whole = match p.stream.last.place {
                crate::backend::Place::Internet => None,
                crate::backend::Place::Here => Some(white(0.4)),
                crate::backend::Place::Home | crate::backend::Place::Away => Some(c(0x7FB3FF).alpha(0.5)),
            };
            #[cfg(not(engine))]
            let whole: Option<Color> = None;
            #[cfg(engine)]
            let loaded_disk = if dur > 0.0 && p.stream.last.disk_ahead > 0.0 {
                (((p.stream.last.read_to + p.stream.last.ahead + p.stream.last.disk_ahead) / dur) as f32).max(loaded)
            } else {
                loaded
            };
            #[cfg(not(engine))]
            let (loaded, loaded_disk) = (0.0f32, 0.0f32);
            el().w(seek_w)
                .h(4.0)
                .radius(2.0)
                .fill(whole.unwrap_or(white(0.2)))
                .child(
                    el().pin(Some(0.0), Some(0.0), None, Some(0.0))
                        .w(seek_w * loaded_disk.clamp(0.0, 1.0))
                        .radius(2.0)
                        .fill(white(0.27)),
                )
                .child(
                    el().pin(Some(0.0), Some(0.0), None, Some(0.0))
                        .w(seek_w * loaded.clamp(0.0, 1.0))
                        .radius(2.0)
                        .fill(white(0.4)),
                )
                .child(
                    el().pin(Some(0.0), Some(0.0), None, Some(0.0))
                        .w(seek_w * fraction.clamp(0.0, 1.0))
                        .radius(2.0)
                        .fill(Color::WHITE),
                )
        })
        .child(if tv {
            let knob = tv_metrics::PLAYER_KNOB;
            let knob_x = (seek_w * fraction.clamp(0.0, 1.0) - knob / 2.0).clamp(0.0, (seek_w - knob).max(0.0));
            el().pin(Some(knob_x), Some((seek_h - knob) / 2.0), None, None).size(knob, knob).radius(knob / 2.0)
                .fill(Color::WHITE).shadow(2.0, 6.0, black(0.65))
                .group_scale(1.5)
        } else { el() });
    // Desktop never wraps: a tight desktop row collapses overflow controls into the
    // More pill on this same controls row (see desktop_dense_plan).
    let buttons = row().gap(bar_gap).items_center();
    // The simplified tier (phone + TV) uses the centre transport + bottom row, not the old
    // desktop dense row, so every control is one coherent touch/D-pad scope.
    // Where it can't play, why it can't is there instead.
    // In Multiview the chosen pane is still the one `play` drives, so the phone's transport pauses/resumes it too.
    if centre && !panels_any && p.error.is_none() && p.waits.is_none() {
        root = root.child(centre_transport(p, playing, phone, span.is_some()));
    }
    let (face, word) = pause_face(p.error.is_some(), playing, p.waits.is_some() || p.loading() || p.stalled() || p.finding);
    let mut buttons = if centre { buttons } else { buttons.child(
        row()
            .key("pause")
            .h(if phone || tv { btn } else { 48.0 })
            .pl(if phone { 12.0 } else if tv { 12.0 } else { 14.0 })
            .pr(if phone { 16.0 } else if tv { 17.0 } else { 20.0 })
            .radius(if phone || tv { btn / 2.0 } else { 24.0 })
            .gap(6.0)
            .items_center()
            .fill(white(0.20))
            .hover_fill(white(0.32))
            .border(1.0, white(0.18))
            .cursor(Cursor::Pointer)
            .help(shortcuts::hint("Play or pause", shortcuts::Do::Pause))
            .tv()
            .on_act(|s: &mut State| {
                s.toggle_player();
                // Unpin: resuming from pinned (hidden-pause) controls must auto-hide again
                // in 3s instead of sticking; while paused the controls show regardless.
                if let Some(p) = &mut s.play {
                    p.controls_pinned = false;
                    p.shown_until = s.clock + 3.0;
                }
            })
            .children(face.map(|face| icon(face, if phone { 20.0 } else if tv { tv_metrics::PLAYER_PILL_ICON } else { 26.0 }).color(Color::WHITE)))
            .child(label(
                word,
                if phone { 14.0 } else if tv { tv_metrics::PLAYER_PILL_LABEL } else { 15.0 },
                600.0,
                Color::WHITE,
            ))) };
    if !centre && dense_plan.skips {
        for (image, help, key, delta) in [
            (&icons::REWIND, shortcuts::hint("Back 10 s", shortcuts::Do::Seek(-10)), "rewind", -10.0),
            (&icons::FORWARD, shortcuts::hint("Forward 10 s", shortcuts::Do::Seek(10)), "forward", 10.0),
        ] {
            buttons = buttons.child(player_circle(image, &help, btn).key(key).tv().on_act(
                move |s: &mut State| {
                    if let Some(p) = &s.play {
                        s.seek_to(p.time() + delta);
                    }
                },
            ));
        }
    }
    if dense_plan.next && !p.queue.is_empty() {
        buttons = buttons.child(
            player_circle(&icons::NEXT, &shortcuts::hint("Next episode", shortcuts::Do::Next), btn).label("Next episode")
                .key("player-next").tv()
                .on_act(|s: &mut State, tx: &mut Tx| s.next(tx)),
        );
    }
    let volume_max = p.volume_max();
    let volume = volume_help(p.muted, (p.volume.min(volume_max) * 100.0).round(), desktop_layout(), true);
    // Inline volume slider beside the mute button, spanning the active engine's real
    // range (0..200% past the midpoint tick where boost exists as software gain in the
    // audio worker; 0..100% on Android exo/mpv, whose ceiling is 1.0 — no dead boost
    // half and no tick). Hidden in the compact controls row.
    // It sits behind the mute button in the row but is deliberately NOT a focus stop
    // (volume_slider_focusable): Left/Right must traverse from Mute past it to the
    // controls on its right, and on TV the remote's volume keys drive system volume.
    // Pointer/touch dragging is unaffected.
    let volume_slider = if compact {
        el().size(0.0, 0.0)
    } else {
        let frac = volume_fraction(p.volume, volume_max);
        // The native TV slider (88pt, was 104pt at the preview scale): with the icon-only
        // Audio button and the 5pt gap, the full row fits the 878pt native bar (see
        // player_row_density), including the wider labelled sleep pill while a timer runs.
        let (vw, vh) = if tv { (tv_metrics::PLAYER_VOLUME_W, tv_metrics::PLAYER_VOLUME_H) } else { (110.0, 30.0) };
        let tick_y = (vh - 12.0) / 2.0;
        let knob_y = (vh - 10.0) / 2.0;
        // Inset track + knob travel (see volume_slider_geometry): the knob, 15pt
        // visual on TV, never crosses the slider's ends, and dragging maps over
        // the track span the knob centre actually travels.
        let (track_x, track_w, knob_x, fill_w) = volume_slider_geometry(vw, frac, tv);
        el().key("volume-slider").w(vw).h(vh).center().cursor(Cursor::Pointer)
            .help(if tv { "Volume (use the remote's volume keys)" } else if volume_max > 1.5 { "Volume (up to 200%)" } else { "Volume" })
            .focusable(volume_slider_focusable(tv)).no_focus_ring()
            .hover_group().hover_motion(rune::Curve::tween(0.14, rune::Easing::EASE_OUT), rune::Curve::tween(0.16, rune::Easing::EASE_OUT))
            .on_drag(move |s: &mut State, d: &mut rune::Drag, _: &mut Tx| {
                if d.w <= 0.0 { return; }
                let target = volume_from_fraction((d.x - track_x) / track_w.max(1.0), volume_max);
                if let Some(p) = &mut s.play {
                    p.shown_until = s.clock + 3.0;
                    p.adjust_volume(Some(target - p.volume));
                }
            })
            .child(el().pin(Some(track_x), Some((vh - 4.0) / 2.0), None, None).w(track_w).h(4.0).radius(2.0).fill(white(0.25))
                .child(el().h_full().w(fill_w).fill(Color::WHITE)))
            // The midpoint tick marks 100% inside the boost range; with no boost
            // (max 1.0) 100% is the track end, so the tick would only sit on the knob.
            .child(if volume_max > 1.5 {
                el().pin(Some(vw * 0.5 - 1.0), Some(tick_y), None, None).size(2.0, 12.0).fill(white(0.4))
            } else {
                el().size(0.0, 0.0)
            })
            .child(el().pin(Some(knob_x), Some(knob_y), None, None).size(10.0, 10.0).radius(5.0).fill(Color::WHITE)
                .group_scale(if tv { 1.5 } else { 1.0 }))
    };
    // With no room for the slider beside it, the button opens it.
    let slider_in_row = dense_plan.volume;
    let volume = if tv { crate::t!("Turn the sound back up").to_string() } else if slider_in_row { volume } else { crate::tf!("chrome.volumePercent", "percent" => (if p.muted { 0.0 } else { (p.volume.min(volume_max) * 100.0).round() }) as i64) };
    if dense_plan.mute {
        buttons = buttons
            .child(
                player_circle(
                    if p.muted || p.volume == 0.0 {
                        &icons::MUTE
                    } else {
                        &icons::SOUND
                    },
                    &volume,
                    btn,
                )
                .key("player-mute").tv()
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    if let Some(p) = &mut s.play {
                        p.shown_until = s.clock + 3.0;
                        if tv {
                            // Back to full, and the button goes.
                            (p.volume, p.muted) = (1.0, false);
                            p.adjust_volume(Some(0.0));
                            tx.focus("pause", true);
                        } else if slider_in_row { p.adjust_volume(None); } else { p.toggle_menu(PlayerMenu::Volume); }
                    }
                }),
            );
    }
    if dense_plan.volume {
        buttons = buttons.child(volume_slider);
    }
    // The time text is secondary dressing (the seek bar carries position): on a narrow row
    // it drops out entirely instead of squeezing the controls, and the spacer can shrink
    // to nothing rather than forcing an overflow. On TV it instead reserves its full
    // formatted width (time_w, sized into the row by player_row_density above) and
    // refuses to shrink, so flex gives up spacer and gaps — never duration digits.
    // A live stream's is over the buttons, at the end of its bar.
    if row_secondary && dense_plan.time && !live {
        let size = if tv { tv_metrics::PLAYER_TIME } else { 14.0 };
        let mut time_label = label(player_time_text(at, dur, false), size, 500.0, white(0.9));
        if tv { time_label = time_label.w(time_w).min_w(time_w).shrink_by(0.0); }
        buttons = buttons.child(time_label.pl(6.0));
    }
    // A recording gone to from its channel.
    if p.is_past() && s.live.return_to.is_some() {
        buttons = buttons.child(row().key("player-live").h(btn).px(14.0).gap(6.0).radius(btn / 2.0).items_center().fill(white(0.2)).hover_fill(white(0.32)).cursor(Cursor::Pointer).help(crate::t!("Back to live")).label(crate::t!("Back to live")).tv()
            .on_act(|s: &mut State| s.go_live()).child(el().size(8.0, 8.0).radius(4.0).fill(c(0xFF5A62))).child(label(crate::t!("Live"), 14.0, 700.0, Color::WHITE)));
    }
    buttons = buttons.child(el().grow(1.0).min_w(0.0));
    // First of the right-hand group: it is only there while playing, so pausing moves none of the others.
    #[cfg(target_os = "android")]
    if dense_plan.pip {
        buttons = buttons.child(
            player_circle(&icons::PIP, crate::t!("Picture in picture"), btn)
                .key("player-pip")
                .on_press(|s: &mut State| {
                    if !s.play.as_ref().is_some_and(|p| p.playing()) { return; }
                    if let Some(p) = &mut s.play {
                        p.close_panels();
                        p.shown_until = s.clock + 3.0;
                    }
                    crate::android::enter_pip();
                }),
        );
    }
    #[cfg(not(target_os = "android"))]
    if dense_plan.pip {
        buttons = buttons.child(player_circle(&icons::PIP, &shortcuts::hint(crate::t!("Small player, over your other windows"), shortcuts::Do::Small), btn).label(crate::t!("Small player")).key("player-small")
            .on_press(|s: &mut State, tx: &mut Tx| s.set_small(true, tx)));
    }
    // Play on / Devices lives with the other session controls, not up by the clock.
    #[cfg(linked)]
    if crate::devices::linked() && row_secondary && dense_plan.devices {
        buttons = buttons.child(
            player_circle(&icons::DEVICES, &shortcuts::hint(crate::t!("Play on another device"), shortcuts::Do::Devices), btn).label(crate::t!("Play on another device"))
                .key("player-devices")
                .tv()
                .on_press(|s: &mut State| { crate::devices::show(s, None); s.devices.over_button = true; }),
        );
    }
    if dense_plan.room {
        rooms::note_room_button();
        // Only while a room is on; one begins in Devices. A computer's puts the sidebar away too, a remote goes into it.
        let on = crate::rooms::beside(s);
        let room = player_circle(&icons::CHAT, crate::t!("Watch together"), btn).label(crate::t!("Watch together"))
            .key("player-room").tv()
            .on_press(move |s: &mut State, tx: &mut Tx| if on && !on_tv() { crate::rooms::show_side(s, false) } else { rooms::open_room(s, tx, "player-room") });
        let room = if on { room.fill(white(0.32)).border(1.0, white(0.3)) } else { room };
        buttons = buttons.child(room);
    }
    #[cfg(engine)]
    // Audio track switching seeks to the current position, which a live stream cannot do: it has its subtitles there.
    if p.video.is_some() && direct_tracks {
        let words = if live { crate::t!("Subtitles") } else { crate::t!("Audio & subtitles") };
        if dense_plan.tracks {
        // Icon-only when compact or via the overflow plan; labelled pill when there is room.
        let tracks = if !dense_plan.tracks_label {
            player_circle(&icons::CAPTIONS, &shortcuts::hint(words, shortcuts::Do::Tracks), btn).label(words).key("player-tracks")
        } else {
            row()
                .key("player-tracks")
                .h(btn)
                .px(20.0)
                .gap(8.0)
                .radius(22.0)
                .items_center()
                .fill(white(0.20))
                .hover_fill(white(0.32))
                .border(1.0, white(0.18))
                .cursor(Cursor::Pointer)
                .child(icon(&icons::CAPTIONS, 18.0).color(Color::WHITE))
                .child(label(words, 15.0, 600.0, Color::WHITE))
        };
        buttons = buttons.child(tracks.tv().on_press(|s: &mut State| {
            if let Some(p) = &mut s.play {
                p.toggle_menu(PlayerMenu::Tracks);
            }
        }));
        }
        let rate = p.video.as_ref().map_or(1.0, |v| v.speed());
        let speed = if rate == 1.0 {
            player_circle(&icons::SPEED, crate::t!("Speed"), btn)
        } else {
            el().size(btn, btn)
                .radius(btn / 2.0)
                .center()
                .fill(white(0.20))
                .hover_fill(white(0.32))
                .border(1.0, white(0.18))
                .cursor(Cursor::Pointer)
                .help(crate::t!("Speed")).label(crate::t!("Speed"))
                .child(label(format!("{rate}×"), if tv { 11.0 } else { 13.0 }, 700.0, Color::WHITE))
        };
        if row_secondary && dense_plan.speed {
            buttons = buttons.child(speed.key("speed").tv().on_press(|s: &mut State| {
                if let Some(p) = &mut s.play {
                    p.toggle_menu(PlayerMenu::Speed);
                }
            }));
        }
    }
    if p.is_live() && dense_plan.sources {
        buttons = buttons.child(player_circle(&icons::LAYERS, &shortcuts::hint(crate::t!("Streams"), shortcuts::Do::Streams), btn).label(crate::t!("Streams")).key("player-streams").tv()
            .on_press(|s: &mut State, tx: &mut Tx| s.open_player_streams("player-streams", tx)));
    }
    if p.is_live() && dense_plan.episodes {
        buttons = buttons.child(player_circle(&icons::LIBRARY, &shortcuts::hint(crate::t!("On now"), shortcuts::Do::OnNow), btn).label(crate::t!("On now")).key("player-on-now").tv()
            .on_press(|s: &mut State, tx: &mut Tx| s.open_on_now("player-on-now", tx)));
    }
    // A computer's toolbar has Watch alongside only when the row already has the slack; elsewhere the More pill
    // carries it in the sheet, and the dense plan never leaves it without either.
    if dense_plan.alongside {
        buttons = buttons.child(player_circle(&icons::PLUS, crate::t!("Watch alongside"), btn).label(crate::t!("Watch alongside"))
            .key("player-alongside").tv().on_press(|s: &mut State, tx: &mut Tx| start_alongside(s, tx, "player")));
    }
    // Sources and Episodes popovers (VOD with a known title; episodes only for shows).
    if p.item.tmdb.is_some() && !p.is_live() && row_secondary {
        if dense_plan.sources {
        buttons = buttons.child(
            player_circle(&icons::LAYERS, &shortcuts::hint(crate::t!("Sources"), shortcuts::Do::Copies), btn).label(crate::t!("Sources"))
                .key("player-sources")
                .tv()
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.open_player_sources();
                    if tx.focus_visible() { tx.focus_when_shown("close-sources", true); }
                }),
        );
        }
        if p.item.show && dense_plan.episodes {
            buttons = buttons.child(
                player_circle(&icons::LIBRARY, &shortcuts::hint(crate::t!("Episodes"), shortcuts::Do::Episodes), btn).label(crate::t!("Episodes"))
                    .key("player-episodes")
                    .tv()
                    .on_press(|s: &mut State, tx: &mut Tx| {
                        s.open_player_episodes();
                        if tx.focus_visible() { tx.focus_when_shown("close-episodes", true); }
                    }),
            );
        }
    }
    // The sleep timer: each press steps 15, 30, 60, 90 minutes, then off; set, it shows the minutes left.
    let sleep = match s.sleep {
        Some((at, _)) => row()
            .h(btn)
            .px(if tv { 12.0 } else { 14.0 })
            .gap(if tv { 5.0 } else { 6.0 })
            .radius(22.0)
            .items_center()
            .fill(white(0.32))
            .border(1.0, white(0.3))
            .cursor(Cursor::Pointer)
            .help(crate::t!("Sleep timer")).label(crate::t!("Sleep timer"))
            .child(icon(&icons::MOON, if tv { 15.0 } else { 18.0 }).color(Color::WHITE))
            .child(label(
                format!("{} min", ((at - s.clock) / 60.0).ceil().max(1.0) as i64),
                if tv { tv_metrics::PLAYER_TIME } else { 14.0 },
                600.0,
                Color::WHITE,
            )),
        None => player_circle(&icons::MOON, crate::t!("Sleep timer"), btn),
    };
    if row_secondary && dense_plan.sleep {
        buttons = buttons.child(sleep.key("sleep").tv().on_choose(|s: &mut State| {
            let next = match s.sleep.map(|(_, m)| m) {
                None => Some(15),
                Some(15) => Some(30),
                Some(30) => Some(60),
                Some(60) => Some(90),
                _ => None,
            };
            s.sleep = next.map(|m| (s.clock + m as f64 * 60.0, m));
            if let Some(p) = &mut s.play {
                p.shown_until = s.clock + 3.0;
            }
        }));
    }
    // Fit/Fill: shown on every engine, overlay (Exo) included — the backend applies
    // it live (Backend::set_fill; the exo host zooms its surface, mpv/FFmpeg crop in
    // their own presentation). The row's worst case already counts this circle
    // (player_tv_worst_row's eleventh button, "aspect"), so showing it under Exo
    // again is exactly the row the density tests size for.
    if dense_plan.aspect {
    let aspect = player_circle(&icons::ASPECT, &shortcuts::hint(if filled { crate::t!("Fit") } else { crate::t!("Fill") }, shortcuts::Do::Fill), btn).label(if filled { crate::t!("Fit") } else { crate::t!("Fill") });
    // Lit while the picture fills the screen, like the running sleep timer.
    let aspect = if filled { aspect.fill(white(0.32)).border(1.0, white(0.3)) } else { aspect };
    buttons = buttons.child(
        aspect
            .key("player-aspect")
            .tv()
            .on_switch(filled, move |s: &mut State| if let Some(p) = &mut s.play { p.set_filled(!filled, &mut s.prefs); }),
    );
    }
    #[cfg(not(target_os = "android"))]
    if dense_plan.fullscreen {
    buttons = buttons.child(
        player_circle(
            &icons::FULLSCREEN,
            &shortcuts::hint(if s.fullscreen { crate::t!("Exit fullscreen") } else { crate::t!("Fullscreen") }, shortcuts::Do::FullScreen),
            btn,
        )
        .key("player-fullscreen")
        .tv()
        .on_press(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.set_full_screen(!s.fullscreen, tx);
        }),
    );
    }
    if dense_plan.more {
        buttons = buttons.child(
            row()
                .key("player-more")
                .h(btn)
                .px(if dense_plan.more_label { 14.0 } else { 0.0 })
                .w(if dense_plan.more_label { DESKTOP_DENSE_OVERFLOW_MORE_W } else { btn })
                .gap(6.0)
                .radius(btn / 2.0)
                .center()
                .cursor(Cursor::Pointer)
                .fill(white(0.20))
                .hover_fill(white(0.32))
                .border(1.0, white(0.18))
                .help(crate::t!("More controls")).label(crate::t!("More controls"))
                .tv()
                .on_press(|s: &mut State| {
                    if let Some(p) = &mut s.play {
                        p.close_panels();
                        p.player_more = true;
                        p.shown_until = s.clock + 3.0;
                    }
                })
                .child(icon(&icons::MENU, 18.0).color(Color::WHITE))
                .child(if dense_plan.more_label { label(crate::t!("More"), 13.0, 600.0, Color::WHITE) } else { el() }),
        );
    }
    let bottom = {
        let bottom = col()
            .key("player-bottom")
            .directional_focus()
            .transition(rune::Transition::opacity())
            .pin(Some(0.0), None, Some(0.0), Some(0.0))
            .h(h.min(if phone { 180.0 } else { 260.0 }))
            .pl(pad_l)
            .pr(pad_r)
            .pb(pad_b + bar_bottom_pad)
            .gap(bar_gap)
            .justify_end()
            .gradient(black(0.0), black(0.75));
        let bottom = if p.is_live() {
            let strip = live::player_strip(s, bar_w, if tv { 0.85 } else if phone { 0.88 } else { 1.0 });
            // Only what's held, however little that is of a game, so it's short and ends at live. A channel that is recorded
            // has its programme to go about in instead.
            let short = span.filter(|_| !live::recorded(s)).map(|span| live_bar(p, span, &live::changes(s, span.1 - span.0), (seek_w - 210.0).clamp(60.0, 320.0), seek_h, tv));
            bottom.children(strip).child(row().gap(12.0).items_center().children(short).child(live_mark(s, p, span.is_some(), playing, if tv { tv_metrics::PLAYER_TIME } else { 14.0 }, seek_h))
                .children(live::from_start(s, if tv { tv_metrics::PLAYER_TIME } else { 13.0 }, seek_h)))
        } else {
            bottom.child(seek)
        };
        bottom.child(buttons.w(bar_w))
    };
    // On now takes the buttons' place.
    root = mount_sheets(root.child(top).children((!live::on_now_open(s) && p.in_use.holder.is_none()).then_some(bottom)));
    if windowed && !phone {
        root = root.child(
            el().key("player-drag")
                .pin(Some(0.0), Some(0.0), Some(140.0), None)
                .h(band)
                .window_drag(),
        );
    }
    // The time under the pointer, above the seek bar, with a dot on the bar where it points.
    if let Some(f) = p
        .scrub
        .map(|a| if dur > 0.0 { (a / dur) as f32 } else { 0.0 })
        .or(p.hover_at)
        .filter(|_| dur > 0.0)
    {
        let seek_left = pad_l;
        let seek_track_w = bar_w;
        let x = (seek_left + seek_track_w * f - 32.0).clamp(pad_l, (w - pad_r - 64.0).max(pad_l));
        let bottom_gap = seek_bottom;
        // The bar sits centred in its row (simplified one-row, the two-row seek row, or the desktop row).
        let dot = if tv { 12.0 } else { 14.0 };
        let seek_center = seek_bottom - seek_h * 0.5;
        root = root.child(
            el().key("seek-dot")
                .pin(
                    Some(seek_left + seek_track_w * f - dot / 2.0),
                    None,
                    None,
                    Some(seek_center - dot / 2.0),
                )
                .size(dot, dot)
                .radius(dot / 2.0)
                .fill(Color::WHITE)
                .shadow(1.0, 4.0, black(0.6)),
        );
        root = root.child(
            el().key("seek-tip")
                .pin(Some(x), None, None, Some(bottom_gap))
                .w(if tv { 54.0 } else { 64.0 })
                .h(if tv { 24.0 } else { 28.0 })
                .center()
                .radius(if tv { 7.0 } else { 8.0 })
                .fill(c(0x404040).alpha(0.80))
                .border(1.0, white(0.18))
                .child(label(clock_text(f as f64 * dur), if tv { 11.0 } else { 13.0 }, 600.0, Color::WHITE)),
        );
    }
    if p.player_menu == Some(PlayerMenu::Volume) && dense_plan.mute && !dense_plan.volume && !tv {
        root = root.child(volume_menu(p, h));
    }
    #[cfg(engine)]
    if p.stats_open_active() {
        if let Some(v) = &p.video {
            root = root.child(stats_panel(v.as_ref(), p, t, !windowed, w, h, phone, pad_t, pad_r, pad_l, seek_bottom));
        }
    }
    #[cfg(engine)]
    if p.player_menu == Some(PlayerMenu::Speed) {
        if let Some(v) = &p.video {
            let now = v.speed();
            let pin_bottom = if phone || tv { seek_bottom + if tv { 12.0 } else { 14.0 } } else { 120.0 };
            let top_reserve = if phone || tv { 56.0 } else { 24.0 };
            let list_max_h = (h - pin_bottom - top_reserve - 12.0).max(if tv { 41.0 } else { 36.0 });
            let mut menu = col()
                .key("speeds")
                .pin(None, None, Some(pad_r), Some(pin_bottom))
                .w(if tv { tv_metrics::PLAYER_MENU_W } else { 150.0 })
                .py(6.0)
                .radius(18.0)
                .fill(c(0x404040).alpha(0.80))
                .border(1.0, white(0.18))
                .role("dialog").label(crate::t!("Playback speed")).lang(crate::i18n::tag())
                .modal(true, |s: &mut State| {
                    if let Some(p) = &mut s.play { p.player_menu = None; p.shown_until = s.clock + 3.0; }
                })
                .directional_focus();
            let mut list = col()
                .key("speeds-list")
                .w_full()
                .min_h(0.0)
                .max_h(list_max_h)
                .scroll(ScrollSpec::default())
                .scroll_margin(10.0)
                .scroll_edge_fade(10.0);
            for rate in [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0] {
                let mut speed_row = row()
                        .key(format!("speed-{rate}"))
                        .w_full()
                        .items_center()
                        .px(if tv { 15.0 } else { 18.0 })
                        .py(if tv { 8.0 } else { 9.0 })
                        .cursor(Cursor::Pointer)
                        .hover_fill(white(0.1))
                        // Inner ring: the row is flush with the menu panel's side edges.
                        .tv().tv_inner_ring()
                        .on_choose(move |s: &mut State| {
                            if let Some(p) = &mut s.play {
                                if let Some(v) = &p.video {
                                    v.set_speed(rate);
                                }
                                p.player_menu = None;
                                p.shown_until = s.clock + 3.0;
                            }
                        })
                        .child(
                            label(
                                if rate == now { "✓" } else { "" },
                                if tv { 14.0 } else { 16.0 },
                                600.0,
                                Color::WHITE,
                            )
                            .w(if tv { 22.0 } else { 26.0 }),
                        )
                        .child(label(
                            if rate == 1.0 {
                                "Normal".to_string()
                            } else {
                                format!("{rate}×")
                            },
                            if tv { tv_metrics::PLAYER_TIME } else { 14.0 },
                            500.0,
                            Color::WHITE,
                        ));
                if rate == now { speed_row = speed_row.autofocus(); }
                list = list.child(speed_row);
            }
            menu = menu.child(list);
            root = root.child(menu);
        }
    }
    #[cfg(engine)]
    if p.player_menu == Some(PlayerMenu::Tracks) {
        if let Some(v) = &p.video {
            root = root.child(tracks_panel(s, p, v.as_ref(), live, h, w, phone, pad_l, pad_r, seek_bottom));
        }
    }
    if p.player_menu == Some(PlayerMenu::FindSubtitles) { root = root.children(find_subs::panel(s, p, w, h, pad_t, pad_l, pad_r)); }
    if setting_subtitles { root = root.children(subs::panel(s, p, w, h, pad_t, pad_l, pad_r)); }
    if p.player_more {
        root = root.child(player_more_sheet(s, p, w, h, pad_t, pad_b, pad_l, pad_r));
    }
    root
}

/// Simplified (phone/TV) "More" bottom sheet: re-homes every secondary player control that no
/// longer sits in the primary row (audio & subtitles, speed, sources, episodes, next episode,
/// sleep timer, volume, cast/devices, Fit/Fill, fullscreen, live channel keys). Docked above
/// the bottom safe area, centred within the usable width, scrollable on short landscape phones;
/// TV uses the TV row/sheet tokens and explicit selection focus when opening sub-panels.
fn player_more_sheet(s: &State, p: &Play, w: f32, h: f32, pad_t: f32, pad_b: f32, pad_l: f32, pad_r: f32) -> El {
    let filled = p.filled(w, h);
    let tv = on_tv();
    let avail = (w - pad_l - pad_r).max(240.0);
    let sheet_w = avail.min(if tv { tv_metrics::DEVICES_PANEL_MAX_W } else { 440.0 });
    let max_h = (h - pad_t - pad_b - 110.0).max(140.0);
    let row_h = if tv { tv_metrics::CTX_ROW_H } else { 46.0 };
    let row_px = if tv { 15.0 } else { 16.0 };
    let row_gap = if tv { 10.0 } else { 12.0 };
    let row_icon = if tv { 18.0 } else { 20.0 };
    let row_title = if tv { tv_metrics::SETTINGS_TITLE } else { 14.5 };
    let row_value = if tv { tv_metrics::CONTROL_LABEL_SM } else { 13.0 };
    let row_btn = |key: &str, ic: &'static rune::Icon, title: &str, value: Option<String>, help: &str| -> El {
        let mut r = row()
            .key(key.to_string())
            .w_full()
            .h(row_h)
            .px(row_px)
            .gap(row_gap)
            .items_center()
            .radius(if tv { 8.0 } else { 10.0 })
            .cursor(Cursor::Pointer)
            .hover_fill(white(0.09))
            .focusable(true)
            .press_on_return()
            .help(help.to_string())
            .tv()
            .tv_inner_ring()
            .child(icon(ic, row_icon).color(Color::WHITE))
            .child(label(title, row_title, 500.0, Color::WHITE).grow(1.0).truncate());
        if let Some(v) = value {
            r = r.child(label(v, row_value, 500.0, white(0.7)).shrink());
        }
        r
    };
    let mut body = col().w_full().gap(2.0).px(if tv { 4.0 } else { 6.0 }).pb(if tv { 6.0 } else { 8.0 });
    let live = p.is_live();
    if live {
        body = body.child(row_btn("more-on-now", &icons::LIBRARY, crate::t!("On now"), None, &shortcuts::hint(crate::t!("On now"), shortcuts::Do::OnNow))
            .on_press(|s: &mut State, tx: &mut Tx| s.open_on_now("player-more", tx)));
    }
    if live && s.can_choose_stream() {
        body = body.child(row_btn("more-streams", &icons::LAYERS, crate::t!("Streams"), None, &shortcuts::hint(crate::t!("Streams"), shortcuts::Do::Streams))
            .on_press(|s: &mut State, tx: &mut Tx| s.open_player_streams("player-more", tx)));
    }
    if alongside_here(s) {
        // Phone and TV reach Watch alongside here; a desktop More sheet keeps the `more-` prefix so its toolbar key stays unique.
        let key = if desktop_layout() { "more-alongside" } else { "player-alongside" };
        body = body.child(row_btn(key, &icons::PLUS, crate::t!("Watch alongside"), None, crate::t!("Watch alongside"))
            .on_press(|s: &mut State, tx: &mut Tx| start_alongside(s, tx, "player-more")));
    }
    #[cfg(engine)]
    if let Some(v) = &p.video {
        let live_subtitles = live && v.tracks().iter().any(|t| t.kind == 2 && t.readable);
        if !live || live_subtitles {
            // Same selection the Tracks panel focuses (selected/first audio track, else Subtitles Off),
            // and the speed menu's current-speed row. Request explicitly on TV so replacing the
            // More modal cannot leave focus on the vanished trigger or the old More row.
            let tracks_focus = {
                let tracks = v.tracks();
                let audio_target = if tracks.iter().any(|t| t.kind == 1 && t.index == v.audio_track()) {
                    Some(v.audio_track())
                } else {
                    tracks.iter().find(|t| t.kind == 1).map(|t| t.index)
                };
                audio_target.filter(|_| !live).map(|i| format!("track-{i}")).unwrap_or_else(|| "subtitle-off".to_string())
            };
            let words = if live { crate::t!("Subtitles") } else { crate::t!("Audio & subtitles") };
            let speed_focus = format!(
                "speed-{}",
                [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0]
                    .into_iter()
                    .find(|r| (*r - v.speed()).abs() < 0.01)
                    .unwrap_or(1.0)
            );
            body = body.child(
                row_btn("more-tracks", &icons::CAPTIONS, words, None, &shortcuts::hint(words, shortcuts::Do::Tracks))
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        if let Some(p) = &mut s.play {
                            p.player_more = false;
                            p.stats_open = false;
                            p.player_menu = Some(PlayerMenu::Tracks);
                            p.shown_until = s.clock + 3.0;
                        }
                        if tv { tx.focus_when_shown(tracks_focus.clone(), true); }
                    }),
            );
            if !live { body = body.child(
                row_btn(
                    "more-speed",
                    &icons::SPEED,
                    crate::t!("Playback speed"),
                    Some(if v.speed() == 1.0 { crate::t!("Normal").to_string() } else { format!("{}×", v.speed()) }),
                    crate::t!("Playback speed"),
                )
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    if let Some(p) = &mut s.play {
                        p.player_more = false;
                        p.stats_open = false;
                        p.player_menu = Some(PlayerMenu::Speed);
                        p.shown_until = s.clock + 3.0;
                    }
                    if tv { tx.focus_when_shown(speed_focus.clone(), true); }
                }),
            ); }
        }
    }
    if p.item.tmdb.is_some() && !live {
        body = body.child(
            row_btn("more-sources", &icons::LAYERS, crate::t!("Sources"), None, &shortcuts::hint(crate::t!("Sources"), shortcuts::Do::Copies))
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    if let Some(p) = &mut s.play { p.close_panels(); p.shown_until = s.clock + 3.0; }
                    s.open_player_sources();
                    if tv || tx.focus_visible() { tx.focus_when_shown("close-sources", true); }
                }),
        );
        if p.item.show {
            body = body.child(
                row_btn("more-episodes", &icons::LIBRARY, crate::t!("Episodes"), None, &shortcuts::hint(crate::t!("Episodes"), shortcuts::Do::Episodes))
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        if let Some(p) = &mut s.play { p.close_panels(); p.shown_until = s.clock + 3.0; }
                        s.open_player_episodes();
                        if tv || tx.focus_visible() { tx.focus_when_shown("close-episodes", true); }
                    }),
            );
        }
    }
    if !p.queue.is_empty() {
        body = body.child(
            row_btn("more-next", &icons::NEXT, crate::t!("Next episode"), None, &shortcuts::hint(crate::t!("Next episode"), shortcuts::Do::Next))
                .on_act(|s: &mut State, tx: &mut Tx| {
                    if let Some(p) = &mut s.play { p.close_panels(); p.shown_until = s.clock + 3.0; }
                    s.next(tx);
                    if let Some(p) = &mut s.play { p.shown_until = s.clock + 3.0; }
                }),
        );
    }
    let sleep_value = s.sleep.map(|(at, _)| format!("{} min", ((at - s.clock) / 60.0).ceil().max(1.0) as i64));
    body = body.child(
        row_btn("more-sleep", &icons::MOON, crate::t!("Sleep timer"), Some(sleep_value.unwrap_or_else(|| crate::t!("Off").to_string())), crate::t!("Sleep timer"))
            .on_press(|s: &mut State| {
                let next = match s.sleep.map(|(_, m)| m) {
                    None => Some(15),
                    Some(15) => Some(30),
                    Some(30) => Some(60),
                    Some(60) => Some(90),
                    _ => None,
                };
                s.sleep = next.map(|m| (s.clock + m as f64 * 60.0, m));
                if let Some(p) = &mut s.play {
                    p.player_more = false;
                    p.shown_until = s.clock + 3.0;
                }
            }),
    );
    // Mute + volume slider: the slider and mute button moved off the primary bottom row.
    {
        let volume_max = p.volume_max();
        let volume = volume_help(p.muted, (p.volume.min(volume_max) * 100.0).round(), desktop_layout(), false);
        let mute_btn = player_circle(
            if p.muted || p.volume == 0.0 { &icons::MUTE } else { &icons::SOUND },
            &volume,
            if tv { tv_metrics::PLAYER_BTN } else { PHONE_BTN },
        )
        .key("more-volume-mute")
        .tv()
        .on_press(|s: &mut State| {
            if let Some(p) = &mut s.play {
                p.adjust_volume(None);
                p.shown_until = s.clock + 3.0;
            }
        });
        let frac = volume_fraction(p.volume, volume_max);
        let (vw, vh) = if tv { (190.0, tv_metrics::PLAYER_VOLUME_H) } else { (140.0, 30.0) };
        let tick_y = (vh - 12.0) / 2.0;
        let knob_y = (vh - 10.0) / 2.0;
        let (track_x, track_w, knob_x, fill_w) = volume_slider_geometry(vw, frac, tv);
        let slider = el()
            .key("volume-slider")
            .w(vw)
            .h(vh)
            .center()
            .cursor(Cursor::Pointer)
            .help(if volume_max > 1.5 { crate::t!("chrome.volumeUpTo200") } else { crate::t!("Volume") }).label(crate::t!("Volume")).role("slider")
            .focusable(volume_slider_focusable(false))
            .no_focus_ring()
            .hover_group()
            .hover_motion(rune::Curve::tween(0.14, rune::Easing::EASE_OUT), rune::Curve::tween(0.16, rune::Easing::EASE_OUT))
            .on_drag(move |s: &mut State, d: &mut rune::Drag, _: &mut Tx| {
                if d.w <= 0.0 { return; }
                let target = volume_from_fraction((d.x - track_x) / track_w.max(1.0), volume_max);
                if let Some(p) = &mut s.play {
                    p.shown_until = s.clock + 3.0;
                    p.adjust_volume(Some(target - p.volume));
                }
            })
            .child(
                el().pin(Some(track_x), Some((vh - 4.0) / 2.0), None, None).w(track_w).h(4.0).radius(2.0).fill(white(0.25))
                    .child(el().h_full().w(fill_w).fill(Color::WHITE)),
            )
            .child(if volume_max > 1.5 {
                el().pin(Some(vw * 0.5 - 1.0), Some(tick_y), None, None).size(2.0, 12.0).fill(white(0.4))
            } else {
                el().size(0.0, 0.0)
            })
            .child(el().pin(Some(knob_x), Some(knob_y), None, None).size(10.0, 10.0).radius(5.0).fill(Color::WHITE)
                .group_scale(if tv { 1.5 } else { 1.0 }));
        body = body.child(
            row().key("more-volume").w_full()
                .h(if tv { 48.0 } else { 54.0 })
                .px(row_px)
                .gap(row_gap)
                .items_center()
                .child(mute_btn)
                .child(slider)
                .child(
                    label(
                        format!("{}%", (p.volume.min(volume_max) * 100.0).round()),
                        if tv { tv_metrics::PLAYER_TIME } else { 12.5 },
                        500.0,
                        white(0.7),
                    ).shrink(),
                ),
        );
    }
    #[cfg(linked)]
    if crate::devices::linked() {
        body = body.child(
            row_btn("more-devices", &icons::DEVICES, crate::t!("Play on another device"), None, &shortcuts::hint(crate::t!("Play on another device"), shortcuts::Do::Devices))
                .on_press(|s: &mut State| {
                    if let Some(p) = &mut s.play { p.close_panels(); p.shown_until = s.clock + 3.0; }
                    crate::devices::show(s, None);
                }),
        );
    }
    if crate::rooms::in_room(s) {
        rooms::note_room_button();
        let lit = crate::rooms::beside(s);
        let mut room = row_btn("more-room", &icons::CHAT, crate::t!("Watch together"), None, crate::t!("Watch together"))
            .on_press(|s: &mut State, tx: &mut Tx| {
                if let Some(p) = &mut s.play { p.close_panels(); p.shown_until = s.clock + 3.0; }
                rooms::open_room(s, tx, "player-more");
            });
        if lit { room = room.fill(white(0.14)); }
        body = body.child(room);
    }
    body = body.child(
        row_btn(
            "more-aspect",
            &icons::ASPECT,
            if filled { crate::t!("Fit picture") } else { crate::t!("Fill picture") },
            Some((if filled { crate::t!("Fill") } else { crate::t!("Fit") }).to_string()),
            if filled { crate::t!("Fit") } else { crate::t!("Fill") },
        )
        .on_switch(filled, move |s: &mut State| {
            if let Some(p) = &mut s.play {
                p.set_filled(!filled, &mut s.prefs);
                p.player_more = false;
                p.shown_until = s.clock + 3.0;
            }
        }),
    );
    #[cfg(not(target_os = "android"))]
    {
        body = body.child(
            row_btn(
                "more-fullscreen",
                &icons::FULLSCREEN,
                if s.fullscreen { crate::t!("Exit fullscreen") } else { crate::t!("Fullscreen") },
                None,
                &shortcuts::hint(if s.fullscreen { crate::t!("Exit fullscreen") } else { crate::t!("Fullscreen") }, shortcuts::Do::FullScreen),
            )
            .on_press(|s: &mut State, tx: &mut Tx| {
                tx.instant();
                if let Some(p) = &mut s.play {
                    p.player_more = false;
                    p.shown_until = s.clock + 3.0;
                }
                s.set_full_screen(!s.fullscreen, tx);
            }),
        );
    }
    #[cfg(not(target_os = "android"))]
    if crate::small::possible() {
        body = body.child(row_btn("more-small", &icons::PIP, crate::t!("Small player"), None, &shortcuts::hint(crate::t!("Small player, over your other windows"), shortcuts::Do::Small))
            .on_press(|s: &mut State, tx: &mut Tx| s.set_small(true, tx)));
    }
    // Real Android picture-in-picture, phone/tablet only (non-TV) and only while playing:
    // hiding it paused keeps the row honest (JaskActivity also requires playing).
    #[cfg(target_os = "android")]
    if !tv && p.playing() && crate::outside::picture_allowed() {
        body = body.child(
            row_btn("more-pip", &icons::PIP, crate::t!("Picture in picture"), None, crate::t!("Picture in picture"))
                .on_act(|s: &mut State| {
                    let playing = s.play.as_ref().is_some_and(|p| p.playing());
                    if !playing { return; }
                    if let Some(p) = &mut s.play {
                        p.close_panels();
                        p.shown_until = s.clock + 3.0;
                    }
                    crate::android::enter_pip();
                }),
        );
    }
    let header = row()
        .w_full()
        .items_center()
        .gap(if tv { 7.0 } else { 8.0 })
        .px(if tv { 15.0 } else { 16.0 })
        .pt(if tv { 10.0 } else { 12.0 })
        .pb(if tv { 6.0 } else { 8.0 })
        .child(label(crate::t!("More"), if tv { 14.5 } else { 16.0 }, 700.0, Color::WHITE).grow(1.0))
        .child(
            player_circle(&icons::CLOSE, crate::t!("Close"), if tv { tv_metrics::STATS_CLOSE } else { 34.0 })
                .key("close-more")
                .tv()
                .focusable(true)
                .press_on_return()
                .autofocus()
                .on_press(|s: &mut State| {
                    if let Some(p) = &mut s.play {
                        p.close_panels();
                        p.shown_until = s.clock + 3.0;
                    }
                }),
        );
    let panel = col()
        .key("player-more-sheet")
        .w(sheet_w)
        .radius(if tv { 15.0 } else { 18.0 })
        .fill(c(0x404040).alpha(0.80))
        .border(1.0, white(0.18))
        .role("dialog")
        .label(crate::t!("More"))
        .lang(crate::i18n::tag())
        .modal(true, |s: &mut State| {
            if let Some(p) = &mut s.play {
                p.close_panels();
                p.shown_until = s.clock + 3.0;
            }
        })
        .directional_focus()
        .child(header)
        .child(
            col()
                .key("more-list")
                .w_full()
                .min_h(0.0)
                .max_h(max_h)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(12.0)
                .child(body),
        );
    col()
        .key("more-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(black(0.45))
        .instant_entrances()
        .child(
            col()
                .pin(Some(pad_l), Some(pad_t), Some(pad_r), Some(pad_b + if tv { 14.0 } else { 10.0 }))
                .justify_end()
                .items_center()
                .child(panel),
        )
}

/// The centre play button's width. The loading ring is drawn at the same size, so it runs round the button's edge.
fn centre_play_size(phone: bool) -> f32 { if phone { 64.0 } else { 88.0 } }

/// Back ten seconds, play or pause, forward ten seconds: large, in the middle of the picture (play alone on live TV).
fn centre_transport(p: &Play, playing: bool, phone: bool, rewinds: bool) -> El {
    // A sideways phone is only ~360 pt tall, so there the transport is the Compose touch player's:
    // a 64 pt play button between 48 pt skips, 28 pt apart, instead of the desktop 88/64 at 48.
    let play_d = centre_play_size(phone);
    let (skip_d, gap, icon_d) = if phone { (48.0, 28.0, 34.0) } else { (64.0, 48.0, 40.0) };
    // Transparent white player material, shared with the rest of the player chrome (player_circle,
    // the More/Pause pills): plain light fill + border, no dark solid glass tint.
    let skip = |image: &'static rune::Icon, help: &str, key: &str, delta: f64| player_circle(image, help, skip_d).key(key.to_string())
        .on_act(move |s: &mut State| {
            let to = s.play.as_ref().map(|p| p.time() + delta);
            if let Some(to) = to {
                s.seek_to(to);
                if let Some(p) = &mut s.play {
                    p.tv_controls_hidden = false;
                    p.shown_until = s.clock + 3.0;
                }
            }
        });
    let play = el().key("pause").size(play_d, play_d).radius(play_d / 2.0).center()
        .fill(white(0.20)).hover_fill(white(0.32)).border(1.0, white(0.18))
        .cursor(Cursor::Pointer).help(if playing { crate::t!("Pause") } else { crate::t!("Play") }).label(if playing { crate::t!("Pause") } else { crate::t!("Play") }).role("button")
        .tv().on_act(|s: &mut State| {
            s.toggle_player();
            if let Some(p) = &mut s.play { p.controls_pinned = false; p.tv_controls_hidden = false; p.shown_until = s.clock + 3.0; }
        })
        .child(icon(if playing { &icons::PAUSE } else { &icons::PLAY }, icon_d).color(Color::WHITE));
    let mut r = row().gap(gap).items_center();
    if p.is_live() && !rewinds { r = r.child(play); } else {
        r = r.child(skip(&icons::REWIND, crate::t!("Back 10 s"), "rewind", -10.0)).child(play).child(skip(&icons::FORWARD, crate::t!("Forward 10 s"), "forward", 10.0));
    }
    col().key("transport").transition(rune::Transition::opacity()).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().child(r)
}

/// Phone Stream-info geometry: a dense sheet that fits the space between the player's top row and the seek
/// row instead of stacking at desktop sizes and scrolling. Portrait caps at 420pt with the facts in a
/// two-column grid under the rates; a short landscape phone widens to 660pt and puts the rates beside a
/// two-column facts grid, so every fact (Video/HEVC included) stays above the seek row. The body budget is
/// the window height less the top pin, the seek row, this panel's own chrome (8pt top/bottom padding, the
/// 26pt close row and a 5pt gap: 47pt), and 8pt of clearance above the seek row; the stats body still
/// scrolls inside that budget on a shorter window. TV and desktop never take this path (`stats_panel`
/// only builds it for `phone && !on_tv()`).
#[cfg(engine)]
struct StatsPhoneLayout {
    width: f32,
    left_w: f32,
    wide: bool,
    facts_cols: usize,
    top_pin: f32,
    body_h: f32,
}

#[cfg(engine)]
fn stats_phone_layout(w: f32, h: f32, pad_t: f32, pad_r: f32, pad_l: f32, seek_bottom: f32) -> StatsPhoneLayout {
    let avail = (w - pad_l - pad_r).max(1.0);
    let max_w = if w >= 600.0 { 660.0 } else { 420.0 };
    let width = (avail - 16.0).clamp(240.0, max_w).min(avail);
    let inner = (width - 24.0).max(1.0);
    let wide = width >= 560.0 && h < 560.0;
    let left_w = if wide { 280.0 } else { inner };
    let facts_w = if wide { (inner - left_w - 16.0).max(1.0) } else { inner };
    // Two columns wherever a cell stays readable (~127pt); one only on a very narrow window.
    let facts_cols = if facts_w >= 264.0 { 2 } else { 1 };
    // Just below the top row's 44pt controls (4pt top padding + 44pt button + 8pt gap).
    let top_pin = pad_t + 56.0;
    // On a very short window the scrollable body shrinks to the space actually left. Never
    // floor it above that: a 64pt floor at 360x240 pushed the panel 35pt into the transport.
    let body_h = (h - top_pin - seek_bottom - 47.0 - 8.0).max(0.0);
    StatsPhoneLayout { width, left_w, wide, facts_cols, top_pin, body_h }
}

/// Phone facts-grid cell policy: the inter-cell gap, the value size and the most
/// lines a value may wrap to. Three lines (not two) so the longest known values —
/// the decoder strings (`ExoPlayer · MediaCodec (zero copy)`, mpv's copied-back
/// variant) — wrap whole in the narrowest two-column cell instead of losing their
/// last line to the cap (see `stats_fact_value_lines` and its test below).
#[cfg(engine)]
const STATS_FACT_GAP: f32 = 10.0;
#[cfg(engine)]
const STATS_FACT_VALUE_SIZE: f32 = 11.0;
#[cfg(engine)]
const STATS_FACT_MAX_LINES: usize = 3;

/// Width of one facts-grid cell: `facts_w` shared by `cols` columns less the gaps
/// between them (the grid row's `STATS_FACT_GAP`).
#[cfg(all(test, engine))]
fn stats_fact_cell_width(facts_w: f32, cols: usize) -> f32 {
    let cols = cols.max(1) as f32;
    ((facts_w - (cols - 1.0) * STATS_FACT_GAP).max(1.0)) / cols
}

/// Lines `text` needs when word-wrapped into a `cell_w`-wide facts cell at
/// `STATS_FACT_VALUE_SIZE`, under a deliberately conservative per-character width
/// (digits widest at 0.68em, other glyphs 0.62em, spaces/punctuation narrow) in
/// the manner of `player_time_width`. A single word wider than the cell breaks
/// across lines. Test-only policy check: it bounds what `max_lines` must allow.
#[cfg(all(test, engine))]
fn stats_fact_value_lines(text: &str, cell_w: f32) -> usize {
    let cell_w = cell_w.max(1.0);
    let char_w = |c: char| {
        (match c {
            ' ' => 0.32,
            '·' | ':' => 0.34,
            '/' => 0.38,
            '0'..='9' => 0.68,
            _ => 0.62,
        }) * STATS_FACT_VALUE_SIZE
    };
    let width = |s: &str| s.chars().map(char_w).sum::<f32>();
    let (mut lines, mut line_w) = (1usize, 0.0f32);
    for word in text.split_whitespace() {
        let word_w = width(word);
        let need = if line_w == 0.0 { word_w } else { line_w + width(" ") + word_w };
        if need <= cell_w {
            line_w = need;
            continue;
        }
        if line_w > 0.0 {
            lines += 1;
            line_w = 0.0;
        }
        // The word starts a fresh line; one wider than the cell breaks across lines.
        let mut rest = word_w;
        while rest > cell_w {
            lines += 1;
            rest -= cell_w;
        }
        line_w = rest;
    }
    lines
}

#[cfg(all(test, engine))]
mod stats_phone_tests {
    use super::{STATS_FACT_MAX_LINES, stats_fact_cell_width, stats_fact_value_lines, stats_phone_layout};

    #[test]
    fn portrait_phone_is_a_capped_stacked_card_that_fits_above_the_seek_row() {
        // 360x780pt phone, 16pt side pads, seek row top 104pt from the bottom.
        let l = stats_phone_layout(360.0, 780.0, 0.0, 16.0, 16.0, 104.0);
        assert_eq!(l.width, 312.0);
        assert!(!l.wide);
        assert_eq!(l.facts_cols, 2);
        assert_eq!(l.left_w, 288.0);
        assert_eq!(l.top_pin, 56.0);
        assert_eq!(l.body_h, 565.0);
    }

    #[test]
    fn landscape_phone_widens_into_a_side_by_side_body_within_the_short_budget() {
        // 780x360pt sideways phone, immersive (no safe insets): seek row 86pt from the bottom.
        let l = stats_phone_layout(780.0, 360.0, 0.0, 16.0, 16.0, 86.0);
        assert_eq!(l.width, 660.0);
        assert!(l.wide);
        assert_eq!(l.facts_cols, 2);
        assert_eq!(l.left_w, 280.0);
        assert_eq!(l.body_h, 163.0);
        // With a 24pt system-bar inset the budget shrinks but the panel bottom still clears the seek row.
        let l = stats_phone_layout(780.0, 360.0, 0.0, 16.0, 16.0, 110.0);
        assert_eq!(l.body_h, 139.0);
        assert_eq!(l.top_pin + 47.0 + l.body_h, 360.0 - 110.0 - 8.0);
    }

    #[test]
    fn narrow_and_short_windows_stay_inside_the_viewport() {
        // 320pt-wide phone: the panel never exceeds the padded width, and the facts drop to one column.
        let l = stats_phone_layout(320.0, 640.0, 0.0, 16.0, 16.0, 104.0);
        assert_eq!(l.width, 272.0);
        assert!(!l.wide);
        assert_eq!(l.facts_cols, 1);
        assert_eq!(l.body_h, 640.0 - 56.0 - 104.0 - 47.0 - 8.0);
        // 360x240pt: the usable height is only 25pt, so the scrollable body takes exactly that
        // and stays 8pt clear above the seek row instead of flooring at 64pt (a 35pt overlap).
        let l = stats_phone_layout(360.0, 240.0, 0.0, 16.0, 16.0, 104.0);
        assert_eq!(l.top_pin, 56.0);
        assert_eq!(l.body_h, 25.0);
        assert_eq!(l.top_pin + 47.0 + l.body_h, 240.0 - 104.0 - 8.0);
        // Below that it collapses to zero rather than going negative or overlapping.
        let l = stats_phone_layout(360.0, 200.0, 0.0, 16.0, 16.0, 104.0);
        assert_eq!(l.body_h, 0.0);
    }

    #[test]
    fn two_column_threshold_starts_at_127pt_cells() {
        // Panel width 288pt -> 264pt inner facts width -> two 127pt cells (the narrowest two-column
        // layout); one point narrower drops to one column, whose cell is the full facts width.
        let two = stats_phone_layout(336.0, 640.0, 0.0, 16.0, 16.0, 104.0);
        assert_eq!(two.width, 288.0);
        assert_eq!(two.facts_cols, 2);
        assert_eq!(stats_fact_cell_width(two.left_w, two.facts_cols), 127.0);
        let one = stats_phone_layout(335.9, 640.0, 0.0, 16.0, 16.0, 104.0);
        assert_eq!(one.facts_cols, 1);
        assert_eq!(stats_fact_cell_width(one.left_w, one.facts_cols), one.left_w);
    }

    #[test]
    fn worst_case_fact_values_wrap_within_the_line_cap_at_every_cell_width() {
        // Cell widths from the layouts above: portrait inner 288pt in two columns,
        // the narrowest two-column threshold cell at 127pt, landscape facts column 340pt
        // (636 inner - 280 left - 16 gap) in two, and the narrow one-column cell at 248pt.
        assert_eq!(stats_fact_cell_width(288.0, 2), 139.0);
        assert_eq!(stats_fact_cell_width(264.0, 2), 127.0);
        assert_eq!(stats_fact_cell_width(340.0, 2), 165.0);
        assert_eq!(stats_fact_cell_width(248.0, 1), 248.0);
        // The longest values any backend puts in a cell (exo/mpv decoder strings,
        // an HDR range line, a 4K resolution with declared fps, a raw codec string,
        // a desktop-style audio track label). All must wrap whole within the cap
        // even in the narrowest (portrait two-column) cell.
        let worst = [
            "ExoPlayer · MediaCodec (zero copy)",
            "mpv · MediaCodec (GPU, copied back)",
            "mpv · MediaCodec (GPU, zero copy)",
            "FFmpeg · NVDEC (GPU, no copy to memory)",
            "3840×2160 · 23.976 fps",
            "HDR10 (PQ) → SDR",
            "SDR · 1000 nits → SDR",
            "VP09.00.10.08",
            "English · E-AC-3 · 6 channels",
        ];
        for cell_w in [127.0, 139.0, 165.0, 248.0] {
            for value in worst {
                assert!(
                    stats_fact_value_lines(value, cell_w) <= STATS_FACT_MAX_LINES,
                    "{value:?} needs more than {STATS_FACT_MAX_LINES} lines in a {cell_w}pt cell"
                );
            }
        }
        // The exo decoder string is exactly why the cap is three: at the portrait
        // cell width it needs the third line (a two-line cap clipped "(zero copy)").
        assert_eq!(stats_fact_value_lines("ExoPlayer · MediaCodec (zero copy)", 139.0), 3);
        assert_eq!(STATS_FACT_MAX_LINES, 3);
    }
}

#[cfg(all(test, engine))]
mod torrent_stats_tests {
    use super::{stats_fact_value_lines, stats_span, stats_view, torrent_bitrate, STATS_FACT_MAX_LINES};
    use crate::backend::{Place, Reading};
    use crate::{StreamStats, TorrentStats};

    fn sample() -> (StreamStats, TorrentStats) {
        let t = TorrentStats { found: true, name: Some("Film.2020.1080p.mkv".into()), peers: Some(3), known: Some(12), speed: Some(1_000_000.0),
            size: Some(4_000_000_000), have: Some(1_000_000_000), ahead: Some(50_000_000) };
        let mut st = StreamStats::default();
        st.bitrate = 0.4e6;
        st.download = 8e6;
        st.last = Reading { place: Place::Internet, cache_size: 2_000_000_000, ram_bytes: Some(12_000_000), ram_limit: 448 << 20, read_to: 100.0, ahead: 30.0, ..Default::default() };
        st.torrent = Some(t.clone());
        (st, t)
    }

    #[test]
    fn a_torrents_stream_info_rows_are_the_same_on_pc_phone_and_tv() {
        let (st, _) = sample();
        let duration = 10_473.0;
        let expected_bitrate = 4_000_000_000f64 * 8.0 / duration;
        let expected_ahead = stats_span(50_000_000f64 * 8.0 / expected_bitrate);
        let want = vec![
            ("Video", "HEVC".to_string()),
            ("Playing from", "Torrent".to_string()),
            ("Release", "Film.2020.1080p.mkv".to_string()),
            ("Peers", "3 of 12".to_string()),
            ("File here", "1.00 of 4.00 GB · 25%".to_string()),
            ("Ahead of place", expected_ahead),
        ];
        for (name, overlay) in [("PC", false), ("phone", false), ("TV", true)] {
            let view = stats_view(vec![("Video", "HEVC".to_string())], &st, duration, 10.0, false, true, 1.0, overlay);
            assert_eq!(view.rows, want, "{name}");
            assert_eq!((view.health, view.show_disk, view.down_label, view.torrent), ("Smooth", false, "Download", true), "{name}");
            assert!((view.bitrate as f64 - expected_bitrate).abs() < 1000.0, "{name}: the measured start rate gives way to size over length");
            assert!(!view.rows.iter().any(|(k, _)| k.contains("RAM") || k.contains("Disk")), "{name}: rows that mean nothing for a torrent are left out");
            for (_, value) in &view.rows {
                assert!(stats_fact_value_lines(value, 127.0) <= STATS_FACT_MAX_LINES, "{name}: {value:?} fits the narrowest phone cell");
            }
        }
        // A measured bitrate that agrees with the file is kept.
        assert_eq!(torrent_bitrate(3.0e6, Some(&sample().1), duration), 3.0e6);
        // A TV's overlay engine hides the disk graph, unlike a PC with a disk cache.
        let mut plain = StreamStats::default();
        plain.last = Reading { cache_size: 1_000_000_000, ..Default::default() };
        assert!(stats_view(Vec::new(), &plain, duration, 10.0, false, false, 1.0, false).show_disk);
        assert!(!stats_view(Vec::new(), &plain, duration, 10.0, false, false, 1.0, true).show_disk);
    }

    #[test]
    fn a_torrent_with_nothing_arriving_is_waiting_for_peers_not_smooth() {
        let (mut st, _) = sample();
        st.torrent.as_mut().unwrap().speed = Some(0.0);
        st.torrent.as_mut().unwrap().ahead = Some(0);
        let view = stats_view(Vec::new(), &st, 10_473.0, 50.0, false, true, 1.0, false);
        assert_eq!((view.health, view.color), ("Waiting for peers", 0xFFB74D), "the player's own buffer may look full while the torrent has run dry");
        // Nothing missing: a finished file isn't waiting for anyone.
        st.torrent.as_mut().unwrap().have = Some(4_000_000_000);
        assert_eq!(stats_view(Vec::new(), &st, 10_473.0, 50.0, false, true, 1.0, false).health, "Smooth");
    }
}

/// A span of seconds as minutes:seconds, or seconds under a minute.
#[cfg(engine)]
fn stats_span(s: f64) -> String {
    if s >= 60.0 {
        format!("{}:{:02}", (s / 60.0) as i64, (s % 60.0) as i64)
    } else {
        format!("{s:.0} s")
    }
}

/// The bitrate a torrent's stats panel shows: the measured one unless it is nonsense at the start, then size over length.
#[cfg(engine)]
fn torrent_bitrate(measured: f32, torrent: Option<&TorrentStats>, duration: f64) -> f32 {
    if let (Some(t), true) = (torrent, duration.is_finite() && duration > 0.0) {
        if let Some(size) = t.size {
            let expected = (size as f64 * 8.0 / duration) as f32;
            if expected.is_finite() && expected > 0.0 && (!measured.is_finite() || measured <= 0.0 || measured < expected * 0.25 || measured > expected * 4.0) {
                return expected;
            }
        }
    }
    measured
}

/// What a torrent's Stream info says beyond the player's own facts: release, peers, how much is here, how far ahead.
#[cfg(engine)]
fn torrent_rows(t: &TorrentStats, bitrate: f32) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    if let Some(name) = t.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        rows.push(("Release", name.to_string()));
    }
    match (t.peers, t.known) {
        (Some(peers), Some(known)) => rows.push(("Peers", format!("{peers} of {known}"))),
        (Some(peers), None) => rows.push(("Peers", peers.to_string())),
        _ => {}
    }
    if let (Some(size), Some(have)) = (t.size, t.have) {
        let pct = if size > 0 { (have as f64 / size as f64 * 100.0).clamp(0.0, 100.0) } else { 0.0 };
        rows.push(("File here", format!("{:.2} of {:.2} GB · {:.0}%", have as f64 / 1e9, size as f64 / 1e9, pct)));
    }
    if let Some(ahead) = t.ahead {
        let seconds = if ahead == 0 { 0.0 } else if bitrate > 0.0 { ahead as f64 * 8.0 / bitrate as f64 } else { f64::NAN };
        rows.push(("Ahead of place", if seconds.is_finite() { stats_span(seconds) } else { format!("{:.2} GB", ahead as f64 / 1e9) }));
    }
    rows
}

/// The Stream info's health and fact rows, the same on PC, phone and TV; only the layout around them differs.
#[cfg(engine)]
struct StatsView {
    health: &'static str,
    color: u32,
    bitrate: f32,
    rows: Vec<(&'static str, String)>,
    show_disk: bool,
    down_label: &'static str,
    torrent: bool,
}

#[cfg(engine)]
fn stats_view(facts: Vec<(&'static str, String)>, st: &StreamStats, duration: f64, ahead: f64, loading: bool, torrent_key: bool, rate: f64, overlay: bool) -> StatsView {
    let torrent = st.torrent.as_ref().filter(|t| t.found);
    let torrent_playing = torrent_key || torrent.is_some();
    let bitrate = torrent_bitrate(st.bitrate, torrent, duration);
    let remaining = torrent.and_then(|t| t.size.zip(t.have)).is_some_and(|(size, have)| have < size);
    let torrent_ahead = torrent.and_then(|t| t.ahead.map(|a| if a == 0 { 0.0 } else if bitrate > 0.0 { a as f64 * 8.0 / bitrate as f64 } else { f64::INFINITY }));
    let waiting = remaining && torrent.and_then(|t| t.speed).is_some_and(|s| s < 1000.0) && torrent_ahead.is_some_and(|s| s < 15.0);
    let (health, color) = if loading {
        ("Buffering", 0xFFB74D)
    } else if st.recent_drops > 5 {
        ("Dropping frames", 0xFFB74D)
    } else if waiting {
        ("Waiting for peers", 0xFFB74D)
    } else if (st.last.read_to > 0.0 && ahead < 2.0) || (remaining && torrent_ahead.is_some_and(|s| s < 2.0)) {
        ("Low buffer", 0xFFB74D)
    } else {
        ("Smooth", 0x66BB6A)
    };
    let mut rows = facts;
    if torrent_playing {
        rows.push(("Playing from", "Torrent".into()));
        if let Some(t) = torrent { rows.extend(torrent_rows(t, bitrate)); }
    } else {
        rows.push(("Playing from", st.last.place.label().to_string()));
    }
    if st.last.shown > 0 {
        rows.push(("Dropped frames", format!("{} of {}", st.last.dropped, st.last.shown + st.last.dropped)));
    }
    if rate != 1.0 {
        rows.push(("Speed", format!("{rate}×")));
    }
    StatsView {
        health,
        color,
        bitrate,
        rows,
        show_disk: !torrent_playing && !overlay && st.last.cache_size > 0,
        down_label: if torrent_playing || st.last.network_bytes.is_some() { "Download" } else { "Read rate" },
        torrent: torrent_playing,
    }
}

/// Stream info, laid out as the Android player's: a header with how healthily it plays, the stream's own bitrate
/// with its last minute drawn, then what is playing.
#[cfg(engine)]
fn stats_panel(
    v: &dyn crate::backend::Backend,
    p: &Play,
    t: f64,
    fullscreen: bool,
    w: f32,
    h: f32,
    phone: bool,
    pad_t: f32,
    pad_r: f32,
    pad_l: f32,
    seek_bottom: f32,
) -> El {
    let st = &p.stream;
    // Phone gets the dense sheet above; TV/desktop keep the layouts below untouched.
    let phone_layout = (phone && !on_tv()).then(|| stats_phone_layout(w, h, pad_t, pad_r, pad_l, seek_bottom));
    let phone_left_w = phone_layout.as_ref().map_or(280.0, |l| l.left_w);
    let phone_facts_cols = phone_layout.as_ref().map_or(1, |l| l.facts_cols);
    let phone_wide = phone_layout.as_ref().is_some_and(|l| l.wide);
    let ahead = (st.last.read_to + st.last.ahead - t).max(0.0);
    let view = stats_view(v.facts(st.last.fps), st, p.duration, ahead, p.loading(), p.item.media_key.starts_with("tor|"), v.speed(), v.overlay());
    let (health, color) = (view.health, c(view.color));
    let mbps = |b: f32| format!("{:.1}", b / 1e6);
    let mut close_stats = player_circle(&icons::CLOSE, "Close stream info", if on_tv() { tv_metrics::STATS_CLOSE } else if phone { 26.0 } else { 30.0 })
        .key("close-stats").tv()
        .on_press(|s: &mut State| {
            if let Some(p) = &mut s.play { p.close_panels(); p.shown_until = s.clock + 3.0; }
        });
    if on_tv() { close_stats = close_stats.autofocus(); }
    let header = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(label("Stream info", if on_tv() { 14.5 } else if phone { 14.0 } else { 17.0 }, 700.0, Color::WHITE).grow(1.0))
        .child(el().size(8.0, 8.0).radius(4.0).fill(color))
        .child(label(health, if on_tv() { 11.0 } else if phone { 11.5 } else { 13.0 }, 500.0, color))
        .child(close_stats);
    // The last minute as paired bars (stream bitrate white, download blue), scaled to the higher peak.
    let peak = st
        .history
        .iter()
        .copied()
        .fold(1.0f32, f32::max)
        .max(st.down_hist.iter().copied().fold(0.0f32, f32::max))
        * 1.15;
    let graph_h = if on_tv() { 41.0 } else if phone { 22.0 } else { 48.0 };
    let mut graph = row().w_full().h(graph_h).gap(1.0).items_end();
    for i in 0..60 {
        let mut slot = row().grow(1.0).gap(1.0).items_end();
        let (mut any, mut bh, mut dh) = (false, 0.0f32, 0.0f32);
        if let Some(b) = st.history.get(i) {
            bh = (*b / peak * graph_h).max(1.0);
            any = true;
        }
        if let Some(d) = st.down_hist.get(i) {
            dh = (*d / peak * graph_h).max(1.0);
            any = true;
        }
        if !any {
            slot = slot.child(el().grow(1.0).h(1.0).fill(white(0.08)));
        } else {
            if bh > 0.0 {
                slot = slot.child(el().grow(1.0).h(bh).radius(1.0).fill(white(0.55)));
            }
            if dh > 0.0 {
                slot = slot.child(
                    el().grow(1.0)
                        .h(dh)
                        .radius(1.0)
                        .fill(c(0x7FB3FF).alpha(0.8)),
                );
            }
        }
        graph = graph.child(slot);
    }
    // Disk lead over the same minute, slim row under the rates (scaled to its own peak, at least 60 s).
    let disk_peak = st.disk_hist.iter().copied().fold(60.0f32, f32::max);
    let disk_h = if phone && !on_tv() { 6.0 } else { 18.0 };
    let mut disk_graph = row().w_full().h(disk_h).gap(1.0).items_end();
    for i in 0..60 {
        match st.disk_hist.get(i) {
            Some(d) => {
                disk_graph = disk_graph.child(
                    el().grow(1.0)
                        .h((*d / disk_peak * disk_h).max(1.0))
                        .radius(1.0)
                        .fill(white(0.35)),
                );
            }
            None => {
                disk_graph = disk_graph.child(el().grow(1.0).h(1.0).fill(white(0.08)));
            }
        }
    }
    let avg = if st.history.is_empty() {
        0.0
    } else {
        st.history.iter().sum::<f32>() / st.history.len() as f32
    };
    let disk_ahead = st.last.disk_ahead.max(0.0);
    // Overlay engines (ExoPlayer) have no Rune disk cache — their Reading leaves
    // disk_ahead/cache at zero — so the disk-ahead row, the cache row and the disk
    // graph below would only show dead zeros there. mpv/FFmpeg keep all three.
    // A torrent's own figures replace them: the player's RAM and disk cache say nothing of it.
    let show_disk = view.show_disk;
    let down_label = view.down_label;
    let mut left = col()
        .w(if on_tv() { tv_metrics::STATS_LEFT_W } else { phone_left_w })
        .gap(if on_tv() { 5.0 } else if phone { 3.0 } else { 6.0 })
        .child(
            row()
                .w_full()
                .gap(if on_tv() { 17.0 } else if phone { 12.0 } else { 20.0 })
                .child(
                    col()
                        .gap(if on_tv() { 2.0 } else if phone { 1.0 } else { 2.0 })
                        .child(label("Bitrate", if on_tv() { 11.0 } else if phone { 10.5 } else { 13.0 }, 500.0, white(0.55)))
                        .child(label(
                            if view.bitrate > 0.0 {
                                format!("{} Mb/s", mbps(view.bitrate))
                            } else {
                                "Measuring…".into()
                            },
                            if on_tv() { 20.5 } else if phone { 16.0 } else { 24.0 },
                            700.0,
                            Color::WHITE,
                        )),
                )
                .child(
                    col()
                        .gap(if on_tv() { 2.0 } else if phone { 1.0 } else { 2.0 })
                        .child(label(down_label, if on_tv() { 11.0 } else if phone { 10.5 } else { 13.0 }, 500.0, white(0.55)))
                        .child(label(
                            if view.torrent || st.download > 0.0 || st.last.network_bytes.is_some() {
                                format!("{} Mb/s", mbps(st.download))
                            } else {
                                "—".into()
                            },
                            if on_tv() { 20.5 } else if phone { 16.0 } else { 24.0 },
                            700.0,
                            c(0x7FB3FF),
                        )),
                ),
        )
        .child(graph);
    if show_disk {
        left = left.child(disk_graph);
    }
    left = left.child(label(
        if st.history.is_empty() {
            "Last minute · blue: download"
                .to_string()
        } else {
            format!(
                "Avg {} · peak {} Mb/s",
                mbps(avg),
                mbps(st.history.iter().copied().fold(0.0, f32::max))
            )
        },
        if on_tv() { 10.0 } else if phone { 11.0 } else { 12.0 },
        500.0,
        white(0.55),
    ).wrap());
    if !view.torrent {
        left = left.child(label(
            match st.last.ram_bytes {
                Some(bytes) => format!("RAM buffer  {} · {:.0} / {:.0} MiB", stats_span(ahead), bytes as f64 / 1048576.0, st.last.ram_limit as f64 / 1048576.0),
                None => format!("RAM buffer  {}", stats_span(ahead)),
            },
            if on_tv() { 11.0 } else if phone { 11.5 } else { 13.0 }, 600.0, Color::WHITE,
        ).wrap());
    }
    if show_disk {
        left = left
            .child(label(
                format!("Disk ahead  {} · total {} (est.)", stats_span(disk_ahead), stats_span(ahead + disk_ahead)),
                if on_tv() { 11.0 } else if phone { 11.5 } else { 13.0 }, 600.0, Color::WHITE,
            ).wrap())
            .child(label(
                format!("Disk cache  {:.2} GiB · file {:.2} GiB",
                    st.last.cached_bytes as f64 / (1u64 << 30) as f64,
                    st.last.cache_size as f64 / (1u64 << 30) as f64),
                if on_tv() { 10.0 } else if phone { 11.0 } else { 12.0 }, 500.0, white(0.55),
            ).wrap());
    }
    let rows = view.rows;
    let mut right = col().grow(1.0).gap(5.0).min_w(0.0);
    if phone_layout.is_some() {
        // Phone: the facts as a two-column grid of label-over-value cells, so Video/HEVC and the
        // rows after it sit beside Resolution instead of below a long single column. Values wrap
        // to STATS_FACT_MAX_LINES lines (the cell grows) rather than truncating away — three
        // lines is what the longest decoder strings need in the narrowest cell (see
        // stats_fact_value_lines) — and a lone last cell takes the full row width.
        let mut facts = col().grow(1.0).gap(6.0).min_w(0.0);
        for chunk in rows.chunks(phone_facts_cols.max(1)) {
            let mut cells = row().w_full().gap(STATS_FACT_GAP);
            for (k, val) in chunk {
                cells = cells.child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(label(*k, 10.0, 500.0, white(0.55)).truncate())
                        .child(label(val.clone(), STATS_FACT_VALUE_SIZE, 500.0, Color::WHITE).wrap().max_lines(STATS_FACT_MAX_LINES).min_w(0.0)),
                );
            }
            facts = facts.child(cells);
        }
        right = facts;
    } else {
        for (k, val) in rows {
            right = right.child(
                row()
                    .w_full()
                    .gap(10.0)
                    .child(label(k, if on_tv() { 11.0 } else { 13.0 }, 500.0, white(0.55)).grow(1.0))
                    .child(label(val, if on_tv() { 11.0 } else { 13.0 }, 500.0, Color::WHITE).truncate().min_w(0.0)),
            );
        }
    }
    // Narrow windows (and 150% interface size) stack the facts under the rates instead of
    // squeezing both columns past reading. On phone the width/grid come from the dense layout
    // above (capped portrait card, wider side-by-side sheet in landscape); TV/desktop unchanged.
    let width = if let Some(layout) = &phone_layout {
        layout.width
    } else if on_tv() {
        (w - 48.0).clamp(tv_metrics::STATS_MIN_W, tv_metrics::STATS_MAX_W)
    } else {
        (w - 56.0).clamp(320.0, 660.0)
    };
    let body = if phone_wide {
        row().w_full().gap(14.0).child(left).child(right)
    } else if phone_layout.is_some() {
        col().w_full().gap(8.0).child(left).child(right)
    } else if width >= if on_tv() { 527.0 } else { 620.0 } {
        row().w_full().gap(if on_tv() { 20.0 } else { 24.0 }).child(left).child(right)
    } else {
        col().w_full().gap(10.0).child(left).child(right)
    };
    let top_pin = if phone {
        phone_layout.as_ref().map_or(pad_t + 56.0, |l| l.top_pin)
    } else if on_tv() {
        68.0 + if fullscreen { 0.0 } else { 29.0 }
    } else {
        80.0 + if fullscreen { 0.0 } else { 34.0 }
    };
    // On a short phone screen the stacked card is taller than the space left, so the body scrolls.
    // The panel's own chrome (vertical padding + header row + gap) comes off the same budget, so
    // the panel's bottom edge stays clear of the seek row instead of overlapping the controls.
    let header_h = if on_tv() { tv_metrics::STATS_CLOSE } else if phone { 26.0 } else { 30.0 };
    let chrome_h = (if phone { 8.0 } else { 16.0 }) * 2.0 + header_h + (if phone { 5.0 } else { 10.0 });
    let body_h = if phone {
        phone_layout.as_ref().map_or(120.0, |l| l.body_h)
    } else {
        (h - top_pin - seek_bottom - chrome_h - 16.0).max(120.0)
    };
    // On phone the Stream info card is centred within the usable width (both pins resolved
    // from the same symmetric padding) instead of right-pinned with a huge left gutter.
    let stats_pin = if phone {
        let left = pad_l + ((w - pad_l - pad_r - width) * 0.5).max(0.0);
        (Some(left), Some(top_pin), None, None)
    } else {
        (None, Some(top_pin), Some(if on_tv() { 24.0 } else { 28.0 }), None)
    };
    col()
        .key("stats")
        .pin(stats_pin.0, stats_pin.1, stats_pin.2, stats_pin.3)
        .w(width)
        .px(if phone { 12.0 } else if on_tv() { 17.0 } else { 20.0 })
        .py(if phone { 8.0 } else if on_tv() { 14.0 } else { 16.0 })
        .gap(if phone { 5.0 } else if on_tv() { 9.0 } else { 10.0 })
        .radius(if on_tv() { 15.0 } else if phone { 16.0 } else { 18.0 })
        .fill(c(0x404040).alpha(0.80))
        .border(1.0, white(0.18))
        .role("dialog").label("Stream info")
        .modal(true, |s: &mut State| {
            if let Some(p) = &mut s.play { p.close_panels(); p.shown_until = s.clock + 3.0; }
        })
        .directional_focus()
        .child(header)
        .child(
            col()
                .key("stats-body")
                .w_full()
                .min_h(0.0)
                .max_h(body_h)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(12.0)
                .child(body),
        )
}

/// In the place of a track's number while subtitles from outside the film are on.
#[cfg(engine)]
const FOUND: i32 = -2;

#[cfg(engine)]
fn tracks_panel(
    s: &State,
    p: &Play,
    v: &dyn crate::backend::Backend,
    live: bool,
    h: f32,
    w: f32,
    phone: bool,
    pad_l: f32,
    pad_r: f32,
    seek_bottom: f32,
) -> El {
    let tracks = v.tracks();
    let avail_w = (w - pad_l - pad_r).max(1.0);
    let natural_col = if phone { 240.0 } else if on_tv() { tv_metrics::TRACKS_COL_W } else { 260.0 };
    // Stack the two lists whenever a side-by-side pair cannot fit the safe width, on every
    // tier (phone, TV and narrow compact desktop alike), and clamp the single column too.
    let stacked = !live && avail_w < natural_col * 2.0;
    let col_w = natural_col.min(avail_w);
    let pin_bottom = if phone || on_tv() { seek_bottom + if on_tv() { 12.0 } else { 14.0 } } else { 120.0 };
    // Fit the panel's scrollable lists inside the remaining safe height between the top
    // chrome and the bottom seek/controls row, including stacked and short-window cases.
    let top_reserve = if phone || on_tv() { 64.0 } else { 24.0 };
    let avail_h = (h - pin_bottom - top_reserve).max(64.0);
    let column_chrome = if on_tv() { 42.0 } else { 48.0 };
    let list_cap = if stacked {
        ((avail_h - 2.0 * column_chrome - 8.0) / 2.0).clamp(24.0, 300.0)
    } else if phone {
        (avail_h - column_chrome).clamp(24.0, 300.0).min((h - 290.0).clamp(70.0, 300.0))
    } else if on_tv() {
        (avail_h - column_chrome).clamp(24.0, 272.0).min((h - 213.0).clamp(68.0, 272.0))
    } else {
        (avail_h - column_chrome).clamp(24.0, 320.0).min((h - 250.0).clamp(80.0, 320.0))
    };
    let words_w = if on_tv() {
        tv_metrics::TRACKS_WORDS_W.min((col_w - 52.0).max(60.0))
    } else {
        (col_w - 62.0).max(60.0)
    };
    let mut panel = if stacked { col() } else { row() }.key("tracks")
        .radius(if on_tv() { 15.0 } else { 18.0 }).fill(c(0x404040).alpha(0.80)).border(1.0, white(0.18))
        .role("dialog").label(if live { "Subtitles" } else { "Audio & subtitles" })
        .modal(true, |s: &mut State| {
            if let Some(p) = &mut s.play { p.close_panels(); p.shown_until = s.clock + 3.0; }
        })
        .directional_focus();
    // Entry focus: the selected audio track (else the first), falling back to Subtitles Off.
    let audio_target = if live {
        None
    } else if tracks.iter().any(|t| t.kind == 1 && t.index == v.audio_track()) {
        Some(v.audio_track())
    } else {
        tracks.iter().find(|t| t.kind == 1).map(|t| t.index)
    };
    for (kind, heading) in [(1, "Audio"), (2, "Subtitles")].into_iter().filter(|(kind, _)| !live || *kind == 2) {
        let selected = if kind == 1 { v.audio_track() } else if p.found.on.is_some() { FOUND } else { v.subtitle_track() };
        let choose = move |index| move |s: &mut State| {
            if kind == 2 { s.drop_found_subtitles(index < 0); }
            if let Some(p) = &mut s.play {
                if let Some(v) = &p.video {
                    if kind == 1 { v.select_audio(index); } else { v.select_subtitle(index); }
                }
                p.player_menu = None;
                p.shown_until = s.clock + 3.0;
            }
            // The engine may not report the new track as chosen yet (Exo caches its snapshot), so hand it the look directly.
            if kind == 2 && index >= 0 { s.prime_subtitles(); }
        };
        let mut list = col().key(heading).w_full().max_h(list_cap)
            .scroll(ScrollSpec { stick_bottom: false });
        if kind == 2 {
            let mut off = row().key("subtitle-off").w_full().items_center().px(if on_tv() { 15.0 } else { 18.0 }).py(if on_tv() { 9.0 } else { 10.0 })
                .cursor(Cursor::Pointer).hover_fill(white(0.1)).tv().tv_inner_ring().on_choose(choose(-1))
                .child(label(if selected == -1 { "✓" } else { "" }, if on_tv() { 14.0 } else { 16.0 }, 600.0, Color::WHITE).w(if on_tv() { 22.0 } else { 26.0 }))
                .child(label("Off", if on_tv() { tv_metrics::PLAYER_TIME } else { 14.0 }, 500.0, Color::WHITE));
            if audio_target.is_none() && selected == -1 { off = off.autofocus(); }
            list = list.child(off);
        } else if selected < 0 {
            list = list.child(label("No audio", if on_tv() { tv_metrics::PLAYER_TIME } else { 14.0 }, 400.0, white(0.6)).px(if on_tv() { 15.0 } else { 18.0 }).py(if on_tv() { 9.0 } else { 10.0 }));
        }
        for track in tracks.iter().filter(|t| t.kind == kind) {
            let index = track.index;
            let enabled = kind == 1 || track.readable;
            let mut words = col().w(words_w)
                .child(label(track.label.clone(), if on_tv() { tv_metrics::PLAYER_TIME } else { 14.0 }, 500.0, white(if enabled { 1.0 } else { 0.45 })).wrap().max_lines(2));
            if !enabled {
                words = words.child(label("This device can’t show these", if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 400.0, white(0.55)).wrap());
            }
            let mut option = row().key(format!("track-{index}")).w_full().items_center().px(if on_tv() { 15.0 } else { 18.0 }).py(if on_tv() { 9.0 } else { 10.0 })
                .child(label(if index == selected { "✓" } else { "" }, if on_tv() { 14.0 } else { 16.0 }, 600.0, Color::WHITE).w(if on_tv() { 22.0 } else { 26.0 }))
                .child(words);
            if enabled {
                option = option.cursor(Cursor::Pointer).hover_fill(white(0.1)).tv().tv_inner_ring().on_choose(choose(index));
                if kind == 1 && Some(index) == audio_target || live && index == selected { option = option.autofocus(); }
            }
            list = list.child(option);
        }
        if kind == 2 { list = list.children(find_subs::rows(s, p)); }
        if kind == 2 && selected != -1 {
            list = list.child(row().key("subtitle-settings").w_full().items_center().gap(8.0).px(if on_tv() { 15.0 } else { 18.0 }).py(if on_tv() { 9.0 } else { 10.0 })
                .cursor(Cursor::Pointer).hover_fill(white(0.1)).tv().tv_inner_ring().on_press(|s: &mut State, tx: &mut Tx| subs::open_panel(s, tx))
                .child(label("Timing, size and style", if on_tv() { tv_metrics::PLAYER_TIME } else { 14.0 }, 600.0, Color::WHITE).grow(1.0))
                .child(label("›", if on_tv() { 14.0 } else { 16.0 }, 600.0, white(0.7))));
        }
        panel = panel.child(col().w(col_w).py(if on_tv() { 9.0 } else { 10.0 })
            .child(label(heading, if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 600.0, white(0.6)).px(if on_tv() { 15.0 } else { 18.0 }).py(if on_tv() { 5.0 } else { 6.0 })).child(list));
    }
    let panel_w = (if stacked || live { col_w } else { col_w * 2.0 }).min(avail_w);
    if phone {
        let left = pad_l + ((avail_w - panel_w) * 0.5).max(0.0);
        panel.w(panel_w).pin(Some(left), None, None, Some(pin_bottom))
    } else {
        panel.w(panel_w).pin(None, None, Some(pad_r), Some(pin_bottom))
    }
}

// ---- settings: the rows and controls (the pages are in settings.rs) --------------------------------------------

fn section(title: &str, rows: Vec<El>) -> El {
    let n = rows.len();
    // Flat: the page behind is black, so there is nothing to blur.
    let card_el = col().w_full().radius(if on_tv() { 15.0 } else { 18.0 });
    let mut card = glass_flat(card_el);
    for (i, r) in rows.into_iter().enumerate() {
        card = card.child(r);
        if i + 1 < n { card = card.child(el().key(format!("section-rule-{i}")).mx(if on_tv() { 14.0 } else { 16.0 }).h(1.0).fill(white(0.07))); }
    }
    col().w_full().gap(if on_tv() { 9.0 } else { 10.0 }).child(label(title, if on_tv() { tv_metrics::SETTINGS_SUB } else { 12.5 }, 600.0, white(0.6)).pl(if on_tv() { 3.5 } else { 4.0 })).child(card)
}

/// A row: its name (and a line under it) on the left, a switch or a button on the right.
fn setting(title: &str, sub: Option<&str>, control: El) -> El { setting_row(title, sub, control, false) }

/// [`setting`] for a row of choices, which a phone puts on a line of its own.
fn setting_choice(title: &str, sub: Option<&str>, control: El) -> El { setting_row(title, sub, control, compact()) }

fn setting_row(title: &str, sub: Option<&str>, control: El, under: bool) -> El {
    // Long names wrap, even inside a word when a button beside them squeezes the row: a translated name must not run out of it.
    let mut words = col().gap(2.0)
        .child(label(title, if on_tv() { tv_metrics::SETTINGS_TITLE } else { 14.0 }, if on_tv() { tv_metrics::SETTINGS_TITLE_WEIGHT } else { 600.0 }, c(INK)).wrap_anywhere());
    if let Some(sub) = sub {
        words = words.child(label(sub, if on_tv() { tv_metrics::SETTINGS_SUB } else { 12.0 }, 400.0, white(0.55)).wrap_anywhere());
    }
    let (px, py) = if on_tv() { (14.0, 7.0) } else { (16.0, 9.0) };
    if under { return col().w_full().px(px).py(py).gap(8.0).child(words).child(control); }
    row().w_full().min_h(if on_tv() { tv_metrics::SETTINGS_ROW_MIN_H } else { 48.0 }).px(px).py(py).gap(if on_tv() { 17.0 } else { 16.0 }).items_center()
        .child(words.grow(1.0).shrink().min_w(0.0)).child(control)
}

fn segmented(
    key: &'static str,
    options: &'static [&'static str],
    on: usize,
    pick: fn(&mut State, usize, &mut Tx),
) -> El {
    // Shrinkable and wrapping: at 150% interface size (or on a phone) a long option list wraps
    // onto a second line inside its setting row instead of spilling past the window edge.
    // TV drops the filled track: bare per-chip pills (selected flat #EDEDED with dark text,
    // unselected white .06 with a white .22 rim), as Compose's segmented control draws them.
    // Focused and selected stay distinct on TV: selected is the filled pill, focused adds the
    // white ring in the gap around it (plus the dark wash below), on whichever chip holds focus.
    let tv = on_tv();
    row()
        .key(format!("seg-{key}"))
        .flex_wrap()
        .shrink()
        .padding(if tv { 0.0 } else { 3.0 })
        .gap(if tv { tv_metrics::SEG_CHIP_GAP } else { 2.0 })
        .radius(if tv { 0.0 } else if compact() { TOUCH / 2.0 + 3.0 } else { 16.0 })
        .fill(if tv { Color::TRANSPARENT } else { white(0.08) })
        .border(1.0, if tv { Color::TRANSPARENT } else { white(0.08) })
        .children(options.iter().enumerate().map(move |(i, o)| {
            let sel = i == on;
            let chip = el().key(format!("seg-{key}-{i}"))
                .h(if tv { tv_metrics::SEG_CHIP_H } else if compact() { TOUCH } else { 26.0 })
                .px(if tv { tv_metrics::SEG_CHIP_PX } else { 12.0 })
                .radius(if tv { 17.0 } else if compact() { TOUCH / 2.0 } else { 13.0 })
                .center()
                .cursor(Cursor::Pointer)
                .fill(if sel { if tv { c(0xEDEDED) } else { white(0.92) } } else if tv { white(0.06) } else { white(0.0) })
                .hover_fill(if sel { if tv { c(0xEDEDED) } else { white(0.92) } } else if tv { white(0.12) } else { white(0.1) })
                .tv()
                .focus_fill(if sel { black(0.10) } else { white(0.16) })
                .on_choose(move |s: &mut State, tx: &mut Tx| pick(s, i, tx))
                .child(label(
                    *o,
                    if tv { tv_metrics::SEG_LABEL } else { 12.5 },
                    if tv && !sel { 500.0 } else { 600.0 },
                    if sel { if tv { c(0x141312) } else { c(0x111111) } } else { if tv { c(0xE2E2E2) } else { c(0xD8D8D8) } },
                ));
            if tv && !sel { chip.border(1.0, white(0.22)) } else { chip }
        }))
}

fn toggle(key: impl Into<String>, name: &'static str, on: bool, flip: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let key = key.into();
    if on_tv() {
        // The ring goes on the track (a visual child of the focused outer hit box), not on
        // the 48x41 outer box: the outer box has 5.5pt of air around the track horizontally
        // and 9.5pt vertically, so the 3.5pt ring extent stays inside the hit box.
        return el().key(format!("toggle-{key}")).label(name).size(tv_metrics::TOGGLE_OUTER_W, tv_metrics::TOGGLE_OUTER_H).radius(10.0).center().cursor(Cursor::Pointer)
            .hover_fill(white(0.06))
            .tv().no_focus_ring().on_press(move |s: &mut State, tx: &mut Tx| flip(s, tx))
            .child(el().w(tv_metrics::TOGGLE_TRACK_W).h(tv_metrics::TOGGLE_TRACK_H).radius(tv_metrics::TOGGLE_TRACK_H / 2.0).fill(if on { white(0.9) } else { white(0.14) }).border(1.0, white(0.12)).focus_ring(TV_FOCUS_RING_W, TV_FOCUS_RING_GAP, Color::WHITE)
                .child(el().size(tv_metrics::TOGGLE_KNOB, tv_metrics::TOGGLE_KNOB).radius(tv_metrics::TOGGLE_KNOB / 2.0).absolute(if on { tv_metrics::TOGGLE_TRACK_W - tv_metrics::TOGGLE_KNOB - 2.0 } else { 2.5 }, 2.5).fill(if on { c(0x111111) } else { white(0.85) })));
    }
    el().key(format!("toggle-{key}")).label(name).w(44.0).h(26.0).radius(13.0).cursor(Cursor::Pointer)
        .fill(if on { white(0.9) } else { white(0.14) }).border(1.0, white(0.12))
        .tv().focus_fill(if on { black(0.18) } else { white(0.16) }).on_switch(on, move |s: &mut State, tx: &mut Tx| flip(s, tx))
        .child(el().size(20.0, 20.0).radius(10.0).absolute(if on { 21.0 } else { 3.0 }, 3.0).fill(if on { c(0x111111) } else { white(0.85) }))
}
fn button(key: impl Into<String>, text_: &str, press: impl Fn(&mut State, &mut Tx) + 'static) -> El { button_of(key.into(), text_, false, press) }

/// The one button a card is for.
fn main_button(key: impl Into<String>, text_: &str, press: impl Fn(&mut State, &mut Tx) + 'static) -> El { button_of(key.into(), text_, true, press) }

fn button_of(key: String, text_: &str, main: bool, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let b = el().key(key).h(if on_tv() { tv_metrics::SETTINGS_BUTTON_H } else if compact() { TOUCH } else { 32.0 }).px(if on_tv() { 15.0 } else { 14.0 }).radius(if on_tv() { 20.0 } else if compact() { TOUCH / 2.0 } else { 19.0 }).center().cursor(Cursor::Pointer)
        .fill(if main { white(0.92) } else { white(0.12) }).hover_fill(if main { Color::WHITE } else { white(0.2) })
        .tv().on_press(move |s: &mut State, tx: &mut Tx| press(s, tx))
        .child(label(text_, if on_tv() { tv_metrics::SETTINGS_BUTTON_LABEL } else { 13.0 }, 600.0, if main { c(0x111111) } else { Color::WHITE }));
    if main { b.feels(Feel::Press) } else { b }
}

/// One text field, as the sign-in page's fields are drawn: a fixed-height centred row carrying the
/// chrome, with the input growing inside it. (Styling the bare input, or a plain box, collapsed to
/// its intrinsic width — an empty input measures ~0 — so the placeholder spilled over neighbours.)
fn text_field(edit: &rune::TextEdit, key: &'static str, hint: &str, pick: fn(&mut State) -> &mut rune::TextEdit) -> El {
    if on_tv() {
        // TV text entry: a focusable field button opens the in-app TV keyboard modal, which also
        // offers the inline/system text field. No raw inline field focus trap on the page.
        let secure = tv::secure_field(key);
        let shown = if edit.text.is_empty() {
            hint.to_string()
        } else if secure {
            "•".repeat(edit.text.chars().count())
        } else {
            edit.text.clone()
        };
        return row().key(key).label(hint).grow(1.0).shrink().min_w(0.0).h(44.0).radius(10.0).px(14.0).items_center()
            .fill(white(0.06)).border(1.0, white(0.12)).cursor(Cursor::Pointer)
            .help("Edit with the on-screen keyboard")
            .tv().on_press(move |s: &mut State| s.open_tv_keyboard(key))
            .child(label(shown, tv_metrics::CONTROL_LABEL, if edit.text.is_empty() { 400.0 } else { 500.0 }, if edit.text.is_empty() { c(0x8A8A8A) } else { Color::WHITE })
                .truncate().grow(1.0).shrink())
            .child(icon(&icons::PENCIL, 14.5).color(white(0.55)));
    }
    row().role("textbox").grow(1.0).shrink().min_w(0.0).h(44.0).radius(12.0).px(14.0).items_center()
        .fill(white(0.06)).border(1.0, white(0.12)).cursor(Cursor::Text)
        .child(text_input(edit, TextStyle::new(14.0, 400.0)).key(key).single_line().label(hint)
            .placeholder(hint, c(0x8A8A8A)).color(white(1.0)).grow(1.0).shrink().min_w(0.0).on_edit(pick))
}

// ---- Sign in ---------------------------------------------------------------------------------------------------

/// Signing this app's core in to the account: from the phone (as a TV signs in), or with email and password.
/// The camera QR scanner page (Android): live preview (frames arrive already rotated upright
/// from the native camera), framing corners, and a Cancel that releases the camera.
fn scan_overlay(s: &State, w: f32, h: f32) -> El {
    let bw = (w - 64.0).min(430.0).max(200.0);
    // Leave room for the title, hints, Cancel and gaps in the safe-reduced height, so a
    // short landscape phone never clips the column (it also scrolls, below, if still tall).
    let bh = (bw * 1.45).min((h - 170.0).max(110.0));
    let preview: El = match &s.qr_preview {
        Some(px) => el().key("qr-preview").w(bw).h(bh).radius(16.0).clip_rounded(16.0).pixels_fit(px, SurfaceFit::Fill),
        None => el().key("qr-preview").w(bw).h(bh).radius(16.0).center().fill(white(0.06))
            .child(label("Starting camera…", 14.0, 400.0, c(DIM))),
    };
    let frame = el().w(bw).h(bh)
        .child(preview.pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)))
        // Framing corners (28x3 / 3x28 white bars at the preview box's corners).
        .child(el().pin(Some(-2.0), Some(-2.0), None, None).w(28.0).h(3.0).fill(white(0.9)))
        .child(el().pin(Some(-2.0), Some(-2.0), None, None).w(3.0).h(28.0).fill(white(0.9)))
        .child(el().pin(None, Some(-2.0), Some(-2.0), None).w(28.0).h(3.0).fill(white(0.9)))
        .child(el().pin(None, Some(-2.0), Some(-2.0), None).w(3.0).h(28.0).fill(white(0.9)))
        .child(el().pin(Some(-2.0), None, None, Some(-2.0)).w(28.0).h(3.0).fill(white(0.9)))
        .child(el().pin(Some(-2.0), None, None, Some(-2.0)).w(3.0).h(28.0).fill(white(0.9)))
        .child(el().pin(None, None, Some(-2.0), Some(-2.0)).w(28.0).h(3.0).fill(white(0.9)))
        .child(el().pin(None, None, Some(-2.0), Some(-2.0)).w(3.0).h(28.0).fill(white(0.9)));
    col().w_full().h_full().fill(c(0x08080A))
        .child(col().key("qr-scroll").w_full().h_full().scroll(ScrollSpec { stick_bottom: false })
            .child(col().w_full().min_h(h).items_center().justify_center().gap(18.0).py(16.0)
                .child(label("Scan QR code", 17.0, 700.0, Color::WHITE))
                .child(frame)
                .child(label(if s.show_sign_in { "On the device that’s signed in, open Settings, then Account & devices, and choose Show code" } else { "Point the camera at the code" }, 13.0, 400.0, c(DIM))
                    .wrap().max_w(280.0).align(Align::Center))
                .child(button("qr-cancel", "Cancel", |s, _tx| s.stop_qr_scan()))
                .child(el().h(24.0))))
}

#[cfg(test)]
thread_local! { static QR_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// Addresses whose code rows are kept: a TV can show a Quick Connect code and a watch-history code together.
const QR_KEPT: usize = 4;

/// The same rows for a code that stays on screen: drawn from Rune every frame, so keep each recent address's rows
/// (a second code would evict a single slot every frame) and forget the oldest once a few are held.
/// Core's own maker (`jasktv_core::qr`); the website's preview has no core and draws no code.
pub(crate) fn qr_rows_cached(text: &str) -> std::rc::Rc<Vec<String>> {
    thread_local! { static HELD: std::cell::RefCell<Vec<(String, std::rc::Rc<Vec<String>>)>> = const { std::cell::RefCell::new(Vec::new()) }; }
    let held: Option<std::rc::Rc<Vec<String>>> = HELD.with(|c| {
        let mut held = c.borrow_mut();
        let at = held.iter().position(|(was, _)| was.as_str() == text)?;
        let found = held.remove(at);
        let rows = found.1.clone();
        held.push(found);
        Some(rows)
    });
    if let Some(rows) = held { return rows; }
    #[cfg(test)]
    QR_BUILDS.with(|c| c.set(c.get() + 1));
    #[cfg(not(target_arch = "wasm32"))]
    let rows = std::rc::Rc::new(jasktv_core::qr(text));
    #[cfg(target_arch = "wasm32")]
    let rows = std::rc::Rc::new(Vec::new());
    HELD.with(|c| {
        let mut held = c.borrow_mut();
        if held.len() >= QR_KEPT { held.remove(0); }
        held.push((text.to_string(), rows.clone()));
    });
    rows
}

/// A QR code from module rows ('1' dark), on white with a quiet margin.
fn qr_block_sized(lines: &[String], max_px: f32) -> El {
    let n = lines.len().max(1) as f32;
    let m = (max_px / n).floor().max(2.0);
    lines.iter().enumerate().fold(col().px(4.0 * m).py(4.0 * m).fill(Color::WHITE).radius(12.0), |q, (y, line)| {
        let mut r = row().h(m);
        let bytes = line.as_bytes();
        let mut x = 0;
        while x < bytes.len() {
            let dark = bytes[x] == b'1';
            let start = x;
            while x < bytes.len() && (bytes[x] == b'1') == dark { x += 1; }
            let cell = el().key(format!("qr-{y}-{start}")).size((x - start) as f32 * m, m);
            r = r.child(if dark { cell.fill(c(0x111111)) } else { cell });
        }
        q.child(r)
    })
}

/// The 8-character pairing code formatted as two groups of four, matching what both screens show.
fn pair_code_text(code: &str) -> String {
    let c: String = code.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_uppercase();
    if c.len() == 8 { format!("{} {}", &c[..4], &c[4..]) } else { c }
}

#[cfg(test)]
mod computer_name_tests {
    use super::computer_name;

    #[test]
    fn this_computers_name_is_mac_pc_or_linux_computer_wherever_it_is_written() {
        assert_eq!([computer_name(true, false, false), computer_name(false, false, false), computer_name(false, true, false)], ["this Mac", "this PC", "this computer"]);
        assert_eq!([computer_name(true, false, true), computer_name(false, false, true), computer_name(false, true, true)], ["This Mac", "This PC", "This computer"]);
    }
}

#[cfg(test)]
mod sources_instant_tests {
    use super::*;

    fn size() -> (f32, f32) { if on_tv() { (960.0, 540.0) } else if forced_phone() { (412.0, 900.0) } else { (1400.0, 900.0) } }

    /// Core sorts cached torrents first inside the torrent group; the sheet labels them and draws the order it was given.
    #[test]
    fn instant_pills_mark_cached_torrents_only_and_core_order_is_kept() {
        let sources = vec![
            Source { key: "tor|movie:1|normal".into(), origin: "torrent".into(), from: "Index".into(), version: "1080p".into(), ..Default::default() },
            Source { key: "tor|movie:1|cached".into(), origin: "torrent".into(), from: "Index".into(), version: "1080p".into(),
                instant: Some("torbox".into()), ..Default::default() },
            Source { key: "tor|movie:1|premium".into(), origin: "torrent".into(), from: "Other".into(), version: "720p".into(),
                instant: Some("premiumize".into()), ..Default::default() },
            Source { key: "pl|movie:1|copy".into(), origin: "playlist".into(), from: "List".into(), version: "720p".into(), ..Default::default() },
        ];
        let size = size();
        let app = rune::App::new(rune::AppSpec::without_init("t", size, view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.library = Some(Library::default());
        let card = Card { key: "movie:1".into(), title: "A film".into(), tmdb: Some(1), ..Default::default() };
        s.open.push(crate::Open { card: card.clone(), page: Some(TitlePage { card: card.clone(), ..Default::default() }), season: 1,
            downloaded_only: false, guide: vec![], late: false, sources: Some(crate::SourcesSheet { episode: None, expanded: false }), person: None });
        s.sources = Some(("movie|1|0".into(), Sources { sources, torrents: "done".into(), addons: "off".into(), ..Default::default() }));
        let mut rt = rune::Runtime::new(s, view, size, rune::Env::new(true, 1.0));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        let els: Vec<rune::ElementInfo> = rt.elements();
        let row = |key: &str| format!("source-{key}");
        let has = |path_key: &str, text: &str| els.iter().any(|e| e.path.split('/').any(|k| k == path_key) && e.text.as_deref() == Some(text));
        assert!(has(&row("tor|movie:1|cached"), "Instant · TorBox"), "a TorBox cached torrent gets its pill");
        assert!(has(&row("tor|movie:1|premium"), "Instant · Premiumize"), "a Premiumize cached torrent gets its pill");
        assert!(has(&row("tor|movie:1|normal"), "Torrent"), "a plain torrent is marked Torrent");
        assert!(!els.iter().any(|e| e.path.split('/').any(|k| k == row("tor|movie:1|normal")) && e.text.as_deref().is_some_and(|t| t.contains("Instant"))),
            "a plain torrent has no Instant pill");
        assert!(!els.iter().any(|e| e.path.split('/').any(|k| k == row("tor|movie:1|cached")) && e.text.as_deref() == Some("Torrent")),
            "an instant torrent is not also called plain Torrent");
        assert!(!els.iter().any(|e| e.path.split('/').any(|k| k == row("pl|movie:1|copy"))
            && e.text.as_deref().is_some_and(|t| t == "Torrent" || t.contains("Instant"))), "a playlist copy carries neither torrent pill");
        let y = |key: &str| { let full = row(key); els.iter().find(|e| e.key.as_deref() == Some(full.as_str())).map(|e| e.rect[1]).unwrap_or_else(|| panic!("no row {key}")) };
        assert!(y("tor|movie:1|normal") < y("tor|movie:1|cached"), "the sheet keeps the order core sent instead of sorting again");
    }

    /// Known services draw from fixed words; only an unknown one is formatted, into its own spelling.
    #[test]
    fn instant_pills_use_static_words_for_known_services() {
        let src = |instant: &str| Source { instant: Some(instant.into()), ..Default::default() };
        super::PILL_FORMATS.with(|c| c.set(0));
        for (service, want) in [("torbox", "Instant · TorBox"), ("premiumize", "Instant · Premiumize"), ("realdebrid", "Instant · Real-Debrid")] {
            assert_eq!(instant_pill(&src(service)).as_deref(), Some(want));
        }
        assert_eq!(super::PILL_FORMATS.with(|c| c.get()), 0, "known services were formatted on every frame");
        assert_eq!(instant_pill(&src("otherbox")).as_deref(), Some("Instant · otherbox"));
        assert_eq!(super::PILL_FORMATS.with(|c| c.get()), 1, "an unknown service is still formatted once");
    }
}

#[cfg(test)]
mod title_action_room_tests {
    use super::*;

    #[test]
    fn a_longer_action_label_takes_a_line_its_room_counts() {
        let short = ["Watchlist", "Manage files"];
        let long = ["Watchlist", "Manage all the files of this title"];
        let row = |labels: &[&str]| { let widths: Vec<f32> = labels.iter().map(|l| title_action_pill_w(l)).collect(); title_action_lines(&widths, 300.0, TITLE_ACTION_GAP) };
        assert_eq!(row(&short), 1, "the two short pills fit one line at this width");
        assert_eq!(row(&long), 2, "a longer translated label takes a line the room must keep");
        assert_eq!(title_action_lines(&[], 300.0, TITLE_ACTION_GAP), 1, "an empty row still keeps one line");
    }

    #[test]
    fn a_wide_label_is_measured_wider_than_a_narrow_one() {
        assert!(title_action_text_w("WMWM", 14.0) > title_action_text_w("iiii", 14.0) + 20.0);
        let (a, b) = (title_action_pill_w("Sources"), title_action_pill_w("Sources and episodes"));
        assert_eq!(title_action_lines(&[a, b], a + b + TITLE_ACTION_GAP + 1.0, TITLE_ACTION_GAP), 1);
        assert_eq!(title_action_lines(&[a, a], a * 2.0 + TITLE_ACTION_GAP - 1.0, TITLE_ACTION_GAP), 2);
    }

    /// The action row's height counts its own controls only: Manage files is in its own column or line, so its arrival
    /// can never add a line or change how the row wraps.
    #[test]
    fn a_titles_actions_keep_their_room_without_counting_manage_files() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (900.0, 700.0), view));
        let s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let card = Card { key: "movie:7".into(), title: "A title".into(), tmdb: Some(7), ..Default::default() };
        // Narrow enough that each control takes a line of its own: Play, Sources, Watchlist and Watched.
        let line = title_action_line_h(&s);
        assert_eq!(title_actions_reserve_h(&s, &card, 10.0), 4.0 * line + 3.0 * TITLE_ACTION_GAP,
            "only the wrapped row's own controls are counted; Manage files never adds a line");
    }
}

#[cfg(test)]
mod chrome_i18n_tests {
    use super::*;
    use crate::i18n::{install, lock_locale, LanguagePref};
    use rune::{A11yAuditRule, App, AppSpec, Runtime};

    struct English;
    impl English {
        fn new() -> Self { install(LanguagePref::En); Self }
    }
    impl Drop for English {
        fn drop(&mut self) { install(LanguagePref::En); }
    }

    /// The root's chrome words and dialog labels come from the catalogue, not literals kept in `ui.rs`.
    #[test]
    fn chrome_words_and_dialog_labels_follow_the_chosen_language() {
        let _lock = lock_locale();
        let _rune = rune::labels::test_lock();
        let _english = English::new();
        install(LanguagePref::Fr);
        assert_eq!(sort_label(0), "Ajoutés récemment");
        assert_eq!(search_words(), "Films, séries, chaînes, jeux");
        assert_eq!(crate::t!("Close"), "Fermer");
        assert_eq!(crate::tf!("chrome.endsAt", "time" => "21:00"), "Fin à 21:00");
        assert_eq!(crate::tp!("chrome.moreCount", 3u64), "3 de plus");
        install(LanguagePref::PtBr);
        assert_eq!(crate::t!("Play"), "Reproduzir");
        assert_eq!(crate::t!("Back to the full player"), "Voltar ao player completo");
    }

    fn unnamed(rt: &Runtime<State>) -> Vec<String> {
        rt.a11y_audit().into_iter().filter(|i| i.rule == A11yAuditRule::UnnamedControl).map(|i| format!("{:?} {}", i.key, i.detail)).collect()
    }

    fn audit_view(view: fn(&State, &mut rune::Cx<State>) -> El) -> Runtime<State> {
        let size = (400.0, 300.0);
        let app = App::new(AppSpec::without_init("t", size, view));
        let s = crate::first_state(app.handle(), crate::prefs::Prefs::default(), None, true, true);
        let mut rt = Runtime::new(s, view, size, rune::Env::new(true, 1.0));
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        rt
    }

    fn bare_button(_s: &State, _cx: &mut rune::Cx<State>) -> El {
        el().child(el().key("bare").role("button").focusable(true).on_press(|_: &mut State, _: &mut Tx| {}))
    }

    fn named_button(_s: &State, _cx: &mut rune::Cx<State>) -> El {
        el().child(el().key("named").role("button").label(crate::t!("Close")).focusable(true).on_press(|_: &mut State, _: &mut Tx| {}))
    }

    fn named(rt: &Runtime<State>, key: &str, words: &str) -> bool {
        rt.elements().iter().any(|e| e.path.split('/').any(|k| k == key)
            && (e.label.as_deref() == Some(words) || e.accessible_name.as_deref() == Some(words)))
    }

    fn shows_under(rt: &Runtime<State>, key: &str, words: &str) -> bool {
        rt.elements().iter().any(|e| e.path.split('/').any(|k| k == key) && e.text.as_deref() == Some(words))
    }

    fn shows_words(rt: &Runtime<State>, words: &str) -> bool {
        rt.elements().iter().any(|e| [e.text.as_deref(), e.label.as_deref(), e.accessible_name.as_deref()].into_iter().flatten().any(|w| w == words))
    }

    fn help_of(rt: &Runtime<State>, key: &str) -> Option<String> {
        rt.elements().iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.help.clone())
    }

    /// The shell's search, devices and downloads controls, the search heading and the download status words all
    /// follow the catalogue in each layout.
    #[test]
    fn shell_controls_and_download_words_follow_the_chosen_language() {
        let _lock = lock_locale();
        let _rune = rune::labels::test_lock();
        let _english = English::new();
        install(LanguagePref::Fr);
        assert_ne!(crate::t!("Downloads"), "Downloads", "the catalogue is French");
        let item = |state: &str| crate::DownloadItem { id: "d".into(), state: state.into(), ..Default::default() };
        let rt = crate::ui::downloads::testkit::view(move |s| {
            crate::devices::pretend();
            s.downloads = vec![item("queued")];
        }, crate::ui::view);
        assert!(named(&rt, "nav-downloads", crate::t!("Downloads")), "the downloads control is named in French");
        assert!(!named(&rt, "nav-downloads", "Downloads"), "the downloads control kept its English name");
        if crate::devices::linked() {
            assert!(named(&rt, "nav-devices", crate::t!("Devices")), "the devices control is named in French");
            assert!(!named(&rt, "nav-devices", "Devices"), "the devices control kept its English name");
            if desktop_layout() || on_tv() {
                let (devices, downloads) = (help_of(&rt, "nav-devices").unwrap_or_default(), help_of(&rt, "nav-downloads").unwrap_or_default());
                assert!(devices.contains(crate::t!("Devices")) && !devices.contains("Devices"), "the devices hint is French: {devices:?}");
                assert!(downloads.contains(crate::t!("Downloads")) && !downloads.contains("Downloads"), "the downloads hint is French: {downloads:?}");
            }
        }
        if on_tv() || phone_layout() {
            assert!(named(&rt, "nav-search", crate::t!("Search")), "the search control is named in French");
            assert!(!named(&rt, "nav-search", "Search"), "the search control kept its English name");
        }
        let rt = crate::ui::downloads::testkit::view(move |s| {
            crate::devices::pretend();
            s.downloads = vec![item("queued")];
            s.search_open = true;
        }, crate::ui::view);
        if desktop_layout() || phone_layout() {
            assert!(shows_words(&rt, crate::t!("Movies, shows, channels, games")), "the search field says its French words");
        }
        if desktop_layout() {
            assert!(shows_words(&rt, crate::t!("Search")), "the desktop search heading is in French");
            assert!(shows_under(&rt, "nav-downloads", crate::t!("Waiting")), "a queued download says Waiting in French");
        }
        if phone_layout() {
            assert!(named(&rt, "nav-search-close", crate::t!("Close search")), "the phone close-search circle is named in French");
            assert!(!named(&rt, "nav-search-close", "Close search"), "the phone close-search circle kept its English name");
        }
        if desktop_layout() {
            let rt = crate::ui::downloads::testkit::view(move |s| {
                crate::devices::pretend();
                s.downloads = vec![item("failed"), item("failed")];
            }, crate::ui::view);
            assert!(shows_under(&rt, "nav-downloads", &crate::tf!("chrome.failedCount", "count" => 2)), "counted failures are in French");
            assert!(!shows_under(&rt, "nav-downloads", "2 failed"), "counted failures kept their English words");
            let rt = crate::ui::downloads::testkit::view(move |s| {
                crate::devices::pretend();
                s.downloads = vec![item("running")];
            }, crate::ui::view);
            assert!(shows_under(&rt, "nav-downloads", crate::t!("Starting")), "a starting download says so in French");
            assert!(!shows_under(&rt, "nav-downloads", "Starting"), "a starting download kept its English word");
        }
    }

    /// An icon-only pressable with no label is caught; one carrying the catalogue's label is not.
    #[test]
    fn an_unnamed_button_is_caught_and_a_labelled_one_passes() {
        let bad = unnamed(&audit_view(bare_button));
        assert!(bad.iter().any(|issue| issue.contains("bare")), "{bad:?}");
        assert!(unnamed(&audit_view(named_button)).is_empty());
    }
}
