//! The pieces every screen is built from: the glass materials, the carousel (a sideways row of cards) and the card
//! grid. Pages compose these; none builds its own copy.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use rune::{BackdropBlur, Color, Cursor, El, Live, ScrollGlide, ScrollPos, ScrollSource, ScrollSpec, Spring, Tx, col, el, icon, row};

use crate::icons;
use crate::ui::{
    Tv, art, black, bytes_text, c, compact, content_inset, download_bar, download_frac, download_status_text, label,
    page_start, speed_text, tv_metrics, white,
};
use crate::{Dest, DownloadItem, State};

// ---- materials -------------------------------------------------------------------------------------------------

/// The Glass setting, for the panels drawn this frame: 0 clear, 1 frosted, 2 solid.
pub static GLASS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);

/// The neutral glass tint the desktop/fallback surfaces share: the Compose app's warm-neutral glass
/// (0xE62A2A2A family — the hex here is opaque and each surface applies its own alpha). Live
/// phone glass draws no wash fill (Compose's live material has none); desktop chrome keeps its
/// neutral tint and the sidebar uses its own darker 0x18181A fill.
const GLASS_TINT: u32 = 0x2A2A2A;
/// Compose's opaque dark inner fill for menus (alpha .60) and sheets (alpha .70).
const GLASS_DARK: u32 = 0x0E0D0C;
/// Compose desktop sidebar fill (0x18181A: .42 Frosted / .35 Clear, see `sidebar_fill_alpha_for`).
const GLASS_SIDEBAR: u32 = 0x18181A;

/// The specular rim: Compose's `ChromeRim` fades white(.38) -> white(.06) -> white(.12)
/// top-to-bottom. Rune's border_gradient is two-stop, so this keeps the bright top edge and the
/// faint lower edge (white .12); the darker middle stop is approximated by the gradient.
fn glass_rim_bottom() -> Color { white(0.12) }

/// Set from the frame's `cx.system_reduced_transparency()` in `ui::view_inner`, alongside
/// `GLASS`. When the OS asks for reduced transparency, glass skips the backdrop pass entirely
/// and uses a stronger readable fill instead of leaving the low live-tint alpha behind.
pub static GLASS_REDUCED_TRANSPARENCY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn reduced_transparency() -> bool { GLASS_REDUCED_TRANSPARENCY.load(std::sync::atomic::Ordering::Relaxed) }

/// The website's TV is drawn by the visitor's own computer, which has the power for glass a TV hasn't.
const TV_ON_WEBSITE: bool = cfg!(all(target_arch = "wasm32", feature = "demo"));

/// Whether glass must skip the live backdrop blur: the TV layout (Android TV / Fire TV and the
/// JASKTV_TV preview) keeps the low-cost no-blur fallback. Android before its first chrome setup
/// is also treated as unblurred so an Android TV can never take a blur on a pre-init frame.
/// Desktop windows blur live at their per-surface sigma. Phone live surfaces use Compose's
/// constant 16.7pt sigma via `blur_sigma_for`; `glass_material`/`glass` stay flat on phones,
/// while `glass_live`, `glass_circle` and the panel helpers draw the live recipe.
fn unblurred_glass() -> bool {
    (crate::ui::on_tv() && !TV_ON_WEBSITE) || (cfg!(target_os = "android") && !crate::ui::chrome_initialized())
}

/// Whether the compact phone/tablet material applies: Android non-TV or the desktop
/// JASKTV_PHONE preview. TV (on_tv) is always excluded.
fn phone_glass() -> bool { !crate::ui::on_tv() && crate::ui::phone_layout() }

/// Compose's live material renders the page at quarter size with a 28dp blur radius and scales
/// it up; Skia's Gaussian standard deviation is `0.57735 * radius + 0.5` = 16.7pt. Rune takes
/// sigma directly in points, so every live phone surface uses this one value.
const PHONE_BLUR_SIGMA: f32 = 16.7;

/// The live-blur sigma passed to Rune for a surface requesting `sigma`: phones match Compose's
/// constant 16.7pt everywhere; desktop preserves its per-surface sigma.
fn blur_sigma_for(sigma: f32, phone: bool) -> f32 {
    if sigma <= 0.0 || !sigma.is_finite() { return 0.0; }
    if phone { PHONE_BLUR_SIGMA } else { sigma }
}

/// Phone live blur: Clear thins Compose's 16.7pt sigma by 0.6x with the same recipe otherwise.
fn phone_live_sigma_for(sigma: f32, clear: bool) -> f32 {
    let sigma = blur_sigma_for(sigma, true);
    if clear { sigma * 0.6 } else { sigma }
}

/// Minimum live tint alphas for desktop live glass: a Clear live surface must still hold white
/// text over bright blurred art (0.35), and Frosted keeps a stronger floor (0.45, covering the
/// tab/search tint 0.42) than Clear. Phone live glass has no wash fill, matching Compose; these
/// floors only dress its reduced/flat fallbacks.
const CLEAR_LIVE_MIN_ALPHA: f32 = 0.35;
const FROSTED_LIVE_MIN_ALPHA: f32 = 0.45;

/// The tint fill's opacity over a live blurred backdrop on desktop, for a surface whose tint is
/// `tint` (`clear` applies the shared 0.45 scaling first). Phone live glass uses no wash fill.
fn live_tint_alpha_for(tint: f32, clear: bool) -> f32 {
    if clear { (tint * 0.45).max(CLEAR_LIVE_MIN_ALPHA) } else { tint.max(FROSTED_LIVE_MIN_ALPHA) }
}

/// The old TV no-blur fill opacity (preserved exactly so TV styling does not shift with the
/// phone/reduced-transparency fallbacks): Frosted lands 0.72 at the tabs' 0.42 up to the 0.92
/// cap, Clear lower (0.53–0.66).
fn unblurred_tint_alpha(tint: f32, clear: bool) -> f32 {
    let base = if clear { tint * 0.45 } else { tint };
    (base + if clear { 0.34 } else { 0.30 }).clamp(0.0, 0.92)
}

/// The fill of a menu or sheet on a TV. With no blur under it, what it covers stays sharp: at the .85 the tint gave, the
/// title page's buttons and text could be read through its Sources.
const UNBLURRED_PANEL_ALPHA: f32 = 0.97;

/// The fill opacity for the phone/flat reduced-transparency sheen/rim material (no TV). Without
/// blur the fill hides bright art enough for white labels; reduced transparency is stronger
/// still (0.42 lift, 0.94 cap) while Clear remains visibly lighter.
fn flat_tint_alpha_for(tint: f32, clear: bool, reduced: bool) -> f32 {
    let base = if clear { tint * 0.45 } else { tint };
    let (lift, cap) = if reduced { (0.42, 0.94) } else if clear { (0.32, 0.90) } else { (0.28, 0.90) };
    let alpha = (base + lift).clamp(0.0, cap);
    // Low-tint surfaces (the hero Details pill asks for 0.30) still need a readable floor over
    // bright artwork; reduced transparency asks for a stronger one while keeping Clear lighter.
    if reduced { alpha.max(0.80) } else if clear { alpha.max(0.50) } else { alpha.max(0.64) }
}

/// The two variants of the one shared glass material.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GlassKind {
    /// Translucent glass: live backdrop blur on desktop, and on phones when built through
    /// [`glass_live`]/[`glass_circle`]/the panel helpers (Compose recipe); plain [`glass`]
    /// stays flat on phones. Honours the user's Glass setting (Clear / Frosted / Solid).
    Transparent,
    /// The same glass drawn opaque in the shared neutral tint, with the same sheen and rim, no blur.
    Solid,
}

/// Whether live glass can actually draw right now: not the TV/pre-init fallback, not Solid, and
/// not reduced transparency. Solid and accessibility modes stay free of
/// backdrop blur records and pass breaks.
pub(crate) fn glass_live_available() -> bool {
    glass_live_available_for(unblurred_glass(), GLASS.load(std::sync::atomic::Ordering::Relaxed), reduced_transparency())
}

fn glass_live_available_for(unblurred: bool, setting: u8, reduced: bool) -> bool {
    !unblurred && setting != 2 && !reduced
}

/// The one shared glass/frosted material constructor. `tint` is the frosted fill opacity; `sigma`
/// is the backdrop-blur radius, or 0.0 for panels over a flat page canvas. On phones this
/// constructor keeps the cheap flat fallback; use [`glass_live`] (or the panel helpers) for live
/// blurred surfaces. TV and reduced transparency always draw the flat material. Desktop keeps
/// the live blur.
pub fn glass_material(e: El, kind: GlassKind, sigma: f32, tint: f32) -> El {
    glass_material_with(e, kind, sigma, tint, false)
}

/// Translucent live glass: desktop keeps its live backdrop blur; phones use the Compose recipe
/// (16.7pt blur, saturate 1.5, no wash fill, top-lit sheen/rim). TV and reduced transparency
/// fall back to the shared flat sheen/rim material.
pub fn glass_live(e: El, sigma: f32, tint: f32) -> El {
    glass_material_with(e, GlassKind::Transparent, sigma, tint, true)
}

/// Live glass over artwork (title actions, Sources pill, hero Details): desktop and phone blur
/// live with no neutral/charcoal wash fill, so the art shows through as Compose does. TV/flat and
/// reduced-transparency fallbacks keep the shared neutral-tint sheen/rim material.
pub fn glass_live_art(e: El, sigma: f32) -> El {
    glass_material_with_fill(e, GlassKind::Transparent, sigma, 0.30, true, Some((GLASS_TINT, 0.0)))
}

/// Dark panel inner-fill opacity: Frosted uses Compose's `.60` menu / `.70` sheet; Clear uses
/// 0.6× so Clear and Frosted stay visibly distinct on panels that share the same blur.
fn panel_fill_alpha_for(base: f32, setting: u8) -> f32 {
    if setting == 0 { base * 0.6 } else { base }
}

/// Desktop sidebar fill `0x18181A`: Clear .35, Frosted .42 (Compose desktop recipe).
fn sidebar_fill_alpha_for(setting: u8) -> f32 {
    if setting == 0 { 0.35 } else { 0.42 }
}

/// Live glass panel with Compose's dark inner fill (`0x0E0D0C` at .60, Clear .36) for menus/popovers.
/// `tint` is only the TV/reduced fallback fill strength.
pub fn glass_menu(e: El, sigma: f32, tint: f32) -> El {
    let alpha = panel_fill_alpha_for(0.60, GLASS.load(std::sync::atomic::Ordering::Relaxed));
    glass_material_with_fill(e, GlassKind::Transparent, sigma, tint, true, Some((GLASS_DARK, alpha)))
}

/// Live glass panel with Compose's dark inner fill (`0x0E0D0C` at .70, Clear .42) for sheets/dialogs.
/// `tint` is only the TV/reduced fallback fill strength.
pub fn glass_sheet(e: El, sigma: f32, tint: f32) -> El {
    let alpha = panel_fill_alpha_for(0.70, GLASS.load(std::sync::atomic::Ordering::Relaxed));
    glass_material_with_fill(e, GlassKind::Transparent, sigma, tint, true, Some((GLASS_DARK, alpha)))
}

/// Desktop sidebar glass: the live neutral material with Compose's desktop sidebar fill
/// `0x18181A` at .42 Frosted / .35 Clear.
pub fn glass_sidebar(e: El, sigma: f32) -> El {
    let alpha = sidebar_fill_alpha_for(GLASS.load(std::sync::atomic::Ordering::Relaxed));
    glass_material_with_fill(e, GlassKind::Transparent, sigma, 0.42, true, Some((GLASS_SIDEBAR, alpha)))
}

fn glass_material_with(e: El, kind: GlassKind, sigma: f32, tint: f32, allow_live: bool) -> El {
    glass_material_with_fill(e, kind, sigma, tint, allow_live, None)
}

fn glass_material_with_fill(e: El, kind: GlassKind, sigma: f32, tint: f32, allow_live: bool, live_fill: Option<(u32, f32)>) -> El {
    // Mount whole, never fade in. Every element's default entrance is a 0.3s opacity fade and
    // backdrop-blur coverage is multiplied by the element's opacity, so a glass surface that
    // mounts after the first frame (popovers, sheets, menus) reads transparent at first and
    // only reached full frost ~0.3s later. `instant_entrances` opens it already frosted, in
    // the first frame; exits keep their fade.
    let e = e.instant_entrances();
    let setting = GLASS.load(std::sync::atomic::Ordering::Relaxed);
    let clear = setting == 0;
    let sheen = |e: El| e.gradient(white(0.14), black(0.28)).border_gradient(1.0, white(0.38), glass_rim_bottom());
    // A panel stands on black as often as on artwork: there a strong sheen is only a grey smear with a bright edge. What
    // lies straight on artwork (no fill of its own) keeps it.
    let over_art = matches!(live_fill, Some((_, a)) if a == 0.0);
    let panel = |e: El| e.gradient(white(0.045), white(0.02)).border_gradient(1.0, white(0.13), white(0.07));
    let flat_sheen = |e: El| e.gradient(white(0.16), black(0.34)).border_gradient(1.0, white(0.46), white(0.14));
    if kind == GlassKind::Solid || setting == 2 {
        return if unblurred_glass() || phone_glass() { sheen(e.fill(c(GLASS_TINT))) } else { panel(e.fill(c(0x1C1C1D))) };
    }
    let reduced = reduced_transparency();
    if sigma <= 0.0 {
        return if reduced {
            flat_sheen(e.fill(c(GLASS_TINT).alpha(flat_tint_alpha_for(tint, clear, true))))
        } else {
            sheen(e.fill(c(GLASS_TINT).alpha(if clear { tint * 0.45 } else { tint })))
        };
    }
    // TV (and Android pre-init) keeps its established styling exactly: old sheen/rim and old
    // lifted tint alpha. Phone flat and reduced transparency use the stronger fallback instead.
    if unblurred_glass() {
        // A panel has a fill of its own (`live_fill`) and words on it, over a page of words.
        let words = live_fill.is_some_and(|(_, a)| a > 0.0);
        return sheen(e.fill(c(GLASS_TINT).alpha(if words { UNBLURRED_PANEL_ALPHA } else { unblurred_tint_alpha(tint, clear) })));
    }
    if reduced {
        return flat_sheen(e.fill(c(GLASS_TINT).alpha(flat_tint_alpha_for(tint, clear, true))));
    }
    let phone = phone_glass();
    if phone && !allow_live {
        return flat_sheen(e.fill(c(GLASS_TINT).alpha(flat_tint_alpha_for(tint, clear, false))));
    }
    let sigma = blur_sigma_for(sigma, phone);
    if phone {
        // Phone live glass: 16.7pt Gaussian blur everywhere, saturation 1.5, brightness 1.0,
        // no dark wash fill. Clear thins blur to 0.6x; menus/sheets add their own inner fill.
        // Sheen and rim are white-only (top-lit translucent glass), never a black gradient,
        // so posters and waves show through clearly under the nav pill and circles.
        let blur = BackdropBlur::new(phone_live_sigma_for(sigma, clear)).saturate(1.5).brightness(1.0);
        let mut e = e.backdrop_blur(blur);
        if let Some((rgb, alpha)) = live_fill {
            e = e.fill(c(rgb).alpha(alpha));
        }
        let (top, bottom) = if clear { (0.10, 0.02) } else { (0.16, 0.03) };
        let (rim_top, rim_bottom) = if clear { (0.46, 0.16) } else { (0.42, 0.14) };
        return e.gradient(white(top), white(bottom)).border_gradient(1.0, white(rim_top), white(rim_bottom));
    }
    if clear {
        let e = e.backdrop_blur(BackdropBlur::new(sigma * 0.5).saturate(1.9).brightness(1.02));
        let mut e = if over_art { sheen(e) } else { panel(e) };
        e = match live_fill {
            Some((rgb, alpha)) => e.fill(c(rgb).alpha(alpha)),
            None => e.fill(c(GLASS_TINT).alpha(live_tint_alpha_for(tint, true))),
        };
        e
    } else {
        let e = e.backdrop_blur(BackdropBlur::new(sigma).saturate(1.6).brightness(1.0));
        let mut e = if over_art { sheen(e) } else { panel(e) };
        e = match live_fill {
            Some((rgb, alpha)) => e.fill(c(rgb).alpha(alpha)),
            None => e.fill(c(GLASS_TINT).alpha(live_tint_alpha_for(tint, false))),
        };
        e
    }
}

/// Translucent glass panel (the shared [`glass_material`] Transparent variant): live blurred on
/// desktop, flat fallback on phones/TV/reduced transparency. On phones use [`glass_live`] (or
/// the panel helpers) for live blur. A caller's later `.gradient`/`.border_gradient` replaces
/// the sheen and rim defaults, so prefer this constructor without overrides so every surface
/// keeps the same treatment.
pub fn glass(e: El, sigma: f32, tint: f32) -> El {
    glass_material(e, GlassKind::Transparent, sigma, tint)
}

/// Opaque solid glass panel (the shared [`glass_material`] Solid variant).
pub fn glass_solid(e: El) -> El {
    glass_material(e, GlassKind::Solid, 0.0, 1.0)
}

/// A panel over a flat page canvas (Settings' cards, where nothing but CANVAS is behind them), on every platform.
///
/// With nothing behind it there's nothing for glass to do, so it isn't: one even grey, and an edge just seen.
pub fn glass_flat(e: El) -> El {
    let lift = match GLASS.load(std::sync::atomic::Ordering::Relaxed) { _ if reduced_transparency() => 0.12, 0 => 0.055, 1 => 0.08, _ => 0.11 };
    e.instant_entrances().fill(white(lift)).border(1.0, white(0.06))
}

/// A round glass button with an icon (Back, the carousel's arrows, the bars' action circles).
/// Live frosted glass on desktop and phones (Compose's page/art glass), flat fallback on TV and
/// reduced transparency. Same neutral glass as `glass`, with Compose's sheen/rim; hover is a
/// white lift and keyboard focus the TV white ring plus a white wash that stays visible on the
/// tint fill (wash only off TV, via `Tv::tv`).
pub fn glass_circle(i: &'static rune::Icon, help: &str, size: f32) -> El {
    glass_circle_with(i, help, size)
}

/// [`glass_circle`] for a circle inside a scrolling page: a phone draws it flat. One live blur in a scroller
/// repaints the whole page on every frame of a scroll.
pub fn glass_circle_in_page(i: &'static rune::Icon, help: &str, size: f32) -> El {
    glass_circle_of(i, help, size, !crate::ui::phone_layout())
}

fn glass_circle_with(i: &'static rune::Icon, help: &str, size: f32) -> El {
    glass_circle_of(i, help, size, true)
}

fn glass_circle_of(i: &'static rune::Icon, help: &str, size: f32, live: bool) -> El {
    glass_circle_around(icon(i, size * 0.46).color(c(0xF4F1ED)), help, size, live)
}

/// [`glass_circle`] with something other than an icon in it.
pub fn glass_circle_around(face: El, help: &str, size: f32, live: bool) -> El {
    glass_material_with(el().size(size, size).radius(size / 2.0).center(), GlassKind::Transparent, 16.0, 0.55, live)
        .hover_fill(white(0.2)).cursor(Cursor::Pointer).help(help)
        .tv().focus_fill(white(0.24))
        .child(face)
}

/// A strip that stays put under a desktop's header while the page goes on beneath both, blurred here: solid, what it
/// covers would come out again above it, cut off. Elsewhere nothing shows above it, and it's solid.
pub fn held_strip(e: El) -> El {
    let clear = crate::ui::desktop_layout() && glass_live_available();
    if clear { e.radius(12.0).backdrop_blur(BackdropBlur::new(18.0).saturate(1.4).brightness(0.9)).fill(black(0.55)) } else { e.fill(c(crate::ui::CANVAS)) }
}

/// A frosted badge over a poster (Android's PosterFrost, badge tone): on desktop Frosted/Clear
/// the art behind is blurred and darkened under a neutral tint; on Android (phones/tablets and
/// TV), the TV layout, phone layout, reduced transparency or Glass = Solid the badge never takes
/// a live backdrop blur — badges sit on every card, so a per-card blur pass would be the exact
/// expensive path the TV/phone budget removes. The black fill is more opaque (0.58, or 0.68 under
/// reduced transparency) so white text stays readable over bright posters. Compose's badge sheen
/// (white .16 -> black .38) and rim either way, so poster badges sit in the same neutral glass
/// family. Clear/Frosted do not change the badge's own fill; Solid uses the unblurred fill.
pub fn frost(e: El) -> El {
    let reduced = reduced_transparency();
    let solid = GLASS.load(std::sync::atomic::Ordering::Relaxed) == 2;
    let unblurred_badge = reduced || solid || cfg!(target_os = "android") || (crate::ui::on_tv() && !TV_ON_WEBSITE) || crate::ui::phone_layout();
    let alpha = if reduced { 0.68 } else if unblurred_badge { 0.58 } else { 0.45 };
    let e = if unblurred_badge {
        e.fill(black(alpha))
    } else {
        e.backdrop_blur(BackdropBlur::new(10.0).saturate(1.5).brightness(0.8)).fill(black(alpha))
    };
    e.gradient(white(0.16), black(0.38)).border_gradient(1.0, white(0.45), white(0.12))
}

/// [`frost`] for the small round marks along a poster's foot: the picture blurred behind them, without the rim. Where a
/// badge isn't blurred (a TV, a phone, plain glass) it is one flat shape, the cheapest there is.
pub fn frost_mark(e: El) -> El {
    let plain = reduced_transparency() || GLASS.load(std::sync::atomic::Ordering::Relaxed) == 2 || cfg!(target_os = "android")
        || (crate::ui::on_tv() && !TV_ON_WEBSITE) || crate::ui::phone_layout();
    if plain { e.fill(black(0.5)) } else { e.backdrop_blur(BackdropBlur::new(8.0).saturate(1.4).brightness(0.85)).fill(black(0.22)) }
}

/// The page's solid backing behind a hero, `height` tall, fading out over the 96 points below it: the dithered
/// background shows only from the first line of content under the hero, never behind its art.
pub fn hero_wash(height: f32) -> El { hero_wash_with(c(crate::ui::CANVAS), height) }

/// [`hero_wash`] fading into `wash` (the live page wash on phone/desktop, CANVAS on TV).
pub fn hero_wash_with(wash: Color, height: f32) -> El {
    // The fade below the hero was 96pt at the preview scale: 82pt native on TV.
    let total = height + if crate::ui::on_tv() { 82.0 } else { 96.0 };
    // Plain black under the art and a gradient only where it fades: a gradient costs more per pixel. They overlap by a
    // point so no line shows between them.
    el().key("hero-wash").pin(Some(0.0), Some(0.0), Some(0.0), None).h(total)
        .child(el().pin(Some(0.0), Some(0.0), Some(0.0), None).h(height).fill(wash))
        .child(el().pin(Some(0.0), Some(height - 1.0), Some(0.0), Some(0.0)).gradient(wash, wash.alpha(0.0)))
}

// ---- carousel --------------------------------------------------------------------------------------------------

// One thread_local for all four carousel maps: on Android, Rust std has no native TLS and
// allocates one pthread key per thread_local! variable, and bionic caps a process at 128 keys
// (exhaustion aborts with "out of TLS keys"). Fields keep their own RefCells, so borrow
// scopes are exactly as before.
struct CarouselState {
    /// Each carousel's last scroll position (offset, furthest offset, viewport width), for its arrows.
    at: RefCell<HashMap<String, [f32; 3]>>,
    /// Rotating-rail measurements: measured slot widths per carousel key, by child index.
    /// In rotating mode every slot is the constant padded width (see ui.rs `media_card`),
    /// so these widths are stored and summed exactly as measured.
    rail_widths: RefCell<HashMap<String, Vec<f32>>>,
    /// Last glide target issued per rotating carousel (active index, scroll offset), to dedupe.
    rail_target: RefCell<HashMap<String, (usize, f32)>>,
    /// Rotating-rail trailing spacer widths per carousel key, driven live from the strip's
    /// measured viewport (see `rail_spacer_live`); persisted across rebuilds like `at`.
    rail_spacer: RefCell<HashMap<String, Live<f32>>>,
    /// The cards each long shelf draws, as `lo..hi` (see `shelf_window`).
    windows: RefCell<HashMap<String, (usize, usize)>>,
    /// The rows that go round, by key (see `carousel_round`).
    rounds: RefCell<HashMap<String, Round>>,
    /// The width of the strips, for a shelf that has not been laid out yet: they all span the page.
    strip_w: Cell<f32>,
}

impl CarouselState {
    fn new() -> Self {
        CarouselState {
            at: RefCell::new(HashMap::new()),
            rail_widths: RefCell::new(HashMap::new()),
            rail_target: RefCell::new(HashMap::new()),
            rail_spacer: RefCell::new(HashMap::new()),
            windows: RefCell::new(HashMap::new()),
            rounds: RefCell::new(HashMap::new()),
            strip_w: Cell::new(0.0),
        }
    }
}

#[cfg(not(all(target_arch = "wasm32", feature = "demo")))]
thread_local! { static CAROUSEL: CarouselState = CarouselState::new(); }
#[cfg(not(all(target_arch = "wasm32", feature = "demo")))]
fn carousels<R>(f: impl FnOnce(&CarouselState) -> R) -> R { CAROUSEL.with(f) }

/// One for each of the website's scenes (demo.rs): they have the same shelves, at different places and widths.
#[cfg(all(target_arch = "wasm32", feature = "demo"))]
fn carousels<R>(f: impl FnOnce(&CarouselState) -> R) -> R {
    thread_local! { static EACH: RefCell<HashMap<Option<usize>, &'static CarouselState>> = RefCell::new(HashMap::new()); }
    let one = EACH.with(|e| *e.borrow_mut().entry(crate::demo::scene()).or_insert_with(|| Box::leak(Box::new(CarouselState::new()))));
    f(one)
}

fn at(key: &str) -> [f32; 3] { carousels(|s| { let a = &s.at;  a.borrow().get(key).copied().unwrap_or([0.0, f32::MAX, 0.0]) }) }

/// Record a strip's scroll report ([offset, max, viewport]) by borrowed key. Scroll
/// reports fire per frame while a reveal/rail glide runs — under a held D-pad repeat
/// that is every frame of the retargeted glide — so the steady-state lookup must not
/// clone the key String per report; the clone happens only on a shelf's first report.
fn note_scroll_offset(key: &str, pos: [f32; 3]) {
    carousels(|s| {
        let mut a = s.at.borrow_mut();
        match a.get_mut(key) {
            Some(slot) => *slot = pos,
            None => { a.insert(key.to_string(), pos); }
        }
    });
}

/// On a computer the wheel only ever scrolls the page: a row is dragged, or moved with its arrows or the arrow keys.
pub(crate) fn wheel_turns_rows() -> bool { !crate::ui::desktop_layout() }

/// A sideways row of cards. Off a computer the mouse wheel scrolls it while the pointer is over it (at either end the wheel goes
/// on to the page), trackpads swipe it, a held mouse/pen drag pans it (Rune cancels the pressed card past click
/// slop, so a plain click still opens the card and a drag never does), touch swipes it, and round arrows at its
/// ends, shown on hover where there is more that way, glide it about a screen of cards.
pub fn carousel(s: &State, key: String, children: Vec<El>) -> El { carousel_at(s, key, page_start() + content_inset(), children) }

/// A carousel whose cards also carry their focus keys, enabling the optional TV rotating mode
/// (the focused card stays at a fixed start slot while the rail glides underneath it).
pub fn carousel_keys(s: &State, key: String, keys: Vec<String>, children: Vec<El>) -> El {
    carousel_at_keys(s, key, page_start() + content_inset(), keys, children)
}

pub fn carousel_at_keys(s: &State, key: String, inset: f32, keys: Vec<String>, children: Vec<El>) -> El {
    if crate::ui::rotation_carousels_on(s) && keys.len() == children.len() && keys.len() > 1 {
        return rotating_carousel(s, key, inset, keys, children);
    }
    // TV keyboard only: clamp Left/Right at this shelf's edges (see carousel_at_impl). A single
    // card clamps at both edges, which is the ordinary end-of-shelf behaviour.
    if crate::ui::on_tv() && keys.len() == children.len() && !keys.is_empty() {
        return carousel_at_impl(s, key, inset, children, Some(carousel_edges(&keys)), |strip| strip);
    }
    carousel_at(s, key, inset, children)
}

/// The layout spring non-rotating card wrappers in ui.rs spring their growth padding on
/// (`Spring::new(0.08, 0.0)` there); strips carrying focus keys inherit the same spring so a
/// focus move's translation push and the cards' layout growth run on one curve, not two. A
/// one-card rail glide on this spring settles inside the ~80ms fresh-tap pacing; rotating
/// slots themselves are constant-width, so the glide is the only motion there. This spring
/// governs layout inheritance only — Rune's focus-reveal glides use their own springs (the
/// vertical reveal on its 0.32s GLIDE token, the horizontal strip reveal as an instant jump),
/// so it cannot make a reveal lag or catch up.
const CAROUSEL_MOTION: Spring = Spring::new(0.08, 0.0);

/// Rotating-rail glide spring once a held D-pad repeat is sustained: the repeat ramp in
/// `State::tv_arrow_gate` (lib.rs) eases accepted steps 0.16s -> 0.06s, and at the 0.06s end
/// a 0.08s spring is still ~5% short of each step when the next target lands, so the rail
/// trails the focused card by ~0.4 card widths in steady state. This spring (99.5% settled
/// in 60ms, steady-state trail ~0.27 widths) keeps the fixed slot under the focus. It is
/// engaged only from [`RAIL_REPEAT_STEPS`] accepted repeats on — by then the ramp is at
/// <= 0.08s steps — so single taps and the first repeats keep the gentler
/// [`CAROUSEL_MOTION`] glide. Rune retargets glides velocity-preserving and drops the
/// spring entirely under reduced motion (the glide lands instantly), so this respects
/// Reduce Motion with no app-side branch; geometry is untouched (duration only).
const RAIL_GLIDE_SUSTAINED: Spring = Spring::new(0.05, 0.0);

/// Accepted held repeats (per `State::tv_repeat_steps`, reset on every fresh tap) from
/// which the rail glide switches to [`RAIL_GLIDE_SUSTAINED`].
const RAIL_REPEAT_STEPS: u32 = 4;

/// The spring a rail glide issued now should run on: sustained-repeat spring while a held
/// key is driving, the tap spring otherwise (including layout corrections after release,
/// when the last repeat count still stands — harmless: the glide dedupe in `glide_to_slot`
/// only re-issues on a changed target, and a correction glide may as well land fast).
fn rail_glide_spring(s: &State) -> Spring {
    if s.tv_repeat_steps >= RAIL_REPEAT_STEPS { RAIL_GLIDE_SUSTAINED } else { CAROUSEL_MOTION }
}

/// The first and last focus stops of a non-rotating shelf. Continue cards carry `-poster` in
/// `keys` and a second `-episode` stop the keys list does not name: the left edge clamps at the
/// first card's poster stop, the right edge at the last card's episode stop. Other cards are
/// single stops, so both edges are plain keys.
fn carousel_edges(keys: &[String]) -> (String, String) {
    let first = keys[0].clone();
    let last = &keys[keys.len() - 1];
    let right = last.strip_suffix("-poster").map_or_else(|| last.clone(), |stem| format!("{stem}-episode"));
    (first, right)
}

/// Cards above this count make a shelf worth mounting lazily: at or below it every card mounts.
pub(crate) const VIRTUAL_SHELF_MIN: usize = 12;

/// Pure core of [`shelf_virtual_eligible`].
fn shelf_virtual_eligible_for(still_slots: bool, rotating: bool, count: usize) -> bool {
    still_slots && !rotating && count > VIRTUAL_SHELF_MIN
}

/// Whether a shelf of `count` cards mounts only the ones near the screen: TV and phones, whose card
/// slots never change width (`ui::still_slots`; a desktop slot widens on focus, which breaks the uniform
/// pitch), never while the rotating rail is on (it needs every slot measured), and only past
/// [`VIRTUAL_SHELF_MIN`].
pub(crate) fn shelf_virtual_eligible(s: &State, count: usize) -> bool {
    shelf_virtual_eligible_for(crate::ui::still_slots(), crate::ui::rotation_carousels_on(s), count)
}

/// The cards of a long shelf worth drawing: the ones on screen and at least half a screenful either side. It
/// moves in half screenfuls, so it changes a couple of times a screen, not once a card. `step` is the slot pitch.
fn shelf_window(offset: f32, viewport: f32, step: f32) -> (usize, usize) {
    let per = (viewport / step.max(1.0)).ceil().max(1.0) as usize;
    let half = per.div_ceil(2);
    let at = (offset.max(0.0) / step.max(1.0)) as usize / half;
    (at.saturating_sub(1) * half, (at + 2) * half + per)
}

/// Whether card `n` of the long shelf `carousel` is drawn. True for a shelf that draws every card.
pub(crate) fn shelf_draws(carousel: &str, n: usize) -> bool {
    carousels(|s| s.windows.borrow().get(carousel).is_none_or(|&(lo, hi)| (lo..hi).contains(&n)))
}

/// Gap between cards in a rotating rail (the strip builder uses the same value).
const RAIL_GAP: f32 = 14.0;

/// The rail gap in native points: the TV card-gap token (12pt) on TV, 14pt elsewhere.
fn rail_gap() -> f32 { if crate::ui::on_tv() { tv_metrics::CARD_GAP } else { RAIL_GAP } }

/// ui.rs `card_grow`, replicated for the shelf end padding / reveal inset below (ui.rs keeps
/// it private; if it becomes pub(crate), drop this copy and call it). The clamp matches
/// ui.rs exactly (1.15 = the selector maximum), so the two cannot drift.
fn rail_grow(s: &State) -> f32 {
    (1.0 + s.prefs.card_grow_percent(crate::ui::on_tv()) as f32 / 100.0).clamp(1.0, 1.15)
}

/// Trailing slack past the measured viewport for a rotating rail's end spacer.
const RAIL_SPACER_SLACK: f32 = 64.0;

/// Spacer width that lets even the last card reach the fixed slot: one full measured
/// viewport plus slack. `None` until a real, finite viewport is known — never a guess,
/// so a first mount cannot strand wheel/touch in a blank tail (the old 4096pt fallback
/// stayed until an unrelated rebuild redrew the spacer).
fn rail_spacer_width(viewport: f32) -> Option<f32> {
    (viewport.is_finite() && viewport > 0.0).then_some(viewport + RAIL_SPACER_SLACK)
}

/// The persistent live spacer width for carousel `key`, seeded from the last measured
/// viewport in `AT` (0 on a truly first mount, corrected by the strip's first layout/
/// scroll report in that same first frame — the fail-safe direction, no dead tail).
fn rail_spacer_live(key: &str) -> Live<f32> {
    carousels(|s| { let m = &s.rail_spacer;
        m.borrow_mut()
            .entry(key.to_string())
            .or_insert_with(|| Live::new(rail_spacer_width(at(key)[2]).unwrap_or(0.0)))
            .clone()
    })
}

/// Point `spacer` at the measured `viewport` width from a live (non-rebuilding) report.
/// The half-point deadband stops the scroll-offset and layout writers ping-ponging
/// sub-point readings of one width back and forth.
fn update_rail_spacer(spacer: &Live<f32>, viewport: f32) {
    if let Some(width) = rail_spacer_width(viewport) {
        if (width - spacer.get()).abs() > 0.5 {
            spacer.set(width);
        }
    }
}

/// Widest card any shelf built here can carry: Continue watching clamps at 360pt
/// (`watch_width` in ui.rs; 306pt at the native TV token), wide discovery cards are
/// 310pt (264pt on TV), live group cards 330pt. Children are opaque `El`s whose widths
/// cannot be read back at build time, so the end reserve below uses this documented max.
const SHELF_MAX_CARD_WIDTH: f32 = 360.0;

/// Strip right padding that keeps the last card's growth paint inside the viewport at
/// scroll end: the plain 16pt end margin plus the widest card's full growth overhang
/// (`width * extra`). That is the amount a dynamically padded slot (off-TV focus, and
/// rotating slots everywhere) extends its right paint edge past the ungrown card; TV
/// non-rotating slots are paint-only now, so their overhang is only half of it and this
/// reserve simply stays generous there.
fn shelf_end_padding_for_extra(extra: f32) -> f32 {
    16.0 + SHELF_MAX_CARD_WIDTH * extra.max(0.0)
}

/// `shelf_end_padding_for_extra` at the current card-growth setting, via the same
/// `card_grow` replication ui.rs uses (`extra = card_grow(s) - 1`, so the two cannot drift).
fn shelf_end_padding(s: &State) -> f32 {
    if crate::ui::on_tv() {
        // Native TV: 14pt end margin plus the widest TV card's (306pt) growth overhang.
        tv_metrics::PAGE_CONTENT_INSET + tv_metrics::CONTINUE_MAX_W * (rail_grow(s) - 1.0).max(0.0)
    } else {
        shelf_end_padding_for_extra((rail_grow(s) - 1.0).max(0.0))
    }
}

/// Reveal inset for a strip: at least the old flat floor (19pt TV / 22pt off TV), at least
/// the widest card's half-growth overhang at the current setting (27pt at the 15% maximum),
/// and at least the strip's own resting left inset (`page_start() + content_inset()`), so a
/// focused card auto-scrolled to a strip edge is never clipped by the viewport — and never
/// lands where the resting first card does not sit either: inside the TV safe inset
/// (resting inset 42pt = PAGE_INSET 28 + content 14, exactly `PAGE_RIGHT` mirrored) or,
/// on desktop, underneath the pinned sidebar (which ends at `page_start()`; the strip
/// viewport spans the full window width, so a 22pt margin revealed the focused card
/// behind the sidebar glass whenever the shelf was scrolled). The margin is Rune's single
/// `ScrollEdges.margin`, applied to both edges: on desktop the right reveal therefore
/// also stops `page_start()` + inset short of the right edge — generous on the right,
/// but the safe direction (every revealed card fully visible), and unchanged on phone
/// (`page_start()` is 0 there, so the growth floor still governs).
fn shelf_scroll_margin(s: &State) -> f32 {
    let growth = if crate::ui::on_tv() {
        tv_metrics::CONTINUE_MAX_W * (rail_grow(s) - 1.0).max(0.0) * 0.5
    } else {
        SHELF_MAX_CARD_WIDTH * (rail_grow(s) - 1.0).max(0.0) * 0.5
    };
    let floor: f32 = if crate::ui::on_tv() { 19.0 } else { 22.0 };
    floor.max(growth).max(page_start() + content_inset())
}

/// Scroll offset that puts card `idx`'s slot at the fixed start slot: the sum of preceding
/// measured slot widths plus gaps (the strip's left inset sits inside the scroll content, so
/// it cancels). Rotating slots are constant padded widths, stored as measured, so this sum
/// is exact. `None` until every preceding width has been measured.
fn rail_target(key: &str, idx: usize) -> Option<f32> {
    if idx == 0 { return Some(0.0); }
    carousels(|s| { let w = &s.rail_widths;
        let widths = w.borrow();
        let Some(widths) = widths.get(key) else { return None; };
        if widths.len() < idx { return None; }
        let mut sum = 0.0f32;
        for j in 0..idx {
            if widths[j] <= 0.0 { return None; }
            sum += widths[j] + rail_gap();
        }
        Some(sum)
    })
}

/// Glide the rail so card `idx` sits at the fixed slot, on `spring` (see `rail_glide_spring`
/// for the tap/sustained-repeat choice; Rune retargets a running glide velocity-preserving,
/// so a repeat landing mid-glide continues the same motion rather than restarting it).
/// Deduped against the last issued target: rotation landings, external entries and layout
/// corrections all funnel here and must not double-scroll or fight. The dedupe entry is
/// invalidated by user-driven scroll (see the strip's on_scroll_offset), so a wheel/dragged
/// rail re-issues instead of trusting a stale target. Returns true when a glide was issued.
fn glide_to_slot(tx: &mut Tx, key: &str, idx: usize, spring: Spring) -> bool {
    let Some(target) = rail_target(key, idx) else { return false; };
    let issued = carousels(|s| { let t = &s.rail_target;  t.borrow().get(key).copied() });
    match issued {
        Some((issued_idx, issued_target)) if issued_idx == idx && (issued_target - target).abs() <= 0.5 => return false,
        None if (at(key)[0] - target).abs() <= 0.5 => {
            carousels(|s| { let t = &s.rail_target; t.borrow_mut().insert(key.to_string(), (idx, target)); });
            return false;
        }
        _ => {}
    }
    tx.scroll_to_glide(key.to_string(), target, 0.0, ScrollGlide::new().spring(spring));
    carousels(|s| { let t = &s.rail_target; t.borrow_mut().insert(key.to_string(), (idx, target)); });
    true
}

/// Fixed-focus-slot rail: children render once in natural order at natural spacing (never
/// reordered), and Left/Right steps the active index while the strip glides underneath so the
/// active card's slot stays at the fixed start slot. Focus-within adopts pointer/act focus to
/// the landed card, but keyboard entry from outside redirects back to the remembered active
/// card (see the callback below) instead of adopting the geometric landing card.
fn rotating_carousel(s: &State, key: String, inset: f32, keys: Vec<String>, children: Vec<El>) -> El {
    let n = keys.len();
    // Drop measurements past the current card count (items removed since a previous mount);
    // prefix widths stay so the first layout pass can target immediately. A dedupe entry for
    // an index that no longer exists is stale and goes too. (Entries for live indices are
    // kept across rebuilds: user scroll invalidates them, target mismatch re-issues.)
    carousels(|s| { let w = &s.rail_widths; if let Some(widths) = w.borrow_mut().get_mut(&key) { widths.truncate(n); } });
    carousels(|s| { let t = &s.rail_target;
        let mut t = t.borrow_mut();
        if t.get(&key).is_some_and(|(idx, _)| *idx >= n) { t.remove(&key); }
    });
    // One Rc share for every card's focus-within callback: cloning the whole key list per
    // card was O(cards²) string clones per shelf rebuild (20 cards = 400 Strings).
    let keys = std::rc::Rc::new(keys);
    let mut ordered: Vec<El> = Vec::with_capacity(n + 1);
    for (idx, child) in children.into_iter().enumerate() {
        let cb_key = key.clone();
        let cb_keys = keys.clone();
        let layout_key = key.clone();
        let layout_n = n;
        ordered.push(child
            .chain_on_focus_within_change(move |s: &mut State, within, tx| {
                if within && crate::ui::rotation_carousels_on(s) {
                    // A missing entry (fresh page: route select clears the map) means the
                    // shelf's initial fixed-slot card, index 0.
                    let active = s.carousel_active.get(&cb_key).copied().filter(|&a| a < cb_keys.len()).unwrap_or(0);
                    // Keyboard/remote entry from outside (topbar, heading, non-card chrome):
                    // Down lands geometrically on whatever card sits under the origin x, and
                    // adopting it would jump/advance the rail (e.g. ~6 cards from the navbar
                    // on a fresh page, or one step per Up/Down cycle once shifted). Redirect
                    // to the remembered active card (index 0 when absent) without touching
                    // the rail. Left/Right stepping already set active == idx; heading
                    // row_entry focuses the remembered active key directly; pointer focus
                    // is not focus-visible and adopts the clicked card below.
                    if tx.focus_visible() && !cb_keys.is_empty() && active != idx
                        && active < cb_keys.len() {
                        tx.focus_when_shown(cb_keys[active].clone(), true);
                        return;
                    }
                    if active != idx {
                        s.carousel_active.insert(cb_key.clone(), idx);
                    }
                    glide_to_slot(tx, &cb_key, idx, rail_glide_spring(s));
                }
            })
            .chain_on_layout_tx(move |s: &mut State, rect: [f32; 4], tx: &mut Tx| {
                if rect[2] <= 0.0 || !rect[2].is_finite() { tx.live_only(); return; }
                // Layout reports the target rect (not spring progress). Rotating slots are
                // constant padded widths (ui.rs reserves `width * card_grow` for every card,
                // focus or not), so the measured rect is the slot width to store and sum in
                // `rail_target` exactly as-is — no un-padding for the grow-active card.
                carousels(|s| { let w = &s.rail_widths;
                    let mut map = w.borrow_mut();
                    // Layout reports fire per card per glide frame: look up by borrowed
                    // key first so the steady state allocates no key String per report
                    // (the `entry(clone)` this replaces did); clone only on first sight.
                    if map.get(layout_key.as_str()).is_none() {
                        map.insert(layout_key.clone(), Vec::new());
                    }
                    let widths = map.get_mut(layout_key.as_str()).expect("just inserted");
                    if widths.len() <= idx { widths.resize(idx + 1, 0.0); }
                    widths[idx] = rect[2];
                });
                // A settled width change (window resize, card count or growth setting) can
                // shift the active card's target, so recompute for the active index on every
                // report; focus/hover alone no longer change any width, and glide_to_slot
                // dedupes against the issued target (and live offset when nothing was
                // issued), so in-flight glides are not re-issued and per-frame scroll
                // reports stay live-only with no rebuild.
                let issued = crate::ui::rotation_carousels_on(s) && {
                    let active = s.carousel_active.get(&layout_key).copied()
                        .filter(|&a| a < layout_n).unwrap_or(0);
                    glide_to_slot(tx, &layout_key, active, rail_glide_spring(s))
                };
                if !issued { tx.live_only(); }
            }));
    }
    // Trailing room so even the last card can reach the fixed slot (the scroll maximum would
    // otherwise stop it short by up to a viewport). The width is a live value driven by the
    // strip's measured viewport (below), not a number captured at build time: on a first
    // mount `AT` holds no viewport yet, so the old fixed fallback stayed 4096pt until some
    // later state change rebuilt the view, and wheel/touch could scroll into the blank tail.
    // A live width patches layout in place — no rebuild, so no rebuild loop — and the first
    // layout/scroll report of the mounting frame already carries the real viewport.
    // `scroll_mouse_drag(true)`: Rune drag-to-scroll is touch-only by default, so without this a
    // held mouse button on the rail pressed cards but never panned (wheel/trackpad still worked).
    let spacer = rail_spacer_live(&key);
    ordered.push(el().key(format!("{key}-rail-end")).live_width(&spacer).h(1.0));
    let spacer_layout = spacer.clone();
    let spacer_scroll = spacer.clone();
    let strip_key = key.clone();
    let keys_cb = keys;
    let watch_key = key.clone();
    let mut strip = row().key(key.clone()).w_full().scroll_x().scroll_x_wheel(wheel_turns_rows()).scroll_mouse_drag(true).gap(rail_gap()).pl(inset).pr(shelf_end_padding(s)).py(2.0)
        .scroll_margin(shelf_scroll_margin(s))
        .motion(CAROUSEL_MOTION)
        .children(ordered)
        // The strip's own laid-out width is its scroll viewport width. This fires on moves
        // too (every frame of a page scroll), so it must never rebuild the view: it only
        // patches the trailing spacer's live width and says live_only, like the per-card
        // layout reports above. First report lands in the mounting frame, before any input.
        .on_layout_tx(move |_: &mut State, rect: [f32; 4], tx: &mut Tx| {
            update_rail_spacer(&spacer_layout, rect[2]);
            tx.live_only();
        })
        .on_scroll_offset(move |p: ScrollPos| {
            update_rail_spacer(&spacer_scroll, p.viewport[0]);
            note_scroll_offset(&watch_key, [p.offset[0], p.max[0], p.viewport[0]]);
            // Wheel/drag/fling moved the rail off its glide target: forget the dedupe entry
            // so the next glide_to_slot re-issues to the true slot offset. Programmatic
            // reports are our own glides/reveals and leave the entry intact. A None report
            // (initial layout/remount) sitting far from the issued target means the offset
            // was reset under a surviving entry (e.g. Back onto a remounted strip): forget
            // it too; mid-glide this at worst re-issues the same target once.
            match p.source {
                ScrollSource::Direct | ScrollSource::Momentum => {
                    carousels(|s| { let t = &s.rail_target; t.borrow_mut().remove(&watch_key); });
                }
                ScrollSource::None => {
                    let stale = carousels(|s| { let t = &s.rail_target;
                        t.borrow().get(&watch_key).is_some_and(|(_, target)| (p.offset[0] - *target).abs() > 0.5)
                    });
                    if stale { carousels(|s| { let t = &s.rail_target; t.borrow_mut().remove(&watch_key); }); }
                }
                _ => {}
            }
        })
        // Ancestor dispatch reaches this handler from any focused card (Rune walks focused ->
        // ancestors innermost-first before directional focus), so no per-card handler is needed:
        // it only takes Left/Right while focus is on one of this carousel's keys.
        .on_key(move |s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
            if !crate::ui::rotation_carousels_on(s) || ev.mods.ctrl || ev.mods.cmd || ev.mods.alt || ev.mods.shift || ev.mods.logo { return false; }
            let dir = match ev.key { rune::Key::Right => 1isize, rune::Key::Left => -1, _ => return false };
            let Some(focused) = tx.focused().map(|f| f.to_owned()) else { return false; };
            let Some(cur) = keys_cb.iter().position(|k| k == &focused) else { return false; };
            let n = keys_cb.len();
            if n <= 1 { return false; }
            // No tv_arrow_gate here: lib.rs registers its TV arrow block as App::on_key_capture,
            // which runs before element on_key handlers, so throttle/hold-cancel/tick are
            // already applied (and re-gating would throttle every accepted repeat).
            // Landing focus syncs carousel_active to the focused card (the focus-within handler
            // on each card above), so active == cur in steady state. If a repeat arrives before the previous
            // focus_when_shown has landed, active is already one step ahead of the still-focused
            // card; step from active so held arrows accumulate instead of re-stepping stale.
            let base = match s.carousel_active.get(&strip_key).copied().filter(|&a| a < n) {
                Some(a) if a != cur && ((a + 1) % n == cur || a == (cur + 1) % n) => a,
                _ => cur,
            };
            // No wrapping: at either end the arrow is consumed and focus stays put.
            let next = (base as isize + dir).clamp(0, n as isize - 1) as usize;
            s.carousel_active.insert(strip_key.clone(), next);
            s.skip_row_memory_once = Some(keys_cb[next].clone());
            glide_to_slot(tx, &strip_key, next, rail_glide_spring(s));
            tx.focus_when_shown(keys_cb[next].clone(), true);
            tx.wake_after(std::time::Duration::from_millis(16));
            true
        });
    strip = strip.directional_focus();
    el().key(format!("{key}-carousel")).w_full().child(strip)
}

/// A carousel whose first card starts `inset` from the window's left edge.
pub fn carousel_at(s: &State, key: String, inset: f32, children: Vec<El>) -> El {
    carousel_at_impl(s, key, inset, children, None, |strip| strip)
}

/// `carousel_at` with TV edge clamping when `edges` is set (the `carousel_at_keys` path): the
/// strip consumes Left on the first edge stop and Right on the last, so an arrow at the end of
/// a shelf stays put instead of falling through directional focus to a vertically offset card
/// in another row. Up/Down and every non-edge key decline and fall through normally; wheel,
/// touch and the hover arrows are untouched. Ancestor dispatch delivers the key here from the
/// focused card before directional focus runs (Rune `element_key` ahead of `focus_key`).
fn carousel_at_impl(s: &State, key: String, inset: f32, children: Vec<El>, edges: Option<(String, String)>, dress: impl FnOnce(El) -> El) -> El {
    let watch = key.clone();
    // `scroll_mouse_drag(true)`: Rune drag-to-scroll is touch-only by default, so without this a
    // held mouse button on the strip pressed cards but never panned (wheel/trackpad still worked).
    // Right padding reserves the widest card's growth overhang (see shelf_end_padding):
    // at scroll end a focused/hovered last card's grown paint extends width*extra past
    // its ungrown right edge, which the old flat 16pt clipped (up to ~54pt at 15%).
    let mut strip = row().key(key.clone()).w_full().scroll_x().scroll_x_wheel(wheel_turns_rows()).scroll_mouse_drag(true).gap(rail_gap()).pl(inset).pr(shelf_end_padding(s)).py(2.0)
        .children(children)
        // Leave enough reveal inset that a focused card's growth margin (see
        // shelf_scroll_margin: the widest card's half-growth, 27pt at 15%) is never
        // clipped by the horizontal strip's viewport when focus auto-scrolls it to an edge.
        .scroll_margin(shelf_scroll_margin(s))
        .on_scroll_offset(move |p: ScrollPos| note_scroll_offset(&watch, [p.offset[0], p.max[0], p.viewport[0]]));
    if let Some((first, last)) = &edges {
        let (first, last) = (first.clone(), last.clone());
        strip = strip.motion(CAROUSEL_MOTION).on_key(move |_: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.mods.ctrl || ev.mods.cmd || ev.mods.alt || ev.mods.shift || ev.mods.logo { return false; }
            let Some(f) = tx.focused() else { return false; };
            (matches!(ev.key, rune::Key::Left) && f == first.as_str())
                || (matches!(ev.key, rune::Key::Right) && f == last.as_str())
        });
    }
    // TV only: scope the strip itself so Left/Right travel within this shelf first (the arrows sit
    // outside the strip as overlays on `wrap`, so their hover/key behaviour is unchanged).
    if crate::ui::on_tv() { strip = strip.directional_focus(); }
    let strip = dress(strip);
    let hovered = key.clone();
    let mut wrap = el().key(format!("{key}-carousel")).w_full().child(strip)
        .on_hover_change(move |s: &mut State, on: bool, tx: &mut Tx| {
            // The hover arrows are for a mouse; on a phone a touch would only rebuild the page.
            if crate::ui::phone_layout() { tx.live_only(); return; }
            if on { s.hover_row = Some(hovered.clone()); } else if s.hover_row.as_deref() == Some(&hovered) { s.hover_row = None; }
        });
    if s.hover_row.as_deref() == Some(key.as_str()) {
        let [offset, max, _] = at(&key);
        if offset > 1.0 { wrap = wrap.child(arrow(&key, -1.0)); }
        if offset < max - 1.0 { wrap = wrap.child(arrow(&key, 1.0)); }
    }
    wrap
}

/// `carousel_at_keys` for shelves whose cards are built by index: `build(s, n)` makes card `n`.
///
/// A long shelf (`shelf_virtual_eligible`) builds only the cards near the screen (`shelf_window`). Every other
/// slot is an empty box of the slot's width `est_w`, holding the card's key so a reveal can still scroll to it.
/// Not a Rune virtual list: a page row that contains one cannot be mounted by itself while the page scrolls,
/// so Rune rebuilds the whole page for each shelf that comes up.
pub fn carousel_keys_virtual(s: &State, key: String, inset: f32, keys: Vec<String>, est_w: f32, build: impl Fn(&State, usize) -> El + 'static) -> El {
    if !shelf_virtual_eligible(s, keys.len()) {
        carousels(|s| s.windows.borrow_mut().remove(&key));
        let children: Vec<El> = (0..keys.len()).map(|n| build(s, n)).collect();
        return carousel_at_keys(s, key, inset, keys, children);
    }
    let step = est_w.max(1.0) + rail_gap();
    let (lo, hi) = carousels(|s| {
        let width = match s.strip_w.get() { w if w > 0.0 => w, _ if crate::ui::on_tv() => 960.0, _ => 411.0 };
        *s.windows.borrow_mut().entry(key.clone()).or_insert_with(|| shelf_window(0.0, width, step))
    });
    let children: Vec<El> = keys.iter().enumerate().map(|(n, k)| {
        if (lo..hi).contains(&n) { build(s, n) } else { el().key(format!("{k}-far")).w(est_w).child(el().key(k.clone()).w(est_w).h(1.0)) }
    }).collect();
    let watch = key.clone();
    carousel_at_impl(s, key, inset, children, Some(carousel_edges(&keys)), move |strip| strip.on_scroll_offset_state(move |s: &mut State, p: ScrollPos, tx: &mut Tx| {
        let window = shelf_window(p.offset[0], p.viewport[0], step);
        let moved = p.viewport[0] > 0.0 && carousels(|s| {
            s.strip_w.set(p.viewport[0]);
            s.windows.borrow_mut().insert(watch.clone(), window) != Some(window)
        });
        if !moved { tx.live_only(); }
    }))
}

/// A row that goes round: its `n` cards come again and again, `turns` times on either side of the first ones.
#[derive(Clone, Copy, PartialEq)]
struct Round {
    n: usize, step: f32, turns: usize, lo: usize, hi: usize,
    /// How far along it is. `waiting`: it is still to be put there, and what the strip says till then is not about this row
    /// (nothing, as it is first laid out, or a place among cards of another size).
    place: f32, waiting: bool,
}

impl Round {
    fn new(n: usize, step: f32) -> Round { Round { n, step, turns: (400 / n.max(1)).clamp(3, 40), lo: 0, hi: 0, place: 0.0, waiting: true } }
    fn slots(&self) -> usize { self.n * (2 * self.turns + 1) }
    fn first(&self) -> usize { self.n * self.turns }
    fn near(mut self, offset: f32, viewport: f32) -> Round {
        let (lo, hi) = shelf_window(offset, viewport, self.step);
        (self.lo, self.hi, self.place) = (lo.min(self.slots()), hi.min(self.slots()), offset);
        self
    }
    /// The same place in this row as `old` was at, back in the middle turn.
    fn again(&self, old: &Round) -> f32 { (self.first() as f32 + (old.place / old.step).rem_euclid(old.n as f32) % self.n as f32) * self.step }
}

/// Whether a row of `n` posters goes round: on a computer, when they don't all fit beside the sidebar.
pub(crate) fn shelf_goes_round(s: &State, n: usize, card_w: f32, page_w: f32) -> bool {
    crate::ui::desktop_layout() && !crate::ui::rotation_carousels_on(s) && n > 3 && n as f32 * (card_w + rail_gap()) > page_w - page_start()
}

/// A row of posters, which goes round where `shelf_goes_round`: after the last comes the first, and the last is just before
/// the first, under the sidebar. For rows whose order says nothing much; one with a real start and end (Continue watching,
/// episodes, the cast, a film's series, channels) uses the others. `build` gets the card's place and its key: the first
/// turn has the keys given, and every other turn its own.
pub fn carousel_round(s: &State, key: String, inset: f32, keys: Vec<String>, card_w: f32, page_w: f32, build: impl Fn(&State, usize, String) -> El + 'static) -> El {
    if !shelf_goes_round(s, keys.len(), card_w, page_w) {
        carousels(|s| s.rounds.borrow_mut().remove(&key));
        let own = keys.clone();
        return carousel_keys_virtual(s, key, inset, keys, card_w, move |s, n| build(s, n, own[n].clone()));
    }
    let fresh = Round::new(keys.len(), card_w + rail_gap());
    let round = carousels(|s| {
        let mut rounds = s.rounds.borrow_mut();
        match rounds.get(&key) {
            Some(r) if r.n == fresh.n && r.step == fresh.step => *r,
            old => {
                let round = fresh.near(old.map_or(fresh.first() as f32 * fresh.step, |old| fresh.again(old)), page_w);
                rounds.insert(key.clone(), round);
                round
            }
        }
    });
    let space = |name: &str, slots: usize| (slots > 0).then(|| el().key(format!("{key}-{name}")).w(slots as f32 * round.step - rail_gap()).h(1.0));
    let mut cards: Vec<El> = space("before", round.lo).into_iter().collect();
    cards.extend((round.lo..round.hi).map(|slot| {
        let (n, turn) = (slot % round.n, slot / round.n);
        build(s, n, if turn == round.turns { keys[n].clone() } else { format!("{}~{turn}", keys[n]) })
    }));
    cards.extend(space("after", round.slots() - round.hi));
    let (watch, mounted, left) = (key.clone(), key.clone(), key.clone());
    // It is put at its place as it is mounted, and again whenever it is another row than it was: other cards, or of another size.
    let begin = el().key(format!("{key}-round-{}-{}", round.n, round.step)).size(0.0, 0.0)
        .on_mount(move |_: &mut State, tx: &mut Tx| {
            let to = carousels(|s| s.rounds.borrow_mut().get_mut(&mounted).map(|r| {
                *r = Round { waiting: true, ..r.near(r.again(r), page_w) };
                r.place
            }));
            if let Some(to) = to { tx.scroll_to_instant(mounted.clone(), to, 0.0); }
        })
        .on_unmount(move |_: &mut State, tx: &mut Tx| { carousels(|s| if let Some(r) = s.rounds.borrow_mut().get_mut(&left) { r.waiting = true; }); tx.live_only(); });
    let strip = carousel_at_impl(s, key, inset, cards, None, move |strip| strip.on_scroll_offset_state(move |_: &mut State, p: ScrollPos, tx: &mut Tx| {
        let moved = p.viewport[0] > 0.0 && carousels(|s| {
            let mut rounds = s.rounds.borrow_mut();
            let Some(r) = rounds.get_mut(&watch) else { return false };
            if r.waiting && (p.offset[0] - r.place).abs() > 1.0 { return false; }
            let was = std::mem::replace(r, Round { waiting: false, ..r.near(p.offset[0], p.viewport[0]) });
            (was.lo, was.hi) != (r.lo, r.hi)
        });
        if !moved { tx.live_only(); }
    }));
    strip.child(begin.pin(Some(0.0), Some(0.0), None, None))
}

/// Moves a row by half of what shows, so what you were looking at stays in sight; one that goes round stops with a card
/// beside the sidebar.
pub(crate) fn slide_row(key: &str, way: f32, tx: &mut Tx) {
    let [offset, max, viewport] = at(key);
    let mut by = ((viewport - page_start()) * 0.5).max(240.0);
    let mut to = offset + way * by;
    if let Some(step) = carousels(|s| s.rounds.borrow().get(key).map(|r| r.step)) {
        by = (by / step).floor().max(1.0) * step;
        to = ((offset + way * by) / step).round() * step;
    }
    tx.scroll_to_glide(key.to_string(), to.clamp(0.0, max.min(1e7)), 0.0, ScrollGlide::new().spring(Spring::new(0.35, 0.0)));
}

fn arrow(key: &str, way: f32) -> El {
    let k = key.to_string();
    let (i, help) = if way < 0.0 { (&icons::CHEVRON_LEFT, "Back") } else { (&icons::CHEVRON_RIGHT, "More") };
    let button = glass_circle_in_page(i, help, if crate::ui::on_tv() { 37.0 } else { 44.0 }).key(format!("{key}-{}", if way < 0.0 { "prev" } else { "next" }))
        .on_press(move |_: &mut State, tx: &mut Tx| slide_row(&k, way, tx));
    // Over the row's ends, centred on the cards (the left one clear of the sidebar).
    let side = col().pin(if way < 0.0 { Some(page_start() + 4.0) } else { None }, Some(0.0), if way < 0.0 { None } else { Some(12.0) }, Some(0.0))
        .center().child(button);
    side
}

// ---- grid ------------------------------------------------------------------------------------------------------

pub const GRID_GAP: f32 = 14.0;

/// Fit the catalogue to the available page width using the same compact poster scale as its shelves.
/// Fill each row edge to edge while keeping cards readable in a narrow window.
pub fn grid_columns(w: f32) -> (usize, f32) {
    let usable = (w - page_start() - 32.0).max(1.0);
    // Phone (compact): three across (~118pt posters on a 412pt screen), as the Compose app's Fixed(3) phone grid.
    if compact() {
        let gap = 12.0;
        let cols = if usable >= 270.0 { 3.0 } else { 2.0 };
        let width = ((usable - (cols - 1.0) * gap) / cols - 0.5).floor().max(1.0);
        return (cols as usize, width);
    }
    // On TV the grid runs in native points at the token target width (128pt posters,
    // 12pt gaps; see `tv_metrics::grid_columns`). `usable` here already excludes the
    // page start and both content insets the caller budgets for.
    if crate::ui::on_tv() {
        let usable = (w - page_start() - 2.0 * content_inset()).max(1.0);
        return tv_metrics::grid_columns(usable);
    }
    let cols = ((usable + GRID_GAP) / (150.0 + GRID_GAP)).round().max(1.0);
    let width = ((usable - (cols - 1.0) * GRID_GAP) / cols - 0.5).floor().max(1.0);
    (cols as usize, width)
}

/// One row of a grid: `cards` side by side at `width`, from the page's left edge.
pub fn grid_row(cards: Vec<El>) -> El {
    row().w_full().gap(if crate::ui::on_tv() { tv_metrics::CARD_GAP } else if compact() { 12.0 } else { GRID_GAP }).pl(page_start() + content_inset()).pr(content_inset()).pb(if crate::ui::on_tv() { 7.0 } else { 8.0 }).children(cards)
}

/// Cards in fixed rows across the page (search, Library, "On your server").
pub fn grid(w: f32, count: usize, mut card: impl FnMut(usize, f32) -> El) -> El {
    let (n, width) = grid_columns(w);
    col().w_full().children((0..count.div_ceil(n)).map(|r| grid_row((r * n..((r + 1) * n).min(count)).map(|i| card(i, width)).collect())))
}

// ---- downloads popover -----------------------------------------------------------------------------------------

/// The reusable downloads popover: pending copies with progress and Retry/Cancel, anchored to the trigger
/// element keyed `anchor`. Any client surface can show it (the sidebar indicator, a phone nav button, …)
/// by mounting a trigger with that key, setting `downloads_open`, and calling this with its side, align
/// and width; the caller owns the trigger and the outside-click catch that closes it.
pub fn downloads_popover(s: &State, anchor: &str, side: rune::Side, align: rune::Align, width: f32) -> El {
    let count = |state: &str| s.downloads.iter().filter(|d| d.state == state).count();
    let (running, queued, failed, done) = (count("running"), count("queued"), count("failed"), count("done"));
    let speed: u64 = s.downloads.iter().filter(|d| d.state == "running").map(|d| d.speed).fold(0u64, u64::saturating_add);
    let mut summary_parts: Vec<String> = Vec::new();
    if running > 0 { summary_parts.push(format!("{running} downloading")); }
    if running > 0 && speed > 0 { summary_parts.push(speed_text(speed)); }
    if queued > 0 { summary_parts.push(format!("{queued} queued")); }
    if failed > 0 { summary_parts.push(format!("{failed} failed")); }
    if done > 0 { summary_parts.push(format!("{done} downloaded")); }
    let pending_count = s.downloads.iter().filter(|d| d.state != "done").count();
    let summary = if pending_count == 0 {
        // Resting subtitle: just the facts, with no empty-state copy to repeat in the body.
        if done > 0 {
            format!("{done} downloaded")
        } else {
            "No active downloads".to_string()
        }
    } else if summary_parts.is_empty() {
        format!("{pending_count} downloading")
    } else {
        summary_parts.join(" · ")
    };

    let priority = |state: &str| match state { "running" => 0, "queued" => 1, "failed" => 2, _ => 3 };
    let mut pending: Vec<&DownloadItem> = s.downloads.iter().filter(|d| d.state != "done").collect();
    pending.sort_by(|a, b| priority(&a.state).cmp(&priority(&b.state)).then(b.added.cmp(&a.added)));

    // Size tiers: TV gets the tall 10-foot controls; a phone (`compact`) gets the same
    // >=40pt touch targets (44pt actions/close, slightly larger labels) so the popover
    // works by thumb; desktop keeps the exact 28pt/12pt actions. The progress bar loses
    // a little width on TV so it clears the poster column inside the 420pt TV popover
    // with margin to spare (320pt at width 420 before).
    let tv = crate::ui::on_tv();
    let phone = compact() && !tv;
    let act_h = if tv { tv_metrics::DL_ACT_H } else if phone { 44.0 } else { 28.0 };
    let act_px = if tv { 12.0 } else if phone { 12.0 } else { 10.0 };
    let act_radius = if tv { 20.0 } else if phone { 22.0 } else { 14.0 };
    let act_font = if tv { tv_metrics::CONTROL_LABEL } else if phone { 13.0 } else { 12.0 };
    let act_icon = if tv { 14.5 } else if phone { 16.0 } else { 14.0 };
    let bar_w = (width - if tv { 105.0 } else { 100.0 }).max(80.0);

    let rows: Vec<El> = pending.iter().enumerate().map(|(i, d)| {
        // A copy can arrive before core has its title (the sidebar indicator falls back the same
        // way): show the source label, else the episode code, else a plain "Download" — never a
        // blank title line. The label line below is then skipped so it does not repeat.
        let episode_code = if d.kind == "episode" {
            Some(match (d.season, d.episode) {
                (Some(se), Some(ep)) => format!("S{se} E{ep}"), (Some(se), None) => format!("S{se}"),
                (None, Some(ep)) => format!("E{ep}"), _ => "Episode".into(),
            })
        } else { None };
        let label_is_title = d.title.trim().is_empty() && !d.label.trim().is_empty();
        let title_is_episode = d.title.trim().is_empty() && d.label.trim().is_empty() && episode_code.is_some();
        let title = if !d.title.trim().is_empty() {
            d.title.clone()
        } else if label_is_title {
            d.label.clone()
        } else if let Some(code) = &episode_code {
            code.clone()
        } else {
            "Download".into()
        };
        let mut text = col().grow(1.0).shrink().min_w(0.0).gap(2.0)
            .child(label(title, if tv { 11.5 } else { 13.5 }, 600.0, c(0xF4F1ED)).truncate());
        if let Some(code) = &episode_code {
            let episode_title = d.episode_title.as_deref().filter(|t| !t.trim().is_empty());
            // Skip the line when it would only repeat the fallback title above.
            if !(title_is_episode && episode_title.is_none()) {
                let mut episode = code.clone();
                if let Some(et) = episode_title { episode.push_str(&format!(" · {et}")); }
                text = text.child(label(episode, if tv { tv_metrics::CAPTION } else { 12.0 }, 500.0, c(0xA6A29E)).truncate());
            }
        }
        if !label_is_title && !d.label.trim().is_empty() {
            text = text.child(label(d.label.clone(), if tv { tv_metrics::CAPTION } else { 12.0 }, 400.0, c(0xA6A29E)).truncate());
        }
        let is_failed = d.state == "failed";
        let status_color = if is_failed { c(0xFF9A8A) } else { c(0xDADADA) };
        text = text.child(label(download_status_text(d), if tv { tv_metrics::CAPTION } else { 12.0 }, 500.0, status_color).wrap().max_lines(3));
        if (d.state == "running" || is_failed) && d.size > 0.0 {
            text = text.child(download_bar(download_frac(d), bar_w, if is_failed { c(0xFF9A8A) } else { Color::WHITE }));
        }
        let retry_id = d.id.clone();
        let remove_id = d.id.clone();
        let cancel_id = d.id.clone();
        let mut actions = row().gap(8.0).items_center();
        // Phone: the wider 44pt buttons may wrap under the text on the narrowest panel
        // instead of squeezing (Retry + Remove are the widest pairing).
        if phone { actions = actions.flex_wrap(); }
        if is_failed {
            let mut retry = row().key(format!("pop-retry-{}", d.id)).h(act_h).px(act_px).gap(6.0).radius(act_radius).items_center().cursor(Cursor::Pointer)
                .fill(white(0.08)).hover_fill(white(0.18)).help("Download this again").tv().focus_fill(white(0.18))
                .on_press(move |s: &mut State| s.retry_download(retry_id.clone()))
                .child(icon(&icons::RETRY, act_icon).color(Color::WHITE)).child(label("Retry", act_font, 600.0, Color::WHITE));
            // Opening the popover lands focus on the first pending row's first action.
            if i == 0 { retry = retry.autofocus(); }
            actions = actions
                .child(retry)
                .child(row().key(format!("pop-remove-{}", d.id)).h(act_h).px(act_px).gap(6.0).radius(act_radius).items_center().cursor(Cursor::Pointer)
                    .fill(white(0.08)).hover_fill(white(0.18)).help("Remove this download").tv().focus_fill(white(0.18))
                    .on_press(move |s: &mut State| s.remove_download(remove_id.clone()))
                    .child(icon(&icons::TRASH, act_icon).color(Color::WHITE)).child(label("Remove", act_font, 600.0, Color::WHITE)));
        } else {
            let mut cancel = row().key(format!("pop-cancel-{}", d.id)).h(act_h).px(act_px).gap(6.0).radius(act_radius).items_center().cursor(Cursor::Pointer)
                .fill(white(0.08)).hover_fill(white(0.18)).help("Cancel this download").tv().focus_fill(white(0.18))
                .on_press(move |s: &mut State| s.remove_download(cancel_id.clone()))
                .child(icon(&icons::CLOSE, act_icon).color(Color::WHITE)).child(label("Cancel", act_font, 600.0, Color::WHITE));
            if i == 0 { cancel = cancel.autofocus(); }
            actions = actions.child(cancel);
        }
        col().key(format!("pop-row-{}", d.id)).w_full().radius(if tv { 10.0 } else { 12.0 }).px(if tv { 9.0 } else if phone { 12.0 } else { 10.0 }).py(if tv { 7.0 } else if phone { 10.0 } else { 8.0 }).fill(white(0.07)).gradient(white(0.08), black(0.12)).border_gradient(1.0, white(0.2), white(0.1)).gap(if tv { 7.0 } else { 8.0 })
            .child(row().w_full().gap(if tv { 9.0 } else { 10.0 }).items_center()
                .child(art(s, d.poster.as_deref(), "w92", el().w(if tv { tv_metrics::DL_POSTER_W } else { 36.0 }).h(if tv { tv_metrics::DL_POSTER_H } else { 54.0 }).radius(if tv { 5.0 } else { 6.0 }).clip_rounded(if tv { 5.0 } else { 6.0 }).fill(c(0x282522))))
                .child(text))
            .child(actions)
    }).collect();

    let empty = rows.is_empty();
    let body = if empty {
        // Resting state (nothing pending — either the last copy just finished/cancelled or none
        // was ever started): a compact icon + line in place of the list, so there is no scroll
        // wrapper, empty gap or full-height void — header, this row, footer. Neither line
        // repeats the header subtitle above it.
        let (empty_icon, empty_text) = if done > 0 {
            (&icons::CHECK, "Finished copies are in your Library.")
        } else {
            (&icons::DOWNLOAD, "Downloads you start will appear here.")
        };
        row().key("downloads-resting").w_full().gap(10.0).items_center()
            .child(el().size(if tv { 24.0 } else { 28.0 }, if tv { 24.0 } else { 28.0 }).radius(if tv { 12.0 } else { 14.0 }).center().fill(white(0.14)).gradient(white(0.12), black(0.14)).border_gradient(1.0, white(0.3), white(0.13)).shrink()
                .child(icon(empty_icon, if tv { 13.0 } else { 15.0 }).color(c(0xE8E6E3))))
            .child(label(empty_text, if tv { tv_metrics::CONTROL_LABEL_SM } else { 13.0 }, 500.0, c(0xA6A29E)).wrap().grow(1.0).shrink())
    } else {
        // A phone has ~800pt of height under its top-anchored popover on a 915pt screen, so
        // the list may show more rows before scrolling than the desktop's 300pt window.
        col().key("downloads-list").w_full().min_h(0.0).shrink().max_h(if tv { tv_metrics::DL_LIST_MAX_H } else if phone { 420.0 } else { 300.0 }).gap(if tv { 7.0 } else { 8.0 })
            .scroll(ScrollSpec::default()).scroll_edge_fade(12.0).children(rows)
    };

    let mut footer = row().key("downloads-footer").w_full().items_center().gap(10.0);
    if s.downloads_free > 0.0 {
        footer = footer.child(label(format!("{} free", bytes_text(s.downloads_free)), if tv { tv_metrics::CAPTION } else { 12.0 }, 500.0, c(0xA6A29E)).grow(1.0).shrink());
    } else {
        footer = footer.child(el().grow(1.0));
    }
    let mut open_library = row().key("downloads-open-library").h(if tv { tv_metrics::DL_ACT_H } else if phone { 44.0 } else { 30.0 }).px(act_px).gap(if tv { 5.0 } else { 6.0 }).radius(if tv { 20.0 } else if phone { 22.0 } else { 14.0 }).items_center().cursor(Cursor::Pointer)
        .fill(white(0.08)).hover_fill(white(0.18)).help("Open Library").tv().focus_fill(white(0.18))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.downloads_open = false;
            s.select(Dest::Library, tx);
        })
        .child(icon(&icons::LIBRARY, if tv { 15.0 } else if phone { 17.0 } else { 15.0 }).color(Color::WHITE)).child(label("Open Library", if tv { tv_metrics::CONTROL_LABEL } else if phone { 13.5 } else { 12.5 }, 600.0, Color::WHITE));
    // With nothing pending there is no row action to land on, so the footer button takes entry focus.
    if empty { open_library = open_library.autofocus(); }
    footer = footer.child(open_library);

    glass_menu(
        col().key("downloads-popover").anchored_fit(anchor, side, align, 10.0).anchored_margin(12.0).w(width)
            .min_h(0.0).shrink().padding(if phone { 14.0 } else { 12.0 }).gap(if phone { 12.0 } else { 10.0 }).radius(if phone { 22.0 } else { 18.0 }),
        32.0,
        0.55,
    )
    .role("dialog")
    .label("Downloads")
    // Modal anchored popover (Rune supports anchored modals): focus traps inside, Escape/outside
    // press dismisses through Rune with focus restored to the trigger; the caller's outside-click
    // catch behind the panel keeps working for plain mouse presses.
    .modal(true, |s: &mut State| s.downloads_open = false)
    // Consume presses on the panel's own background (gaps, padding, header/footer): without a
    // handler there they fall through to the caller's outside-click catch behind the panel and
    // close it. `on_background_press` keeps the dialog role and takes no focus, and hit testing
    // gives interactive children (buttons, the scroll list) their own presses first.
    .on_background_press(|_: &mut State| {})
    .directional_focus()
    .child(
        row().key("downloads-head").w_full().items_center().gap(10.0)
            .child(col().grow(1.0).shrink().min_w(0.0).gap(2.0)
                .child(label("Downloads", if tv { 13.5 } else { 16.0 }, 700.0, Color::WHITE).truncate())
                .child(label(summary, if tv { 10.5 } else { 12.5 }, 500.0, c(0xA6A29E)).wrap().max_lines(2)))
            .child(el().key("downloads-close").size(if tv { tv_metrics::DL_CLOSE } else if phone { 44.0 } else { 32.0 }, if tv { tv_metrics::DL_CLOSE } else if phone { 44.0 } else { 32.0 }).radius(if tv { 20.0 } else if phone { 22.0 } else { 16.0 }).center().fill(white(0.07)).hover_fill(white(0.16))
                .label("Close Downloads").help("Close").cursor(Cursor::Pointer).tv().focus_fill(white(0.18))
                .focusable(true).press_on_return()
                .on_press(move |s: &mut State| s.downloads_open = false)
                .child(icon(&icons::CLOSE, if tv { 15.0 } else if phone { 17.0 } else { 15.0 }).color(Color::WHITE))),
    )
    .child(body)
    .child(footer)
}

#[cfg(test)]
mod tests {
    use super::{
        CAROUSEL, VIRTUAL_SHELF_MIN, blur_sigma_for, flat_tint_alpha_for,
        glass_live_available_for, live_tint_alpha_for, panel_fill_alpha_for,
        phone_live_sigma_for, rail_spacer_width, rail_target, shelf_end_padding_for_extra,
        shelf_virtual_eligible_for, sidebar_fill_alpha_for, unblurred_tint_alpha,
        shelf_window,
    };

    #[test]
    fn clear_panels_and_sidebar_fill_lighter_than_frosted() {
        assert!((sidebar_fill_alpha_for(0) - 0.35).abs() < 1e-6);
        assert!((sidebar_fill_alpha_for(1) - 0.42).abs() < 1e-6);
        assert!((sidebar_fill_alpha_for(2) - 0.42).abs() < 1e-6);
        assert!((panel_fill_alpha_for(0.60, 0) - 0.36).abs() < 1e-6);
        assert!((panel_fill_alpha_for(0.60, 1) - 0.60).abs() < 1e-6);
        assert!((panel_fill_alpha_for(0.70, 0) - 0.42).abs() < 1e-6);
        assert!((panel_fill_alpha_for(0.70, 1) - 0.70).abs() < 1e-6);
    }

    #[test]
    fn live_glass_availability_matches_solid_reduced_and_fallbacks() {
        assert!(glass_live_available_for(false, 1, false));
        assert!(glass_live_available_for(false, 0, false));
        assert!(!glass_live_available_for(true, 1, false), "TV/pre-init fallback");
        assert!(!glass_live_available_for(false, 2, false), "Solid has no live glass");
        assert!(!glass_live_available_for(false, 1, true), "reduced transparency is flat");
        assert!(!glass_live_available_for(true, 2, true));
    }

    #[test]
    fn phone_blur_sigma_matches_compose_and_desktop_is_unchanged() {
        for sigma in [16.0, 24.0, 32.0, 36.0, 40.0] {
            assert_eq!(blur_sigma_for(sigma, true), 16.7, "phone {sigma}");
            assert_eq!(blur_sigma_for(sigma, false), sigma, "desktop {sigma}");
        }
        assert_eq!(blur_sigma_for(0.0, true), 0.0);
        assert_eq!(blur_sigma_for(f32::NAN, false), 0.0);
        assert!((phone_live_sigma_for(24.0, false) - 16.7).abs() < 1e-6);
        assert!((phone_live_sigma_for(24.0, true) - 16.7 * 0.6).abs() < 1e-5);
    }

    #[test]
    fn live_tint_floors_keep_clear_distinct_and_text_readable() {
        // Frosted tabs (0.42) get the 0.45 floor; Clear gets 0.35 instead of 0.189.
        assert!((live_tint_alpha_for(0.42, false) - 0.45).abs() < 1e-6);
        assert!((live_tint_alpha_for(0.42, true) - 0.35).abs() < 1e-6);
        assert!((live_tint_alpha_for(0.45, true) - 0.35).abs() < 1e-6);
        // Larger thresholds still use the caller's tint and stay clearly apart.
        assert!((live_tint_alpha_for(0.55, false) - 0.55).abs() < 1e-6);
        assert!((live_tint_alpha_for(0.55, true) - 0.35).abs() < 1e-6);
        assert!((live_tint_alpha_for(0.86, false) - 0.86).abs() < 1e-6);
        assert!((live_tint_alpha_for(0.86, true) - 0.387).abs() < 1e-6);
        assert!(live_tint_alpha_for(0.86, false) > live_tint_alpha_for(0.86, true));
    }

    #[test]
    fn flat_tint_stays_readable_and_reduced_transparency_is_stronger() {
        // Phone flat/low-cost fallback lifts the tint; reduced transparency lifts further.
        assert!((flat_tint_alpha_for(0.42, false, false) - 0.70).abs() < 1e-6);
        assert!((flat_tint_alpha_for(0.42, false, true) - 0.84).abs() < 1e-6);
        assert!((flat_tint_alpha_for(0.55, false, false) - 0.83).abs() < 1e-6);
        assert!((flat_tint_alpha_for(0.55, true, false) - (0.55 * 0.45 + 0.32)).abs() < 1e-6);
        assert!((flat_tint_alpha_for(0.86, false, false) - 0.90).abs() < 1e-6, "cap 0.90");
        assert!((flat_tint_alpha_for(0.86, false, true) - 0.94).abs() < 1e-6, "reduced cap 0.94");
        // Low-tint hero pill keeps a readable floor; reduced transparency is stronger.
        assert!((flat_tint_alpha_for(0.30, false, false) - 0.64).abs() < 1e-6);
        assert!((flat_tint_alpha_for(0.30, false, true) - 0.80).abs() < 1e-6);
        assert!((flat_tint_alpha_for(0.30, true, false) - 0.50).abs() < 1e-6);
    }

    #[test]
    fn tv_keeps_its_original_unblurred_alpha() {
        assert!((unblurred_tint_alpha(0.42, false) - 0.72).abs() < 1e-6);
        assert!((unblurred_tint_alpha(0.42, true) - (0.42 * 0.45 + 0.34)).abs() < 1e-6);
        assert!((unblurred_tint_alpha(0.58, false) - 0.88).abs() < 1e-6);
        assert!((unblurred_tint_alpha(0.86, false) - 0.92).abs() < 1e-6, "old .92 cap kept");
    }

    #[test]
    fn rail_spacer_is_measured_viewport_plus_slack() {
        assert_eq!(rail_spacer_width(1920.0), Some(1984.0));
        assert_eq!(rail_spacer_width(800.0), Some(864.0));
    }

    #[test]
    fn rail_spacer_never_guesses_a_viewport() {
        assert_eq!(rail_spacer_width(0.0), None);
        assert_eq!(rail_spacer_width(-10.0), None);
        assert_eq!(rail_spacer_width(f32::NAN), None);
        assert_eq!(rail_spacer_width(f32::INFINITY), None);
    }

    #[test]
    fn shelf_end_padding_covers_widest_card_growth() {
        // 16pt base + 360pt widest card: nothing at 0%, 44.8pt at the 8% default,
        // 52pt at 10%, 70pt at the 15% selector maximum.
        assert_eq!(shelf_end_padding_for_extra(0.0), 16.0);
        assert!((shelf_end_padding_for_extra(0.08) - 44.8).abs() < 0.01);
        assert!((shelf_end_padding_for_extra(0.10) - 52.0).abs() < 0.01);
        assert!((shelf_end_padding_for_extra(0.15) - 70.0).abs() < 0.01);
        assert_eq!(shelf_end_padding_for_extra(-0.5), 16.0);
    }

    #[test]
    fn rail_target_sums_measured_slot_widths_and_gaps() {
        // Rotating slots are stored exactly as measured (constant padded widths), so the
        // target for card `idx` is the plain sum of the preceding widths plus the gap each.
        let key = "test-rail-target-widths";
        CAROUSEL.with(|s| { let w = &s.rail_widths;
            w.borrow_mut().insert(key.to_string(), vec![100.0, 200.0, 50.0]);
        });
        assert_eq!(rail_target(key, 0), Some(0.0));
        let gap = super::rail_gap();
        assert_eq!(rail_target(key, 1), Some(100.0 + gap));
        assert_eq!(rail_target(key, 2), Some(300.0 + 2.0 * gap));
        assert_eq!(rail_target(key, 3), Some(350.0 + 3.0 * gap));
        assert_eq!(rail_target("test-rail-target-unknown", 1), None);
    }

    #[test]
    fn shelf_window_draws_the_screen_and_half_of_one_either_side() {
        // Four 106pt slots fill a 411pt strip.
        assert_eq!(shelf_window(0.0, 411.0, 106.0), (0, 8));
        assert_eq!(shelf_window(1.9 * 106.0, 411.0, 106.0), (0, 8), "same half screen, same cards");
        assert_eq!(shelf_window(2.0 * 106.0, 411.0, 106.0), (0, 10));
        assert_eq!(shelf_window(9.0 * 106.0, 411.0, 106.0), (6, 16));
        assert_eq!(shelf_window(-30.0, 411.0, 106.0), (0, 8), "overscroll");
        for (viewport, step) in [(411.0, 106.0), (411.0, 324.0), (960.0, 136.0), (960.0, 276.0)] {
            for px in 0..4000 {
                let (lo, hi) = shelf_window(px as f32, viewport, step);
                assert!(lo == 0 || lo as f32 * step <= px as f32 - step, "{px} of {viewport}");
                assert!(hi as f32 * step >= px as f32 + viewport + step * 0.99, "{px} of {viewport}");
            }
        }
    }

    #[test]
    fn horizontal_shelf_virtualization_is_tv_only() {
        assert!(shelf_virtual_eligible_for(true, false, 13));
        assert!(!shelf_virtual_eligible_for(true, false, 12), "small shelf stays eager");
        assert!(!shelf_virtual_eligible_for(true, true, 13), "rotating rail needs every slot measured");
        assert!(!shelf_virtual_eligible_for(false, false, 100), "desktop slots widen on focus");
    }
}

#[cfg(test)]
mod round_tests {
    use super::*;

    #[test]
    fn a_row_that_goes_round_starts_in_the_middle_and_keeps_its_place() {
        let r = Round::new(20, 154.0);
        assert_eq!((r.first() % 20, r.slots()), (0, r.first() * 2 + 20));
        let start = r.first() as f32 * r.step;
        // Two turns on is the same card.
        let on = |cards: f32| r.near(start + cards * r.step, 1500.0);
        assert!((r.again(&on(43.0)) - (start + 3.0 * r.step)).abs() < 0.1);
        // A card fewer, and wider ones: the same card still.
        let next = Round::new(19, 168.0);
        assert!((next.again(&on(3.0)) - (next.first() as f32 + 3.0) * next.step).abs() < 0.1);
        let near = r.near(start, 1500.0);
        assert!(near.lo < r.first() && near.hi > r.first() + 10 && near.hi - near.lo < 40, "{} {}", near.lo, near.hi);
        assert_eq!(r.near(1e9, 1500.0).hi, r.slots());
    }

    /// On a computer: the last poster is just before the first, the wheel leaves the row alone, and the arrows, the keys and
    /// a drag move it, past its end as well. Posters too narrow for one line have two.
    #[test]
    fn posters_go_round_and_the_wheel_leaves_them() {
        if !crate::ui::on_computer() { return; }
        use crate::{Card, Home, Shelf};
        let size = (1440.0, 900.0);
        let app = rune::App::new(rune::AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let card = |i: usize| Card { key: format!("movie-{i}"), title: format!("Film {i}"), year: Some(2000), rating: Some(7.0), ..Default::default() };
        let shelf = |n: usize, count: usize| Shelf { id: format!("s{n}"), title: format!("Shelf {n}"), items: (0..count).map(|i| card(n * 100 + i)).collect::<Vec<_>>().into(), ..Default::default() };
        s.homes[0] = Some(Home { shelves: vec![shelf(0, 20), shelf(1, 4), shelf(2, 20), shelf(3, 20)], catalogue_ready: true, ..Default::default() });
        s.dest = crate::Dest::Movies;
        let mut rt = rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0));
        rt.hooks.on_key_capture = Some(crate::on_key);
        let run = |rt: &mut rune::Runtime<State>| for _ in 0..90 { rt.frame(1.0 / 60.0); };
        run(&mut rt);
        let at = |rt: &rune::Runtime<State>, key: &str| rt.presented(key).map(|r| r.0);
        let turns = Round::new(20, 1.0).turns;
        let first = at(&rt, "s0-0").expect("the first poster");
        let before = at(&rt, &format!("s0-19~{}", turns - 1)).expect("the last one, before it");
        assert!(first[0] >= page_start() && before[0] + before[2] <= first[0] && first[0] - before[0] < first[2] * 1.3, "{before:?} {first:?}");
        assert!(at(&rt, "s1-0").is_some() && at(&rt, &format!("s1-3~{}", turns - 1)).is_none(), "four that fit are four");
        let (x, y) = (first[0] + 300.0, first[1] + 60.0);
        rt.pointer_move(x, y);
        rt.wheel(x, y, -40.0);
        run(&mut rt);
        let now = at(&rt, "s0-0").unwrap();
        assert!((now[0] - first[0]).abs() < 0.5 && (now[1] - first[1]).abs() > 5.0, "the wheel turns the page: {first:?} {now:?}");
        // Whichever way it moves, a poster stands where the first one did, and never an empty place.
        let stands = |rt: &rune::Runtime<State>| (0..20).flat_map(|n| (0..=2 * turns).map(move |t| (n, if t == turns { format!("s0-{n}") } else { format!("s0-{n}~{t}") })))
            .find(|(_, key)| at(rt, key).is_some_and(|r| (r[0] - first[0]).abs() < 1.0)).map(|(n, _)| n);
        assert_eq!(stands(&rt), Some(0));
        let mut seen = vec![0];
        for _ in 0..8 {
            rt.key(rune::KeyEvent { key: rune::Key::Right, mods: Default::default() });
            run(&mut rt);
            seen.push(stands(&rt).unwrap_or_else(|| panic!("nothing beside the sidebar after {seen:?}")));
        }
        assert!(seen.windows(2).any(|w| w[1] < w[0]) && (2..=5).contains(&seen[1]), "it came round, some at a time: {seen:?}");
        let r = at(&rt, "shelf-0-s0-prev").expect("the arrow, under the pointer's row");
        let (ax, ay) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        rt.pointer_move(ax, ay);
        rt.pointer_down(ax, ay);
        rt.pointer_up(ax, ay);
        run(&mut rt);
        assert_eq!(stands(&rt), Some(seen[7]), "one back: {seen:?}");
        let offset = super::at("shelf-0-s0")[0];
        rt.pointer_move(x + 200.0, now[1] + 60.0);
        rt.pointer_down(x + 200.0, now[1] + 60.0);
        for i in 1..=10 { rt.pointer_move(x + 200.0 - 20.0 * i as f32, now[1] + 60.0); rt.frame(1.0 / 60.0); }
        for _ in 0..12 { rt.frame(1.0 / 60.0); }
        rt.pointer_up(x, now[1] + 60.0);
        run(&mut rt);
        assert!(super::at("shelf-0-s0")[0] - offset > 150.0 && rt.state.open.is_empty(), "a drag moves it and opens nothing");
        // A row stays where it was when the window changes size, and when its page is left and come back to; one not moved, at its start.
        rt.wheel(x, y, 1000.0);
        run(&mut rt);
        rt.key(rune::KeyEvent { key: rune::Key::Right, mods: Default::default() });
        run(&mut rt);
        let beside = |rt: &rune::Runtime<State>, shelf: usize| (0..20).flat_map(|n| (0..=2 * turns).map(move |t| (n, if t == turns { format!("s{shelf}-{n}") } else { format!("s{shelf}-{n}~{t}") })))
            .filter_map(|(n, key)| at(rt, &key).filter(|r| r[0] >= page_start()).map(|r| (r[0] as i32, n))).min().map(|(_, n)| n);
        let place = beside(&rt, 0);
        assert!(place.is_some_and(|n| n != 0) && beside(&rt, 2).is_none_or(|n| n == 0), "{place:?}");
        for size in [(1000.0, 900.0), (1800.0, 1400.0), (1440.0, 1400.0)] {
            rt.set_viewport(size, 1.0);
            run(&mut rt);
            assert_eq!((beside(&rt, 0), beside(&rt, 2).unwrap_or(0)), (place, 0), "{size:?}");
        }
        for dest in [crate::Dest::Settings, crate::Dest::Movies] {
            rt.update(|s, tx| { s.dest = dest; tx.instant(); });
            run(&mut rt);
        }
        assert_eq!((beside(&rt, 0), beside(&rt, 2)), (place, Some(0)), "back again");
    }
}
