//! The pieces every screen is built from: the glass materials, the carousel (a sideways row of cards) and the card
//! grid. Pages compose these; none builds its own copy.

use std::cell::RefCell;
use std::collections::HashMap;
use rune::{BackdropBlur, Color, Cursor, El, ScrollGlide, ScrollPos, Spring, Tx, col, el, icon, row};

use crate::icons;
use crate::ui::{page_start, black, c, white};
use crate::State;

// ---- materials -------------------------------------------------------------------------------------------------

/// The Glass setting, for the panels drawn this frame: 0 clear, 1 frosted, 2 solid.
pub static GLASS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);

/// A glass panel: the page behind blurred, its colour lifted (as Apple's and Windows' materials do), a faint tint
/// and a light top edge. `tint` is the frosted fill's opacity; Clear halves it, Solid draws an opaque panel.
pub fn glass(e: El, sigma: f32, tint: f32) -> El {
    match GLASS.load(std::sync::atomic::Ordering::Relaxed) {
        2 => e.fill(c(0x1C1C1E)),
        0 => e.backdrop_blur(BackdropBlur::new(sigma * 0.5).saturate(1.9)).fill(c(0x18181A).alpha(tint * 0.45)),
        _ => e.backdrop_blur(BackdropBlur::new(sigma).saturate(1.6).brightness(0.98)).fill(c(0x18181A).alpha(tint)),
    }
}

/// A round glass button with an icon (Back, the carousel's arrows).
pub fn glass_circle(i: &'static rune::Icon, help: &str, size: f32) -> El {
    glass(el().size(size, size).radius(size / 2.0).center(), 16.0, 0.55).gradient(white(0.14), black(0.22))
        .border_gradient(1.0, white(0.38), white(0.12)).hover_fill(c(0x3A3A3A).alpha(0.9)).cursor(Cursor::Pointer).help(help)
        .child(icon(i, size * 0.46).color(c(0xF2F2F2)))
}

/// A frosted badge over a poster (Android's PosterFrost, badge tone): the art behind blurred and darkened, a light rim.
pub fn frost(e: El) -> El {
    e.backdrop_blur(BackdropBlur::new(10.0).saturate(1.4).brightness(0.8)).fill(c(0x1A1A1A).alpha(0.45)).border(1.0, white(0.22))
}

/// The page's solid backing behind a hero, `height` tall, fading out over the 96 points below it: the dithered
/// background shows only from the first line of content under the hero, never behind its art.
pub fn hero_wash(height: f32) -> El {
    let total = height + 96.0;
    let solid = height / total;
    el().key("hero-wash").pin(Some(0.0), Some(0.0), Some(0.0), None).h(total)
        .linear_gradient(std::f32::consts::PI, [(0.0, c(crate::ui::CANVAS)), (solid, c(crate::ui::CANVAS)), (1.0, c(crate::ui::CANVAS).alpha(0.0))])
}

// ---- carousel --------------------------------------------------------------------------------------------------

thread_local! {
    /// Each carousel's last scroll position (offset, furthest offset, viewport width), for its arrows.
    static AT: RefCell<HashMap<String, [f32; 3]>> = RefCell::new(HashMap::new());
}

fn at(key: &str) -> [f32; 3] { AT.with(|a| a.borrow().get(key).copied().unwrap_or([0.0, f32::MAX, 0.0])) }

/// A sideways row of cards. The mouse wheel scrolls it while the pointer is over it (at either end the wheel goes
/// on to the page), trackpads swipe it, and round arrows at its ends, shown on hover where there is more that way,
/// glide it about a screen of cards.
pub fn carousel(s: &State, key: String, children: Vec<El>) -> El { carousel_at(s, key, page_start() + 16.0, children) }

/// A carousel whose first card starts `inset` from the window's left edge.
pub fn carousel_at(s: &State, key: String, inset: f32, children: Vec<El>) -> El {
    let watch = key.clone();
    let strip = row().key(key.clone()).w_full().scroll_x().scroll_x_wheel(true).gap(14.0).pl(inset).pr(16.0).py(6.0)
        .children(children)
        .on_scroll_offset(move |p: ScrollPos| AT.with(|a| { a.borrow_mut().insert(watch.clone(), [p.offset[0], p.max[0], p.viewport[0]]); }));
    let hovered = key.clone();
    let mut wrap = el().key(format!("{key}-carousel")).w_full().child(strip)
        .on_hover_change(move |s: &mut State, on: bool, _: &mut Tx| {
            if on { s.hover_row = Some(hovered.clone()); } else if s.hover_row.as_deref() == Some(&hovered) { s.hover_row = None; }
        });
    if s.hover_row.as_deref() == Some(key.as_str()) {
        let [offset, max, _] = at(&key);
        if offset > 1.0 { wrap = wrap.child(arrow(&key, -1.0)); }
        if offset < max - 1.0 { wrap = wrap.child(arrow(&key, 1.0)); }
    }
    wrap
}

fn arrow(key: &str, way: f32) -> El {
    let k = key.to_string();
    let (i, help) = if way < 0.0 { (&icons::CHEVRON_LEFT, "Back") } else { (&icons::CHEVRON_RIGHT, "More") };
    let button = glass_circle(i, help, 44.0).key(format!("{key}-{}", if way < 0.0 { "prev" } else { "next" }))
        .on_press(move |_: &mut State, tx: &mut Tx| {
            let [offset, max, viewport] = at(&k);
            let to = (offset + way * (viewport - page_start() - 120.0).max(240.0)).clamp(0.0, max.min(1e7));
            tx.scroll_to_glide(k.clone(), to, 0.0, ScrollGlide::new().spring(Spring::new(0.35, 0.0)));
        });
    // Over the row's ends, centred on the cards (the left one clear of the sidebar).
    let side = col().pin(if way < 0.0 { Some(page_start() + 4.0) } else { None }, Some(0.0), if way < 0.0 { None } else { Some(12.0) }, Some(0.0))
        .center().child(button);
    side
}

// ---- grid ------------------------------------------------------------------------------------------------------

pub const GRID_GAP: f32 = 14.0;

/// The grid's columns and card width for a page `w` wide: cards near 176 points (between about 150 and 210), as
/// many as fit, the row filled edge to edge. A hair under the exact width, so rounding can never push a card over.
pub fn grid_columns(w: f32) -> (usize, f32) {
    let usable = w - page_start() - 32.0;
    let cols = ((usable + GRID_GAP) / (176.0 + GRID_GAP)).round().max(2.0);
    let width = ((usable - (cols - 1.0) * GRID_GAP) / cols - 0.5).floor();
    (cols as usize, width)
}

/// One row of a grid: `cards` side by side at `width`, from the page's left edge.
pub fn grid_row(cards: Vec<El>) -> El {
    row().w_full().gap(GRID_GAP).pl(page_start() + 16.0).pr(16.0).pb(16.0).children(cards)
}

/// Cards in fixed rows across the page (search, Library, "On your server").
pub fn grid(w: f32, count: usize, mut card: impl FnMut(usize, f32) -> El) -> El {
    let (n, width) = grid_columns(w);
    col().w_full().children((0..count.div_ceil(n)).map(|r| grid_row((r * n..((r + 1) * n).min(count)).map(|i| card(i, width)).collect())))
}
