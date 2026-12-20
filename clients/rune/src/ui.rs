//! The screens. Sizes and colours follow the Compose desktop app (desktop/…/DesktopChrome.kt, JaskDesktop.kt and the
//! shared SharedMediaHome.kt), so the two read the same side by side.

pub(crate) mod live;

use rune::{
    col, el, icon, row, text, text_input, Align, BackdropBlur, Color, Cursor, Cx, El,
    ElementShader, GrowthSpec, Phase, ScrollSpec, ShaderSpec, Side, SurfaceFit, TextStyle, Tx,
};
use std::borrow::Cow;

use crate::components::{
    carousel, carousel_at, frost, glass, glass_circle, grid, grid_columns, grid_row, hero_wash,
    GLASS,
};
use crate::icons;
use crate::model::Copy as MovieCopy;
use crate::model::*;
use crate::net;
#[cfg(engine)]
use crate::PlayerMenu;
use crate::{Dest, Play, State};

/// On Android, controls a TV remote can reach: `tv` makes a control a focus stop, `tv_scope` lets the arrow keys
/// move focus to the nearest stop inside it. Elsewhere both leave the element as it is.
trait Tv { fn tv(self) -> Self; fn tv_scope(self) -> Self; fn tv_first(self) -> Self; fn tv_follow(self, card: &Card, line: Option<&str>, me: &str) -> Self; }
impl Tv for El {
    /// The backdrop and details that follow the pointer over a card follow the remote's focus too.
    /// In a row of cards (`line`), focus also brings the row up to a fixed line just under the bar, as the Compose
    /// app (and Netflix) does, so moving down the page always shows the focused row in the same place.
    /// Each row remembers its card (`me`): coming back to a row from another one lands on the card last used there,
    /// not on whichever card sits under the one left, as the Compose app's rows do.
    #[cfg(target_os = "android")]
    fn tv_follow(self, card: &Card, line: Option<&str>, me: &str) -> El {
        let follow = hover(card);
        let line = line.map(str::to_string);
        let me = me.to_string();
        self.on_focus_change(move |s: &mut State, on: bool, tx: &mut Tx| {
            follow(s, on, tx);
            let Some(l) = &line else { return };
            if !on {
                // Where focus went: another card in a row keeps this row as the one just left; anything else
                // (the tabs, a button) forgets it, so coming back down lands on the remembered card.
                let into_row = tx.focused_path().is_none_or(|p| p.split('/').any(|k| k.starts_with("line-")));
                s.row_left = if into_row { Some(l.clone()) } else { None };
                return;
            }
            let came_from_elsewhere = s.row_left.as_deref() != Some(l.as_str());
            s.row_left = Some(l.clone());
            if came_from_elsewhere {
                if let Some(remembered) = s.row_focus.get(l).filter(|k| **k != me).cloned() {
                    tx.focus_in(l.clone(), remembered, true);
                    tx.scroll_key_to(l.clone(), header() + 2.0);
                    return;
                }
            }
            s.row_focus.insert(l.clone(), me.clone());
            tx.scroll_key_to(l.clone(), header() + 2.0);
        })
    }
    #[cfg(not(target_os = "android"))]
    fn tv_follow(self, _card: &Card, _line: Option<&str>, _me: &str) -> El { self }
    #[cfg(target_os = "android")]
    fn tv(self) -> El { self.focusable(true) }
    #[cfg(target_os = "android")]
    fn tv_first(self) -> El { self.focusable(true).autofocus() }
    #[cfg(not(target_os = "android"))]
    fn tv_first(self) -> El { self }
    #[cfg(target_os = "android")]
    fn tv_scope(self) -> El { self.directional_focus() }
    #[cfg(not(target_os = "android"))]
    fn tv(self) -> El { self }
    #[cfg(not(target_os = "android"))]
    fn tv_scope(self) -> El { self }
}

pub(crate) const CANVAS: u32 = 0x0B0B0C;
const INK: u32 = 0xF4F1ED;
const DIM: u32 = 0xA9A49F;
const SIDEBAR_W: f32 = 236.0;
const GAP: f32 = 12.0;
/// Where pages start and how tall the bar over them is. The desktop keeps the sidebar on the left; on Android a TV
/// (or any wide screen) has tabs across the top, as the Compose app does, and a phone held upright has its tabs along
/// the bottom (`foot` keeps the pages clear of them).
#[derive(Clone, Copy)]
struct Chrome { start: f32, header: f32, foot: f32, compact: bool, tv: bool }
thread_local! { static CHROME: std::cell::Cell<Chrome> = const { std::cell::Cell::new(Chrome { start: GAP + SIDEBAR_W, header: 40.0, foot: 0.0, compact: false, tv: false }) }; }
pub(crate) fn page_start() -> f32 { CHROME.with(|c| c.get().start) }
fn header() -> f32 { CHROME.with(|c| c.get().header) }
#[cfg(target_os = "android")]
fn foot() -> f32 { CHROME.with(|c| c.get().foot) }
#[cfg(target_os = "android")]
fn compact() -> bool { CHROME.with(|c| c.get().compact) }
/// A TV (no touch screen) rather than a phone or tablet.
#[cfg(target_os = "android")]
fn on_tv() -> bool { CHROME.with(|c| c.get().tv) }
#[cfg(not(target_os = "android"))]
fn on_tv() -> bool { false }
/// The top bar's height on a wide Android screen, and the header and bottom bar on an upright phone.
#[cfg(target_os = "android")]
const TOP_BAR: f32 = 68.0;
#[cfg(target_os = "android")]
const PHONE_HEADER: f32 = 56.0;
#[cfg(target_os = "android")]
const PHONE_FOOT: f32 = 76.0;

pub(crate) fn c(rgb: u32) -> Color { Color::srgb(rgb) }
pub(crate) fn white(a: f32) -> Color { Color::WHITE.alpha(a) }
pub(crate) fn black(a: f32) -> Color { Color::BLACK.alpha(a) }
pub(crate) fn label(s: impl Into<String>, size: f32, weight: f32, color: Color) -> El { text(s.into()).font(TextStyle::new(size, weight)).color(color) }

fn rating(r: Option<f64>) -> Option<String> { r.filter(|r| *r > 0.0).map(|r| format!("★ {r:.1}")) }
fn quality(q: i64) -> Option<&'static str> { match q { q if q >= 500 => Some("8K"), q if q >= 400 => Some("4K"), q if q >= 350 => Some("1440p"), q if q >= 300 => Some("1080p"), q if q >= 200 => Some("720p"), q if q >= 100 => Some("SD"), _ => None } }

/// An image filling its box (cropped to cover), or the box's own fill until it arrives.
fn art(s: &State, src: Option<&str>, size: &str, b: El) -> El {
    let Some(src) = src.filter(|x| !x.is_empty()) else { return b };
    picture(b, s.images.get(&s.handle, &net::image(src, size)))
}

/// Art across a hero: full width at its own aspect, from the top, so a short hero crops the bottom and never the
/// top. The original rendition on wide windows (w1280 is soft past ~1400 points).
fn hero_art(s: &State, src: Option<&str>, w: f32) -> El {
    let image = src.filter(|x| !x.is_empty()).and_then(|u| s.images.get(&s.handle, &net::image(u, if w > 1400.0 { "original" } else { "w1280" })));
    match image {
        // Its height from its own shape at the window's width ([w]): left to the layout, the hero's height
        // stretched it to fill a short, wide window.
        Some(img) => {
            let tall = img.size().map_or(w * 9.0 / 16.0, |[iw, ih]| w * ih as f32 / iw.max(1) as f32);
            el().w_full().h_full().clip_rounded(0.0)
                .child(el().key("picture").w_full().h(tall).pixels(img.pixels()).transition(rune::Transition::opacity()))
        }
        None => el().w_full().h_full(),
    }
}

fn picture(b: El, image: Option<rune::Image>) -> El {
    match image {
        Some(img) => b.child(el().key("picture").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .pixels_fit(img.pixels(), SurfaceFit::Fill).transition(rune::Transition::opacity())),
        None => b,
    }
}

pub(super) fn card_image(card: &Card, wide: bool) -> Option<String> {
    if wide { card.backdrop.as_ref().or(card.poster.as_ref()).map(|src| net::image(src, "w780")) }
    else { card.poster.as_ref().map(|src| net::image(src, "w342")) }
}

// Building an eager grid doesn't mean every poster in it is visible.
fn card_art(s: &State, card: &Card, wide: bool, b: El) -> El {
    let url = card_image(card, wide);
    let logo = card.network_logo.as_ref().filter(|l| !l.is_empty()).map(|l| net::image(l, "w154"));
    let img = url.as_ref().and_then(|u| s.images.loaded(u));
    picture(b.key(format!("art-{}", card.key)), img)
        .on_visible(move |s: &mut State, visible, _| {
            if visible {
                for u in [&url, &logo].into_iter().flatten() { s.images.get(&s.handle, u); }
            }
        })
}

// Share the URL list across the row. Each newly visible card extends the window by one.
fn lookahead(cards: &[Card], wide: bool, count: usize) -> impl Fn(usize, El) -> El {
    let urls: std::rc::Rc<[Option<String>]> = cards.iter().map(|c| card_image(c, wide)).collect();
    move |i, e| {
        let urls = urls.clone();
        e.on_visible(move |s: &mut State, visible, _| {
            if visible {
                for url in urls[i + 1..].iter().take(count).flatten() {
                    s.images.request(&s.handle, url, true);
                }
            }
        })
    }
}

fn hover(card: &Card) -> impl Fn(&mut State, bool, &mut Tx) + 'static {
    let card = card.clone();
    move |s, entered, tx| {
        if entered && card.tmdb.is_some() {
            let due = tx.clock() + 0.15;
            s.hover = Some((due, card.clone()));
            tx.wake_at(due);
        } else if s.hover.as_ref().is_some_and(|(_, c)| c.key == card.key) {
            s.hover = None;
        }
    }
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    cx.zoom(s.zoom);
    cx.reduced_motion(s.prefs.reduce_motion);
    // A TV remote moves a white ring between controls and OK presses the one it's on.
    #[cfg(target_os = "android")]
    {
        cx.press_on_return();
        cx.focus_ring(2.0, 2.0, Color::WHITE);
    }
    GLASS.store(s.prefs.glass.min(2), std::sync::atomic::Ordering::Relaxed);
    let (w, h) = cx.window_size();
    cx.caption_color(Color::WHITE);
    // Desktop sidebar width adapts to the window (236 -> 196 -> 168 as it narrows); page_start follows.
    #[cfg(not(target_os = "android"))]
    {
        let sw = if w < 900.0 { 168.0 } else if w < 1150.0 { 196.0 } else { SIDEBAR_W };
        CHROME.with(|c| c.set(Chrome { start: GAP + sw, header: 40.0, foot: 0.0, compact: false, tv: false }));
    }
    // A phone browses upright and turns on its side to play.
    #[cfg(target_os = "android")]
    crate::android::set_playing(s.play.is_some());
    if let Some(p) = &s.play {
        let root = player(s, p, w, h);
        #[cfg(engine)]
        if s.devices.open {
            return root.child(crate::devices::sheet(s, h, w));
        }
        return root;
    }
    // A phone keeps the pages clear of its camera cutout and system bars (the player still fills the screen).
    #[cfg(target_os = "android")]
    {
        let [t, r, b, l] = cx.safe_area();
        // Upright on a phone, tabs go along the bottom; on a TV or a wide screen, across the top. A TV is the one
        // without a touch screen, and keeps a wider margin for overscan.
        let tv = !cx.touch_controls();
        CHROME.with(|c| {
            c.set(if !tv && w - l - r < 600.0 {
                Chrome {
                    start: 0.0,
                    header: PHONE_HEADER,
                    foot: PHONE_FOOT,
                    compact: true,
                    tv,
                }
            } else {
                Chrome {
                    start: if tv { 32.0 } else { 16.0 },
                    header: TOP_BAR,
                    foot: 0.0,
                    compact: false,
                    tv,
                }
            })
        });
        if t + r + b + l > 0.0 {
            return el()
                .w_full()
                .h_full()
                .fill(c(CANVAS))
                .pt(t)
                .pr(r)
                .pb(b)
                .pl(l)
                .child(browse(s, w - l - r, h - t - b));
        }
    }
    browse(s, w, h)
}

fn browse(s: &State, w: f32, h: f32) -> El {
    // Signing in is optional: the sign-in page only opens on purpose (welcome / Settings), and the
    // welcome only until something is configured (see State::welcome_shown).
    if s.show_sign_in {
        return sign_in_page(s, w, h).tv_scope().child(
            glass_circle(&icons::BACK, "Back", 46.0)
                .key("signin-back")
                .absolute(20.0, 20.0)
                .tv()
                .on_press(|s: &mut State, _tx: &mut Tx| s.show_sign_in = false),
        );
    }
    if s.welcome_shown() {
        return welcome_page(s, w, h).tv_scope();
    }
    let page = if let Some(open) = s.open.last() {
        match &open.person {
            Some((_, p)) => person_page(s, &open.card, p.as_ref(), w),
            None => title_page(s, open, w, h),
        }
    } else if !s.dest.is_live_page() && (s.results.is_some() || !s.searched.is_empty()) {
        search_page(s, w)
    } else {
        match s.dest {
            Dest::Home => home_dest_page(s, w, h),
            Dest::Movies | Dest::Shows => {
                home_page(s, if s.dest == Dest::Shows { 1 } else { 0 }, w, h)
            }
            Dest::Library => library_page(s, w),
            Dest::Live | Dest::Sports => live::page(s, w, h),
            Dest::Server => server_page(s, w),
            Dest::Settings => settings_page(s, w),
        }
    };
    let content = if s.dest.is_live_page() && s.open.is_empty() {
        page // Live and Sports own both scroll axes and keep their toolbar outside the viewport;
             // wrapping Sports in the page scroll too double-scrolled the guide (and duplicated
             // the "page" key its own pages carry).
    } else {
        col()
            .key("page")
            .w_full()
            .h_full()
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .on_scroll_offset_state(|s: &mut State, pos, tx| {
                tx.live_only();
                if s.open.is_empty() && s.results.is_none() && s.searched.is_empty() {
                    let slot = s.filter_slot();
                    s.page_scroll[slot] = pos.offset[1];
                }
            })
            .child(page)
    };
    #[cfg(target_os = "android")]
    let content = content.pb(foot());
    // Keep chrome and the background mounted across navigation. A route owns its whole
    // viewport, so keys reused in other pages cannot spring into unrelated elements.
    let route = if let Some(open) = s.open.last() {
        format!("title-{}", open.card.key)
    } else if s.dest.is_live_page() {
        format!("{:?}-{}", s.dest, if !s.searched.is_empty() { "search" } else if s.live.in_guide { "guide" } else { "home" })
    } else if s.results.is_some() || !s.searched.is_empty() {
        "search".to_string()
    } else {
        format!("{:?}", s.dest)
    };
    let content = el().key(route).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .transition(rune::Transition::none()).mount_whole()
        .child(content);
    let root = el()
        .w_full()
        .h_full()
        .fill(c(CANVAS))
        .tv_scope()
        .child(waves(s))
        .child(content)
        // A shade along the top, so the caption buttons read over bright art (as the Compose app's top fade).
        .child(
            el().key("top-shade")
                .pin(Some(0.0), Some(0.0), Some(0.0), None)
                .h(72.0)
                .gradient(black(0.5), black(0.0)),
        )
        // The top strip moves the window (Windows' caption buttons sit over its right end).
        .child(
            el().key("drag")
                .pin(Some(page_start()), Some(0.0), Some(140.0), None)
                .h(header())
                .window_drag(),
        );
    #[cfg(not(target_os = "android"))]
    let mut root = root.child(sidebar(s, h));
    #[cfg(target_os = "android")]
    let mut root = if s.open.is_empty() {
        bars(s, w, root)
    } else {
        root
    };
    if s.server_hover {
        if let ServerState::Connected(server) = &s.server {
            root = root.child(server_panel(server, w));
        }
    }
    if !s.open.is_empty() {
        root = root.child(
            glass_circle(&icons::BACK, "Back (Esc)", 46.0)
                .key("back")
                .absolute(page_start() + 20.0, 20.0)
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
    if let Some(o) = s.open.last() {
        if let (Some(page), Some(sheet)) = (&o.page, o.sources) {
            root = root.child(sources_sheet(s, &o.card, page, sheet, w, h, page_start()));
        }
    }
    #[cfg(target_os = "android")]
    if s.tv_keys && on_tv() {
        root = root.child(tv_keyboard(s, w));
    }
    if let Some(e) = &s.pin_entry {
        root = root.child(pin_pad(e, w));
    }
    #[cfg(engine)]
    if s.devices.open {
        return root.child(crate::devices::sheet(s, h, w));
    }
    root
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
        PinStep::Unlock if crate::prefs::pin_hash(&digits) == saved => { s.parental_ok = true; s.pin_entry = None; }
        PinStep::Unlock => { if let Some(e) = &mut s.pin_entry { e.wrong = true; } }
        PinStep::New => { if let Some(e) = &mut s.pin_entry { e.step = PinStep::Confirm(digits); e.wrong = false; } }
        PinStep::Confirm(first) if first == digits => {
            s.pin_entry = None;
            s.parental_ok = true;
            s.set_prefs(|p| p.pin = crate::prefs::pin_hash(&digits), tx);
        }
        PinStep::Confirm(_) => { if let Some(e) = &mut s.pin_entry { e.step = PinStep::New; e.wrong = true; } }
    }
}

/// A number pad for the PIN: works with a remote's arrows as well as touch, unlike a text field.
/// Keys shrink to the window (a portrait phone at 150% interface size is narrower than the pad).
fn pin_pad(e: &PinEntry, w: f32) -> El {
    let key_w = ((w - 92.0) / 3.0).clamp(44.0, 72.0);
    let title = match e.step {
        PinStep::Unlock => "Enter the family PIN",
        PinStep::New => "Choose a four-digit PIN",
        PinStep::Confirm(_) => "Enter it again",
    };
    let note = match (&e.step, e.wrong) {
        (PinStep::Unlock, true) => "That PIN isn't right. Try again.",
        (PinStep::New, true) => "Those didn't match. Choose it again.",
        _ => "",
    };
    let mut dots = row().gap(14.0).h(20.0).items_center();
    for i in 0..4 {
        dots = dots.child(
            el().size(14.0, 14.0)
                .radius(7.0)
                .fill(if i < e.digits.len() {
                    Color::WHITE
                } else {
                    white(0.2)
                }),
        );
    }
    let key = |k: &str, id: String| {
        el().key(id)
            .size(key_w, 56.0)
            .radius(14.0)
            .center()
            .fill(white(0.1))
            .hover_fill(white(0.22))
            .cursor(Cursor::Pointer)
            .child(label(k, 22.0, 600.0, Color::WHITE))
    };
    let mut grid = col().gap(10.0);
    for r in 0..4 {
        let mut line = row().gap(10.0);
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
                9 => key("Cancel", "pin-cancel".into())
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
    let panel = glass(
        col()
            .key("pin-pad")
            .padding(28.0)
            .gap(16.0)
            .radius(22.0)
            .items_center(),
        32.0,
        0.6,
    )
    .border(1.0, white(0.18))
    .child(label(title, 18.0, 700.0, c(INK)))
    .child(dots)
    .child(label(note, 13.0, 500.0, c(0xFF8A8F)).h(18.0))
    .child(grid);
    el().key("pin-shade")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(black(0.6))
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
        setting(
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
            toggle("hidden-unlocked", p.hidden_unlocked, |s, tx| {
                s.set_prefs(|p| p.hidden_unlocked = !p.hidden_unlocked, tx)
            }),
        ),
    ];
    let categories = s.live.categories();
    if categories.is_empty() {
        rows.push(setting(
            "Hidden categories",
            Some("Open Live TV once to list its categories here"),
            el(),
        ));
    }
    for (i, name) in categories.into_iter().enumerate() {
        let on = p.hidden.contains(&name);
        let flip = name.clone();
        let t = el()
            .key(format!("toggle-hide-{i}"))
            .w(44.0)
            .h(26.0)
            .radius(13.0)
            .cursor(Cursor::Pointer)
            .fill(if on { white(0.9) } else { white(0.14) })
            .border(1.0, white(0.12))
            .tv()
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

/// The search keyboard on a TV: a grid the remote's arrows move over (a text field needs the system keyboard, which
/// a remote drives poorly), as the Compose app's JaskTvKeyboard. Results fill the page behind as you type.
#[cfg(target_os = "android")]
fn tv_keyboard(s: &State, w: f32) -> El {
    const KEYS: &str = "abcdefghijklmnopqrstuvwxyz1234567890";
    const COLS: usize = 12;
    let typed = if s.query.text.is_empty() { "Search films, shows and people".to_string() } else { s.query.text.clone() };
    let key = |id: String, k: String, wide: f32| el().key(id).h(46.0).w(wide).radius(10.0).center().fill(white(0.1)).hover_fill(white(0.24))
        .cursor(Cursor::Pointer).child(label(k, 18.0, 600.0, Color::WHITE));
    let mut grid = col().gap(8.0);
    let chars: Vec<char> = KEYS.chars().collect();
    for line in chars.chunks(COLS) {
        let mut r = row().gap(8.0);
        for &ch in line {
            let b = key(format!("kb-{ch}"), ch.to_string(), 52.0).tv()
                .on_press(move |s: &mut State| { let t = format!("{}{ch}", s.query.text); s.query = rune::TextEdit::new(t); });
            r = r.child(if ch == 'a' { b.tv_first() } else { b });
        }
        grid = grid.child(r);
    }
    let actions = row().gap(8.0)
        .child(key("kb-space".into(), "Space".into(), 172.0).tv().on_press(|s: &mut State| { let t = format!("{} ", s.query.text); s.query = rune::TextEdit::new(t); }))
        .child(key("kb-back".into(), "⌫".into(), 112.0).tv().on_press(|s: &mut State| { let mut t = s.query.text.clone(); t.pop(); s.query = rune::TextEdit::new(t); }))
        .child(key("kb-clear".into(), "Clear".into(), 112.0).tv().on_press(|s: &mut State| s.query = rune::TextEdit::new("")))
        .child(key("kb-done".into(), "Done".into(), 172.0).tv().on_press(|s: &mut State| s.tv_keys = false));
    let panel = glass(col().key("tv-keys").padding(22.0).gap(14.0).radius(22.0), 32.0, 0.7).border(1.0, white(0.18))
        .child(row().h(48.0).px(16.0).radius(12.0).items_center().fill(white(0.08)).gap(10.0)
            .child(icon(&icons::SEARCH, 20.0).color(c(0xD8D8D8)))
            .child(label(typed, 18.0, 500.0, if s.query.text.is_empty() { white(0.5) } else { Color::WHITE }).truncate().shrink()))
        .child(grid).child(actions);
    let width = 12.0 * 52.0 + 11.0 * 8.0 + 44.0;
    el().key("tv-keys-wrap").pin(Some(((w - width) / 2.0).max(0.0)), None, None, Some(24.0)).child(panel.tv_scope())
}

const WAVES_WGSL: &str = r#"
fn bayer2(a0: vec2<f32>) -> f32 { let a = floor(a0); return fract(a.x / 2.0 + a.y * a.y * 0.75); }
fn bayer8(a: vec2<f32>) -> f32 { return bayer2(0.25 * a) * 0.0625 + bayer2(0.5 * a) * 0.25 + bayer2(a); }
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let view = u_rune.size * u_rune.scale;
    let xy = in.uv * view;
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
    let down = xy.y / view.y;
    return rune_from_srgb(vec4<f32>(ink.rgb * u_rune.params[0].y * (1.0 - 0.6 * smoothstep(0.25, 1.0, down)), 1.0));
}
"#;

/// `JASKTV_WAVES` (off, still, clock or live) overrides the Background setting, for measuring.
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

thread_local! { static WAVES: ShaderSpec = ShaderSpec::new(WAVES_WGSL); }

/// The desktop app's moving background: dithered waves in four tones of the current art's colour.
fn waves(s: &State) -> El {
    let mode = s.waves_mode();
    if mode == "off" { return el().key("waves").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(Color::BLACK); }
    let shader = WAVES.with(|spec| ElementShader::new(spec));
    let shader = if mode == "clock" { shader.with_clock().uniform_f32(-1.0) } else { shader.live_f32(&s.waves_time) };
    let gain = if s.dest.is_live_page() || s.dest == Dest::Library || s.dest == Dest::Server || s.dest == Dest::Settings || !s.open.is_empty() { 0.42 } else { 0.72 };
    let shader = shader.uniform_f32(gain).uniform_f32(0.0).uniform_f32(0.0)
        .live_vec4(&s.inks[0]).live_vec4(&s.inks[1]).live_vec4(&s.inks[2]).live_vec4(&s.inks[3]);
    el().key("waves").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(Color::BLACK).shader(shader)
}

/// The open dropdown, under its button.
fn menu(s: &State, m: &'static str) -> El {
    let dest_i = s.dest.home_index().unwrap_or(0);
    let slot = s.filter_slot();
    let options: Vec<(String, bool)> = match m {
        "sort" => SORTS.iter().enumerate().map(|(i, l)| (l.to_string(), s.cur_sort() == i as u8)).collect(),
        _ => std::iter::once(("All genres".to_string(), s.cur_genre().is_none()))
            .chain(genres(s).into_iter().map(|g| { let on = s.cur_genre() == Some(&g); (g, on) })).collect(),
    };
    glass(col().key(format!("menu-{m}")).anchored(format!("dd-{m}"), Side::Bottom, Align::Start, 6.0).w(220.0).padding(6.0).radius(14.0), 24.0, 0.86).border(1.0, white(0.14)).box_shadow(rune::Shadow::core_animation(0.0, 10.0, 15.0, black(0.45)))
        .children(options.into_iter().enumerate().map(move |(i, (l, on))| {
            row().key(format!("opt-{m}-{i}")).w_full().h(34.0).px(12.0).radius(9.0).items_center().cursor(Cursor::Pointer)
                .fill(if on { white(0.14) } else { white(0.0) }).hover_fill(white(0.1))
                .tv().on_press(move |s: &mut State| {
                    if m == "sort" { s.sorts[slot] = i as u8; }
                    else { s.genres[slot] = if i == 0 { None } else { genres(s).get(i - 1).cloned() }; }
                    s.menu = None;
                })
                .child(label(l, 13.0, if on { 600.0 } else { 500.0 }, Color::WHITE))
        }))
}

const SORTS: [&str; 4] = ["Recently added", "A–Z", "Newest", "Top rated"];

/// The cards the genre and sort apply to: your server's films or shows on a home, else the library.
fn filterable(s: &State) -> Vec<Card> {
    match s.dest.home_index() {
        Some(i) if s.scope[i] == 1 => s.owned_cards(i).iter().filter(|c| c.show == (i == 1)).cloned().collect(),
        _ => s.library.as_ref().map(|l| l.owned.iter().filter(|c| match s.lib_type { 1 => !c.show, 2 => c.show, _ => true }).cloned().collect()).unwrap_or_default(),
    }
}

/// Their genres, most common first.
fn genres(s: &State) -> Vec<String> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for g in filterable(s).iter().flat_map(|c| c.genres.clone()) {
        match counts.iter_mut().find(|(n, _)| *n == g) { Some((_, k)) => *k += 1, None => counts.push((g, 1)) }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1));
    counts.into_iter().map(|(g, _)| g).collect()
}

/// Filtered by genre and sorted, as the dropdowns say.
fn sorted(s: &State, mut cards: Vec<Card>) -> Vec<Card> {
    if let Some(g) = s.cur_genre() { let g = g.to_string(); cards.retain(|c| c.genres.contains(&g)); }
    match s.cur_sort() {
        1 => cards.sort_by_key(|c| c.title.to_lowercase()),
        2 => cards.sort_by_key(|c| -c.year.unwrap_or(0)),
        3 => cards.sort_by(|a, b| b.rating.unwrap_or(0.0).total_cmp(&a.rating.unwrap_or(0.0))),
        _ => cards.sort_by_key(|c| -c.added),
    }
    cards
}

/// A chip that opens a dropdown.
fn dropdown(s: &State, m: &'static str, text_: String) -> El {
    let open = s.menu == Some(m);
    row().key(format!("dd-{m}")).h(32.0).pl(14.0).pr(10.0).gap(4.0).radius(16.0).items_center().cursor(Cursor::Pointer)
        .fill(if open { white(0.2) } else { white(0.1) }).hover_fill(white(0.18))
        .tv().on_press(move |s: &mut State| s.menu = if s.menu == Some(m) { None } else { Some(m) })
        .child(label(text_, 13.0, 600.0, Color::WHITE)).child(label("▾", 11.0, 600.0, white(0.8)))
}

fn message(m: &str) -> El {
    col().w_full().h(600.0).center().child(label(m, 16.0, 400.0, c(DIM)))
}

// ---- sidebar --------------------------------------------------------------------------------------------------

const SEARCH_H: f32 = 42.0;
const WATCH_H: f32 = 58.0;
const SERVER_H: f32 = 52.0;

#[cfg_attr(target_os = "android", allow(dead_code))]
fn sidebar(s: &State, h: f32) -> El {
    const LOGO: f32 = 22.0;
    const NAV: f32 = 44.0;
    const SETTINGS: f32 = 44.0;
    const HEADING: f32 = 40.0;
    const SPACE: f32 = 4.0;
    let fixed = 2.0 * GAP + LOGO + SEARCH_H + Dest::ALL.len() as f32 * (NAV + SPACE) + SETTINGS + SPACE + SERVER_H;
    // Give up the decorative space first on a short window at high zoom.
    let pad = ((h - fixed - HEADING) / 4.0).clamp(0.0, 22.0);
    let search_gap = pad.min(18.0);
    let room = h - fixed - 3.0 * pad - search_gap;
    let mut bar = glass(col().key("sidebar").pin(Some(GAP), Some(GAP), None, Some(GAP)).w(page_start() - GAP).radius(24.0), 48.0, 0.42)
        .gradient(white(0.09), white(0.03))
        .border_gradient(1.0, white(0.38), white(0.12)).px(14.0).py(pad)
        // The wordmark: the icon fits its 128-wide box, centred, so the 22-high strip shows all of it.
        .child(el().w_full().h(LOGO).clip_corners([0.0; 4])
            .child(icon(&icons::WORDMARK, 128.0).color(c(0xF4F4F4)).pin(Some(10.0), Some(-53.0), None, None)))
        .child(el().h(pad))
        .child(search_field(s))
        .child(el().h(search_gap));
    for (i, d) in Dest::ALL.iter().copied().enumerate() {
        let selected = d == s.dest && s.searched.is_empty() && s.open.is_empty();
        // Media server greyed out when no server catalogue is available.
        let greyed = d == Dest::Library && !s.library_available();
        let ic = match d { Dest::Home => &icons::HOME, Dest::Movies => &icons::MOVIE, Dest::Shows => &icons::TV, Dest::Live => &icons::LIVE, Dest::Sports => &icons::SPORT, Dest::Library => &icons::LIBRARY, Dest::Server => &icons::SERVER, Dest::Settings => &icons::GEAR };
        let mut nav = row().key(format!("nav-{i}")).w_full().h(NAV).radius(14.0).px(12.0).gap(12.0).items_center()
            .fill(if selected { white(0.17) } else { white(0.0) })
            .hover_fill(if greyed { white(0.0) } else if selected { white(0.17) } else { white(0.08) })
            .cursor(if greyed { Cursor::Default } else { Cursor::Pointer })
            .help(if greyed { "No media server available".to_string() } else { format!("Ctrl+{}", i + 1) })
            .child(icon(ic, 20.0).color(if greyed { white(0.35) } else if selected { Color::WHITE } else { c(0xB0B0B0) }))
            .child(label(d.label(), 14.0, if selected { 600.0 } else { 500.0 }, if greyed { white(0.4) } else if selected { Color::WHITE } else { c(0xC8C8C8) }));
        if !greyed {
            nav = nav.tv().on_press(move |s: &mut State, tx: &mut Tx| s.select(d, tx));
        }
        bar = bar.child(nav).child(el().h(SPACE));
    }
    // Devices lives at the foot of the sidebar, beside the server indicator (below).
    // Only the gaps between rows count. Put the overflow link in the heading so it never costs a row.
    if !s.watching.is_empty() {
        let fits = ((room - HEADING + SPACE) / (WATCH_H + SPACE)).floor().max(0.0) as usize;
        let mut heading = row().w_full().h(HEADING).pl(12.0).items_center().justify_between()
            .child(label("KEEP WATCHING", 11.0, 600.0, white(0.55)));
        if s.watching.len() > fits {
            let more = s.watching.len() - fits;
            heading = heading.child(el().key("watching-more").h(28.0).px(10.0).radius(14.0).center()
                .fill(white(0.08)).hover_fill(white(0.16)).cursor(Cursor::Pointer).focus_ring(2.0, 1.0, Color::WHITE)
                .help("Continue watching on Home").focusable(true).press_on_return()
                .tv().on_press(move |s: &mut State, tx: &mut Tx| {
                    s.select(Dest::Home, tx);
                    tx.scroll_into_view_in("home-continue", format!("home-cont-{fits}"));
                })
                .child(label(format!("{more} more"), 12.0, 600.0, c(0xE8E8E8))));
        }
        bar = bar.child(heading);
        for (i, w) in s.watching.iter().take(fits).enumerate() {
            if i > 0 { bar = bar.child(el().h(SPACE)); }
            bar = bar.child(keep_watching_row(s, w, i));
        }
    }
    let on = s.dest == Dest::Settings && s.searched.is_empty() && s.open.is_empty();
    bar.child(el().grow(1.0))
        .child(row().key("nav-settings").w_full().h(SETTINGS).radius(14.0).px(12.0).gap(12.0).items_center()
            .fill(if on { white(0.17) } else { white(0.0) }).hover_fill(if on { white(0.17) } else { white(0.08) }).cursor(Cursor::Pointer)
            .help("Ctrl+,").tv().on_press(|s: &mut State, tx: &mut Tx| s.select(Dest::Settings, tx))
            .child(icon(&icons::GEAR, 22.0).color(if on { Color::WHITE } else { c(0xB0B0B0) }))
            .child(label("Settings", 14.0, if on { 600.0 } else { 500.0 }, if on { Color::WHITE } else { c(0xC8C8C8) })))
        .child(el().h(SPACE))
        .child({
            let mut bottom = row().w_full().gap(8.0).items_center().child(server_row(s));
            #[cfg(engine)]
            if net::embedded() {
                bottom = bottom.child(el().key("nav-devices").size(44.0, 44.0).radius(14.0).center()
                    .fill(white(0.08)).hover_fill(white(0.16)).cursor(Cursor::Pointer).help("Devices")
                    .focusable(true).press_on_return().tv().on_press(|s: &mut State| crate::devices::show(s, None))
                    .child(icon(&icons::TV, 20.0).color(white(0.85))));
            }
            bottom
        })
}

/// Android's bars, as the Compose app has them. On a TV or wide screen: the wordmark, a glass pill of tabs with
/// search beside it, and Devices and Settings on the right, across the top. On an upright phone: the wordmark, search
/// and the buttons along the top, and the tabs in a pill along the bottom.
#[cfg(target_os = "android")]
fn bars(s: &State, w: f32, root: El) -> El {
    let small = compact();
    let on = |d: Dest| d == s.dest && s.searched.is_empty() && s.open.is_empty();
    let mut tabs = glass(row().key("tabs").h(54.0).radius(27.0).padding(4.0).gap(2.0).items_center(), 36.0, 0.42)
        .gradient(white(0.09), white(0.03)).border_gradient(1.0, white(0.38), white(0.12));
    for (i, d) in Dest::ALL.iter().copied().enumerate() {
        let sel = on(d);
        let ic = match d { Dest::Home => &icons::HOME, Dest::Movies => &icons::MOVIE, Dest::Shows => &icons::TV, Dest::Live => &icons::LIVE, Dest::Sports => &icons::SPORT, Dest::Library => &icons::LIBRARY, Dest::Server => &icons::SERVER, Dest::Settings => &icons::GEAR };
        let tab = row().key(format!("nav-{i}")).h(46.0).radius(23.0).gap(8.0).center()
            .fill(if sel { white(0.19) } else { white(0.0) }).hover_fill(if sel { white(0.19) } else { white(0.1) })
            .cursor(Cursor::Pointer).help(d.label())
            .tv().on_press(move |s: &mut State, tx: &mut Tx| s.select(d, tx))
            .child(icon(ic, 22.0).color(if sel { Color::WHITE } else { c(0xB0B0B0) }));
        // Icons only, as in the Compose app: four labels, search and the buttons don't fit across a TV.
        tabs = tabs.child(if small { tab.grow(1.0) } else { tab.w(66.0) });
    }
    let wordmark = el().w(128.0).h(22.0).shrink().clip_corners([0.0; 4])
        .child(icon(&icons::WORDMARK, 128.0).color(c(0xF4F4F4)).pin(Some(0.0), Some(-53.0), None, None));
    let size = if small { 42.0 } else { 48.0 };
    let mut buttons = row().gap(10.0).items_center();
    #[cfg(engine)]
    if net::embedded() {
        buttons = buttons.child(glass_circle(&icons::TV, "Devices", size).key("nav-devices").tv().on_press(|s: &mut State| crate::devices::show(s, None)));
    }
    let settings = glass_circle(&icons::GEAR, "Settings", size).key("nav-settings")
        .tv().on_press(|s: &mut State, tx: &mut Tx| s.select(Dest::Settings, tx));
    buttons = buttons.child(if on(Dest::Settings) { settings.border(2.0, white(0.7)) } else { settings });
    let inset = page_start() + 16.0;
    // Search takes what's left across a narrow screen (a phone on its side), up to 260.
    let search_w = (w - 2.0 * inset - 128.0 - (Dest::ALL.len() as f32 * 66.0 + 14.0) - 2.0 * size - 10.0 - 6.0 * 14.0).clamp(150.0, 260.0);
    if small {
        root.child(row().key("header").pin(Some(inset), Some(0.0), Some(inset), None).h(header()).gap(12.0).items_center()
                .child(wordmark.w(96.0)).child(el().grow(1.0).shrink().child(search_field(s))).child(buttons))
            .child(el().key("foot-shade").pin(Some(0.0), None, Some(0.0), Some(0.0)).h(foot() + 24.0).gradient(black(0.0), black(0.7)))
            .child(el().pin(Some(inset), None, Some(inset), Some(12.0)).child(tabs.w_full()))
    } else {
        root.child(row().key("header").pin(Some(inset), Some(0.0), Some(inset), None).h(header()).gap(14.0).items_center()
            .child(wordmark).child(el().grow(1.0))
            .child(tabs).child(el().w(search_w).child(search_field(s)))
            .child(el().grow(1.0)).child(buttons))
    }
}

/// On Android the home page carries what the desktop's sidebar lists: the titles you're partway through, as a row.
#[cfg(target_os = "android")]
fn keep_watching_shelf(s: &State, i: usize) -> El {
    let list: Vec<&Watching> = s.watching.iter().filter(|w| w.card.show == (i == 1)).collect();
    if list.is_empty() { return el(); }
    let line = format!("line-{i}-watching");
    let cards = list.iter().enumerate().map(|(n, w)| watching_card(s, w, n, &line)).collect();
    col().key(line.clone()).w_full().gap(12.0)
        .child(section_title("Keep watching").pl(page_start() + 16.0).pt(10.0))
        .child(carousel(s, format!("watching-{i}"), cards))
}

fn watching_card(s: &State, w: &Watching, n: usize, line: &str) -> El {
    const W: f32 = 240.0;
    let h = W * 9.0 / 16.0;
    // Finished the last episode? Core's row then points at the next unfinished one (up_next/new_episode):
    // say so on the still (badge + play button), identify that episode in the detail line, and keep the
    // status line for how far into it you are ("Not started", or the time left if it's partly watched).
    let status = if w.up_next || w.new_episode {
        Some(w.left.clone().unwrap_or_else(|| "Not started".into()))
    } else {
        w.left.clone()
    };
    let detail = [w.detail.clone(), w.episode_name.clone()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    // Episode-grained row, episode-grained art: core's watching `art` is the resume/next episode's still
    // (falling back to the show backdrop, then poster; a film's art is its backdrop). w500 suits both.
    let mut img = art(
        s,
        w.art
            .as_deref()
            .or(w.card.backdrop.as_deref())
            .or(w.card.poster.as_deref()),
        "w500",
        el().w(W)
            .h(h)
            .radius(10.0)
            .clip_rounded(10.0)
            .fill(c(0x26231F)),
    );
    if w.progress > 0.0 {
        img = img.child(
            el().pin(Some(0.0), None, Some(0.0), Some(0.0))
                .h(4.0)
                .fill(white(0.24))
                .child(
                    el().h_full()
                        .w(W * (w.progress as f32).clamp(0.0, 1.0))
                        .fill(Color::WHITE),
                ),
        );
    }
    if w.up_next || w.new_episode {
        let badge = if w.new_episode {
            "New episode"
        } else {
            "Up next"
        };
        img = img.child(
            el().pin(Some(8.0), Some(8.0), None, None)
                .h(20.0)
                .px(8.0)
                .radius(10.0)
                .center()
                .fill(white(0.92))
                .child(label(badge, 10.0, 700.0, Color::BLACK)),
        );
    }
    let play_item = w.play.as_ref().map(|play| {
        let mut play = play.clone();
        stamp_identity(&mut play, &w.card, w.season.zip(w.episode));
        play
    });
    let item = w.clone();
    let open = col()
        .key(format!("watching-{n}"))
        .w(W)
        .gap(3.0)
        .cursor(Cursor::Pointer)
        .on_hover_change(hover(&w.card))
        .tv_follow(&w.card, Some(line), &format!("watching-{n}"))
        .help("Open title")
        .tv()
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if item.card.tmdb.is_none() {
                if let Some(mut play) = item.play.clone() {
                    stamp_identity(&mut play, &item.card, item.season.zip(item.episode));
                    s.play(play.clone(), play.next);
                    return;
                }
            }
            s.open_card(item.card.clone(), tx);
        })
        .child(img)
        .child(
            label(w.name.clone(), 15.0, 600.0, c(INK))
                .wrap()
                .max_lines(2)
                .pt(5.0),
        )
        .child(label(detail, 12.0, 400.0, c(DIM)).truncate().h(17.0))
        .child(
            label(status.unwrap_or_default(), 11.0, 500.0, c(0xDADADA))
                .truncate()
                .h(16.0),
        );
    let mut card = el().w(W).child(open);
    if let Some(play) = play_item {
        // Sibling overlay (like the remove ✕ below), pinned over the still's bottom-right corner:
        // plays the resume/next episode directly instead of opening the title page.
        card = card.child(
            el().key(format!("watching-play-{n}"))
                .pin(None, Some(h - 44.0), Some(8.0), None)
                .size(36.0, 36.0)
                .radius(18.0)
                .center()
                .fill(black(0.55))
                .hover_fill(black(0.8))
                .cursor(Cursor::Pointer)
                .help(if w.up_next {
                    "Play next episode"
                } else {
                    "Resume"
                })
                .focusable(true)
                .press_on_return()
                .tv()
                .on_press(move |s: &mut State| s.play(play.clone(), play.next.clone()))
                .child(icon(&icons::PLAY, 16.0).color(Color::WHITE)),
        );
    }
    if !w.identity.is_empty() {
        let target = w.clone();
        card = card.child(
            el().key(format!("remove-watching-{n}"))
                .pin(None, Some(7.0), Some(7.0), None)
                .size(30.0, 30.0)
                .radius(15.0)
                .fill(black(0.65))
                .hover_fill(black(0.85))
                .center()
                .cursor(Cursor::Pointer)
                .help("Remove from Continue watching")
                .focusable(true)
                .press_on_return()
                .on_press(move |s: &mut State| s.remove_watching(target.clone()))
                .child(icon(&icons::CLOSE, 15.0).color(Color::WHITE)),
        );
    }
    card
}

fn watchlist_card(s: &State, card: &Card, n: usize) -> El {
    const W: f32 = 138.0;
    let progress = card.activity.as_ref().filter(|a| a.progress > 0.0 && !a.completed).map(|a| a.progress);
    // The link to Continue Watching: an in-progress show's poster keeps the title's identity, with
    // the resume episode's still as a small inset (only when it isn't just the backdrop/poster again).
    let still = if card.show {
        card.activity.as_ref().and_then(|a| a.art.as_deref())
            .filter(|x| !x.is_empty() && Some(*x) != card.backdrop.as_ref().map(|b| b.as_str()) && Some(*x) != card.poster.as_ref().map(|b| b.as_str()))
            .filter(|_| progress.is_some())
            .map(str::to_string)
    } else { None };
    let (detail, status) = match &card.activity {
        Some(a) if a.completed => (a.detail.clone().filter(|d| !d.is_empty()).or_else(|| card.year.map(|y| y.to_string())).unwrap_or_default(), if card.show { "Caught up".into() } else { "Watched".into() }),
        Some(a) => (a.detail.clone().filter(|d| !d.is_empty()).or_else(|| card.year.map(|y| y.to_string())).unwrap_or_default(), if a.new_episode { "New episode".into() } else if a.up_next { "Up next".into() } else { a.left.clone().unwrap_or_else(|| "In progress".into()) }),
        None => (card.year.map(|y| y.to_string()).unwrap_or_default(), "Not started".into()),
    };
    media_card(s, card, W, format!("watchlist-{n}"), Some("watchlist"), CardOpts {
        wide: false, below: true, scale: 1.03,
        adorn: Adorn { progress, ..Adorn::default() },
        caption: Some((detail, status)), still,
    })
}

fn search_field(s: &State) -> El {
    #[cfg(target_os = "android")]
    if on_tv() {
        let typed = if s.query.text.is_empty() {
            match s.dest {
                Dest::Sports => "Find sports channels".to_string(),
                Dest::Live => "Find channels".to_string(),
                _ => "Search".to_string(),
            }
        } else {
            s.query.text.clone()
        };
        return row()
            .key("search")
            .w_full()
            .h(SEARCH_H)
            .radius(21.0)
            .px(14.0)
            .gap(9.0)
            .items_center()
            .fill(white(0.07))
            .hover_fill(white(0.16))
            .border(1.0, white(0.1))
            .cursor(Cursor::Pointer)
            .tv()
            .on_press(|s: &mut State| s.tv_keys = true)
            .child(icon(&icons::SEARCH, 18.0).color(c(0xD8D8D8)))
            .child(
                label(
                    typed,
                    14.0,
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
    // Both live destinations drive the channel search from this box, so say so on Sports too.
    let placeholder = match s.dest {
        Dest::Sports => "Find sports channels",
        Dest::Live => "Find channels",
        _ => "Search",
    };
    let field = text_input(&s.query, TextStyle::new(14.0, 400.0))
        .key("search")
        .label(placeholder)
        .placeholder(placeholder, c(0xA8A8A8))
        .color(c(0xF5F5F5))
        .grow(1.0)
        .shrink()
        .on_edit(|s: &mut State| &mut s.query);
    let mut r = row()
        .w_full()
        .h(SEARCH_H)
        .radius(21.0)
        .px(14.0)
        .gap(9.0)
        .items_center()
        .fill(white(0.07))
        .hover_fill(white(0.1))
        .border(1.0, white(0.1))
        .cursor(Cursor::Text)
        .child(icon(&icons::SEARCH, 18.0).color(c(0xD8D8D8)))
        .child(field);
    if !s.query.text.is_empty() {
        r = r.child(
            el().size(24.0, 24.0)
                .radius(12.0)
                .center()
                .cursor(Cursor::Pointer)
                .hover_fill(white(0.1))
                .help("Clear search")
                .tv()
                .on_press(|s: &mut State| s.query = rune::TextEdit::new(""))
                .child(icon(&icons::CLOSE, 14.0).color(c(0xD0D0D0))),
        );
    } else if !cfg!(target_os = "android") {
        r = r.child(label("Ctrl+F", 11.0, 400.0, c(0x8A8A8A)));
    }
    r
}

fn keep_watching_row(s: &State, w: &Watching, i: usize) -> El {
    let thumb = art(s, w.art.as_deref().or(w.card.poster.as_deref()), "w300", el().w(64.0).h(36.0).radius(7.0).clip_rounded(7.0).fill(c(0x26231F)))
        .child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(3.0).fill(black(0.45))
            .child(el().h_full().w(64.0 * (w.progress as f32).clamp(0.0, 1.0)).fill(Color::WHITE)));
    let detail = [w.up_next.then(|| "Up next".to_string()), w.detail.clone(), w.episode_name.clone(), w.left.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let item = w.clone();
    // One shared surface for the whole row (thumb + text + play button); the open press and the
    // play press stay on sibling elements inside it, so neither triggers the other.
    let open = row().key(format!("kw-{i}")).grow(1.0).shrink().gap(8.0).items_center().cursor(Cursor::Pointer)
        .on_hover_change(hover(&w.card)).tv_follow(&w.card, None, "")
        .help("Open title")
        .tv().on_press(move |s: &mut State, tx: &mut Tx| {
            if item.card.tmdb.is_none() {
                if let Some(mut play) = item.play.clone() { stamp_identity(&mut play, &item.card, item.season.zip(item.episode)); s.play(play.clone(), play.next); return; }
            }
            s.open_card(item.card.clone(), tx);
        })
        .child(thumb)
        .child(col().grow(1.0).shrink().gap(2.0)
            .child(label(w.name.clone(), 13.0, 500.0, c(0xF2F2F2)).truncate())
            .child(label(detail, 11.0, 400.0, white(0.55)).wrap().max_lines(2)));
    let mut row = row().w_full().h(WATCH_H).radius(12.0).px(6.0).gap(8.0).items_center().hover_fill(white(0.08)).child(open);
    if let Some(play) = &w.play {
        let mut play = play.clone();
        stamp_identity(&mut play, &w.card, w.season.zip(w.episode));
        row = row.child(el().key(format!("kw-play-{i}")).size(30.0, 30.0).radius(15.0).center()
            .fill(white(0.12)).hover_fill(white(0.22)).cursor(Cursor::Pointer)
            .help(if w.up_next { "Play next episode" } else { "Resume" }).tv()
            .on_press(move |s: &mut State| s.play(play.clone(), play.next.clone()))
            .child(icon(&icons::PLAY, 16.0).color(Color::WHITE)));
    }
    row
}

fn server_labels(state: &ServerState) -> (&str, String) {
    match state {
        ServerState::Checking => ("Your server", "Looking…".into()),
        ServerState::Unavailable => ("Your server", "Status unavailable".into()),
        ServerState::Offline => ("No server", "Everything runs on this PC".into()),
        ServerState::Connected(server) => (&server.name, match server.library {
            Some((0, 0)) => "Empty library".into(),
            Some((films, shows)) => if films > 0 && shows > 0 { format!("{films}+{shows} titles") }
                else { format!("{films} film{} · {shows} show{}", if films == 1 { "" } else { "s" }, if shows == 1 { "" } else { "s" }) },
            None => "Connected".into(),
        }),
    }
}

fn server_panel(server: &ServerStatus, w: f32) -> El {
    let service = |up| match up {
        Some(true) => "Online",
        Some(false) => "Unavailable",
        None => "Unknown",
    };
    let route = match server.public {
        Some(false) => "Home network",
        Some(true) => "Public URL",
        None => "Connected",
    };
    let lists = match (server.lists, server.failed) {
        (0, _) => "None yet".into(),
        (n, 0) => format!("{n} cached"),
        (n, failed) => format!("{n} lists · {failed} failed to refresh"),
    };
    let mut panel = col()
        .key("server-panel")
        .pin(Some(page_start() + 10.0), None, None, Some(GAP + 16.0))
        .w((w - page_start() - 32.0).clamp(200.0, 420.0))
        .px(20.0)
        .py(16.0)
        .gap(10.0)
        .radius(18.0)
        .fill(c(0x323234).alpha(0.9))
        .border(1.0, white(0.18))
        .child(label(&server.name, 17.0, 700.0, Color::WHITE).truncate());
    for (name, value) in [
        ("Connection", route),
        ("Prowlarr", service(server.prowlarr)),
        ("TorrServer", service(server.torrserver)),
        ("Provider lists", lists.as_str()),
    ] {
        panel = panel.child(
            row()
                .w_full()
                .gap(10.0)
                .child(label(name, 13.0, 500.0, white(0.6)).grow(1.0).shrink())
                .child(label(value, 13.0, 500.0, Color::WHITE).truncate().shrink()),
        );
    }
    if server.matching.film_summary.is_empty() && server.matching.show_summary.is_empty() {
        return panel;
    }
    panel = panel.child(label("TMDB matching", 13.0, 600.0, white(0.6)));
    for summary in [&server.matching.film_summary, &server.matching.show_summary] {
        if !summary.is_empty() {
            panel = panel.child(label(summary, 13.0, 500.0, Color::WHITE).w_full().wrap());
        }
    }
    panel
}

fn server_row(s: &State) -> El {
    let (name, sub) = server_labels(&s.server);
    // The full device name ("jaskTV server on DESKTOP") truncates in the footer; the host is the useful part.
    let name = name.strip_prefix("jaskTV server on ").or_else(|| name.strip_prefix("jaskTV on ")).unwrap_or(&name).to_string();
    let dot = if matches!(s.server, ServerState::Connected(_)) { c(0x7BD88F) } else { c(0x8A8A8A) };
    row().key("server").grow(1.0).min_w(0.0).h(SERVER_H).radius(14.0).px(6.0).gap(8.0).items_center().hover_fill(white(0.08))
        .on_hover_change(|s: &mut State, over, _| s.server_hover = over)
        .child(el().size(28.0, 28.0)
            .child(el().size(28.0, 28.0).radius(9.0).center().fill(white(0.08)).child(icon(&icons::SERVER, 15.0).color(c(0xD0D0D0))))
            .child(el().absolute(20.0, 20.0).size(11.0, 11.0).radius(5.5).fill(c(0x151517)).center().child(el().size(7.0, 7.0).radius(3.5).fill(dot))))
        .child(col().grow(1.0).shrink().gap(2.0)
            .child(label(name, 13.0, 500.0, c(0xF0F0F0)).truncate())
            .child(label(sub, 11.0, 400.0, white(0.55)).truncate()))
}

// ---- cards ----------------------------------------------------------------------------------------------------

fn badge(t: impl Into<String>) -> El {
    el().px(6.0).py(4.0).radius(6.0).fill(black(0.72)).child(label(t, 11.0, 600.0, Color::WHITE).truncate())
}

/// A poster with the Android app's marks (PosterArt in CanonicalMoviesBrowser.kt): the rank in a frosted circle and
/// the quality (outlined "4K") with the network's logo in a frosted pill, both overhanging the top corners by 6; the
/// score with its TMDB tag and the status as dark chips at the foot; a check when it's on your server. The title
/// under it on two lines.
/// Which of a card's marks to draw. The one constructor (`media_card`) draws them identically
/// wherever they appear — discovery shelves/grids, watchlist rails, Home rows — as Android's
/// PosterArt does; surfaces differ only in which marks they ask for. `overhang` hangs the top
/// badges off the poster's corners (6, the discovery look, with room left above/around) or,
/// negative, sits them just inside (a poster clipped inside a row).
#[derive(Clone, Copy)]
struct Adorn {
    rank: bool,
    chips: bool,
    pill: bool,
    owned: bool,
    overhang: f32,
    progress: Option<f64>,
}
impl Default for Adorn {
    fn default() -> Self { Adorn { rank: true, chips: true, pill: true, owned: true, overhang: 6.0, progress: None } }
}

/// One card, every surface: shape (portrait poster with a caption below, wide art with the title in
/// its foot), adornments, optional detail/status caption lines, and an optional episode-still inset.
/// A portrait with `below: false` returns the bare adorned art (a thumbnail inside a row card).
struct CardOpts {
    wide: bool,
    below: bool,
    scale: f32,
    adorn: Adorn,
    caption: Option<(String, String)>,
    still: Option<String>,
}

/// A card's marks over its art box: TMDB rating + status chips bottom-left, owned ✓ bottom-right,
/// rank circle top-left and the quality/network pill top-right (the top two overhanging by
/// `adorn.overhang`), plus the resume-progress bar along the foot. The one place badges are drawn.
fn adorn_img(s: &State, card: &Card, mut img: El, width: f32, adorn: &Adorn) -> El {
    let o = adorn.overhang;
    if adorn.chips {
        let mut chips = row().pin(Some(5.0), None, Some(5.0), Some(5.0)).gap(3.0).items_center();
        if let Some(r) = card.rating.filter(|r| *r > 0.0) {
            chips = chips.child(row().h(18.0).px(4.0).gap(3.0).radius(5.0).items_center().fill(black(0.7))
                .child(el().h(10.0).px(2.0).radius(2.0).center().fill(c(0x01B4E4)).child(label("TMDB", 7.0, 900.0, Color::BLACK)))
                .child(label(format!("{r:.1}"), 10.0, 500.0, c(0xF2F2F2))));
        }
        if let Some(st) = &card.status {
            chips = chips.child(el().h(18.0).px(5.0).radius(5.0).center().fill(black(0.7)).child(label(st.clone(), 10.0, 500.0, c(0xF2F2F2)).truncate()));
        }
        img = img.child(chips);
    }
    if adorn.owned && (card.owned || card.mine) {
        img = img.child(el().pin(None, None, Some(6.0), Some(6.0)).size(20.0, 20.0).radius(10.0).fill(Color::WHITE).center().help("On your server")
            .child(label("✓", 12.0, 800.0, Color::BLACK)));
    }
    if adorn.rank {
        if let Some(rank) = card.rank {
            img = img.child(frost(el().absolute(-o, -o).size(24.0, 24.0).radius(12.0).center())
                .child(label(rank.to_string(), 12.0, 700.0, Color::WHITE)));
        }
    }
    if adorn.pill {
        let logo = card.network_logo.as_deref().filter(|l| !l.is_empty()).and_then(|l| s.images.loaded(&net::image(l, "w154")));
        if quality(card.quality).is_some() || logo.is_some() {
            let mut pill = frost(row().pin(None, Some(-o), Some(-o), None).h(20.0).px(6.0).gap(5.0).radius(10.0).items_center());
            if let Some(q) = quality(card.quality) {
                pill = pill.child(el().h(12.0).px(3.0).radius(3.0).center().border(1.0, white(0.8)).child(label(q, 9.0, 700.0, Color::WHITE)));
            }
            if let Some(img2) = logo {
                let lw = img2.size().filter(|[_, h]| *h > 0).map(|[w, h]| (w as f32 / h as f32 * 10.0).min(34.0)).unwrap_or(34.0);
                pill = pill.child(el().w(lw).h(10.0).pixels_fit(img2.pixels(), SurfaceFit::Fit).pixels_tint(Color::WHITE));
            }
            img = img.child(pill);
        }
    }
    if let Some(p) = adorn.progress.filter(|p| *p > 0.0) {
        img = img.child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(4.0).fill(white(0.25))
            .child(el().h_full().w(width * (p as f32).clamp(0.0, 1.0)).fill(Color::WHITE)));
    }
    img
}

fn media_card(s: &State, card: &Card, width: f32, key: String, line: Option<&str>, opts: CardOpts) -> El {
    let h = if opts.wide { width * 9.0 / 16.0 } else { width * 1.5 };
    let radius = if opts.wide { 10.0 } else { 8.0 };
    // The art is clipped to its corners; the badges sit in the unclipped box around it, so the
    // top ones can overhang (badges drawn inside the clipped art box get cropped at the corner).
    let art_el = card_art(s, card, opts.wide, el().w(width).h(h).radius(radius).clip_rounded(radius).fill(c(0x26231F)));
    let mut img = el().w(width).h(h).child(art_el);
    if opts.wide {
        let sub = [card.network.clone(), card.status.clone(), card.year.filter(|_| card.network.is_none()).map(|y| y.to_string()), rating(card.rating)]
            .into_iter().flatten().collect::<Vec<_>>().join(" · ");
        img = img.child(el().pin(Some(0.0), Some(h * 0.45), Some(0.0), Some(0.0)).gradient(black(0.0), black(0.8)))
            .child(col().pin(Some(8.0), None, Some(8.0), Some(8.0)).gap(1.0)
                .child(label(card.title.clone(), 14.0, 600.0, c(INK)).truncate())
                .child(label(sub, 11.0, 500.0, c(DIM)).truncate()));
    }
    img = adorn_img(s, card, img, width, &opts.adorn);
    if let Some(still) = opts.still {
        // Lifted clear of the owned ✓ when both sit at the foot-right corner.
        let lift = if opts.adorn.owned && (card.owned || card.mine) { 26.0 } else { 0.0 };
        let thumb = art(s, Some(&still), "w300", el().w(62.0).h(35.0).radius(6.0).clip_rounded(6.0).fill(c(0x26231F)).border(1.0, white(0.35)));
        img = img.child(el().pin(None, None, Some(10.0), Some(6.0 + lift)).child(thumb));
    }
    if !opts.below && !opts.wide { return img; }
    let open = card.clone();
    if opts.wide {
        return el().key(key.clone()).w(width).cursor(Cursor::Pointer).hover_scale(opts.scale).on_hover_change(hover(card)).tv_follow(card, line, &key)
            .tv().on_press(move |s: &mut State, tx: &mut Tx| s.open_card(open.clone(), tx)).child(img);
    }
    let mut col = col().key(key.clone()).w(width).gap(if opts.caption.is_some() { 3.0 } else { 0.0 }).cursor(Cursor::Pointer)
        .hover_scale(opts.scale).on_hover_change(hover(card)).tv_follow(card, line, &key)
        .tv().on_press(move |s: &mut State, tx: &mut Tx| s.open_card(open.clone(), tx))
        .child(img);
    // Room above for the overhanging badges, as discovery posters have always had.
    if opts.adorn.overhang > 0.0 { col = col.pt(opts.adorn.overhang + 1.0); }
    // A captionless title (discovery) keeps a fixed two-line height so one-line titles don't jump
    // against two-line ones below them; a captioned card (watchlist) sizes naturally.
    let title = label(card.title.clone(), 14.0, 600.0, c(INK)).wrap().max_lines(2).pt(5.0);
    col = col.child(if opts.caption.is_some() { title } else { title.h(40.0) });
    if let Some((detail, status)) = opts.caption {
        col = col.child(label(detail, 12.0, 400.0, c(DIM)).truncate().h(17.0))
            .child(label(status, 12.0, 500.0, c(0xDADADA)).truncate().h(17.0));
    }
    col
}

fn poster_card(s: &State, card: &Card, width: f32, key: String, line: Option<&str>) -> El {
    media_card(s, card, width, key, line, CardOpts {
        wide: false, below: true, scale: 1.04, adorn: Adorn::default(), caption: None, still: None,
    })
}

/// A 16:9 card: art, a dark foot, the title and network · status · rating. The wide foot carries
/// the facts as text (no chips or rank circle), but the quality/network pill and owned check draw
/// exactly as on a poster.
fn wide_card(s: &State, card: &Card, width: f32, key: String, progress: Option<f64>, line: Option<&str>) -> El {
    media_card(s, card, width, key, line, CardOpts {
        wide: true, below: false, scale: 1.03,
        adorn: Adorn { rank: false, chips: false, progress, ..Adorn::default() },
        caption: None, still: None,
    })
}

fn section_title(t: &str) -> El { label(t, 20.0, 600.0, c(INK)) }

/// Cards in fixed rows across the page (the "All movies" grid, search, Library).
fn card_grid(s: &State, cards: &[Card], w: f32, key: &str) -> El {
    let (n, _) = grid_columns(w);
    let ahead = lookahead(cards, false, n * 3);
    grid(w, cards.len(), |i, width| ahead(i, poster_card(s, &cards[i], width, format!("{key}-{i}-{}", cards[i].key), None)))
}

/// A long card grid that builds (and so fetches posters for) only the rows near the screen.
fn lazy_grid<F>(key: &str, count: usize, w: f32, card: F) -> El
where F: for<'a> Fn(&'a State, usize) -> Option<&'a Card> + 'static {
    let (n, width) = grid_columns(w);
    let (rows_key, cards_key) = (key.to_string(), key.to_string());
    col().key(key).w_full().growth(GrowthSpec::default()).virtual_rows(count.div_ceil(n), width * 1.5 + 63.0,
        move |_: &State, r| Cow::Owned(format!("{rows_key}-r{r}-{n}")),
        move |s: &State, r| {
            // The virtual grid only builds nearby rows. Queue three more beyond each.
            for j in r * n..((r + 4) * n).min(count) {
                if let Some(url) = card(s, j).and_then(|c| card_image(c, false)) {
                    s.images.request(&s.handle, &url, true);
                }
            }
            grid_row((r * n..(r + 1) * n).filter_map(|j| card(s, j).map(|c| poster_card(s, c, width, format!("{cards_key}-{j}-{}", c.key), None))).collect())
        })
}

// ---- Movies / Shows home ---------------------------------------------------------------------------------------

/// A Movies/Shows page's own content, above the hero (where explore content starts): this type's
/// watchlist, then your server's titles of this type, each a rail with a See all route.
fn personal_sections(s: &State, i: usize, page: El) -> El {
    let mut page = page;
    let want_show = i == 1;
    let kind = if want_show { "shows" } else { "movies" };
    // This type's in-progress / up-next titles first.
    let cont: Vec<&Watching> = s.watching.iter().filter(|w| w.card.show == want_show).collect();
    if !cont.is_empty() {
        let cards: Vec<El> = cont.iter().enumerate().map(|(n, item)| watching_card(s, item, n, &format!("personal-cont-{i}"))).collect();
        page = page.child(section_title(&format!("Continue watching · {kind}")).pl(page_start() + 16.0).pt(10.0))
            .child(carousel(s, format!("personal-cont-{i}"), cards));
    }
    if let Some(lib) = &s.library {
        let mine: Vec<&Card> = lib.watchlist.iter().filter(|c| c.show == want_show).collect();
        if !mine.is_empty() {
            let cards: Vec<El> = mine.iter().enumerate().map(|(n, card)| watchlist_card(s, card, n)).collect();
            page = page.child(section_title(&format!("Your watchlist · {kind}")).pl(page_start() + 16.0).pt(10.0))
                .child(carousel(s, format!("home-wl-{i}"), cards));
        }
    }
    page
}

fn home_page(s: &State, i: usize, w: f32, h: f32) -> El {
    let owned = s.owned_cards(i).iter().filter(|c| c.show == (i == 1)).count();
    if s.scope[i] == 1 {
        let cards = sorted(s, filterable(s));
        let mut page = col().w_full().pt(header() + 8.0).pb(48.0).gap(16.0)
            .child(browse_chips(s, i, owned).pl(page_start() + 16.0));
        if s.server_media_pending(i) {
            page = page.child(label("Loading your media server catalogue…", 15.0, 500.0, c(DIM)).pl(page_start() + 16.0));
        } else if cards.is_empty() {
            let note = if owned > 0 { "No titles match these filters." }
                else if matches!(&s.server, ServerState::Connected(_)) { "No titles of this type on your media server." }
                else { "Your media server is unavailable." };
            page = page.child(label(note, 15.0, 500.0, c(DIM)).pl(page_start() + 16.0));
        }
        return page.child(card_grid(s, &cards, w, &format!("server{i}")));
    }
    let Some(home) = &s.homes[i] else {
        return col().w_full().pt(header() + 8.0).gap(16.0)
            .child(browse_chips(s, i, owned).pl(page_start() + 16.0))
            .child(label("Loading your catalogue…", 15.0, 500.0, c(DIM)).pl(page_start() + 16.0));
    };
    let mut page = col().w_full().pt(header() + 8.0).pb(48.0).gap(12.0)
        .child(browse_chips(s, i, owned).pl(page_start() + 16.0));
    // Personal content first (this type's watchlist and your server's titles of this type);
    // the hero below is where the explore/scraped content begins.
    page = personal_sections(s, i, page);
    if !home.featured.is_empty() { page = page.child(hero(s, home, i, w, h)); }
    #[cfg(target_os = "android")]
    { page = page.child(keep_watching_shelf(s, i)); }
    for (index, shelf) in home.shelves.iter().enumerate() {
        let line = format!("line-{i}-{}", shelf.id);
        let wide = shelf.style == "wide";
        let ahead = lookahead(&shelf.items, wide, (w / if wide { 354.0 } else { 172.0 }).ceil() as usize);
        let cards: Vec<El> = shelf.items.iter().enumerate().map(|(n, card)| ahead(n, if wide {
            wide_card(s, card, 340.0, format!("{}-{n}", shelf.id), None, Some(&line))
        } else { poster_card(s, card, 158.0, format!("{}-{n}", shelf.id), Some(&line)) })).collect();
        // A partially exposed shelf may not yet meet Rune's half-visible threshold.
        // See all only where it routes somewhere meaningful: the server-recent shelf -> server scope.
        let mut shelf_head = row().w_full().items_center().pl(page_start() + 16.0).pt(10.0)
            .child(section_title(&shelf.title).grow(1.0));
        if shelf.id == "server-recent" {
            shelf_head = shelf_head.child(el().key(format!("seeall-{i}-{}", shelf.id)).h(28.0).px(10.0).radius(14.0).center().cursor(Cursor::Pointer)
                .fill(white(0.08)).hover_fill(white(0.16)).tv()
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    s.scope[i] = 1;
                    s.menu = None;
                    if s.server_media_pending(i) { s.load_library(); }
                    tx.scroll_to_y("page", 0.0);
                })
                .child(label("See all", 12.0, 600.0, c(0xD8D8D8))));
        }
        page = page.child(col().key(line).w_full().gap(12.0).child(shelf_head)
            .child(carousel(s, format!("shelf-{i}-{}", shelf.id), cards)
            .on_visible(move |s: &mut State, visible, _| {
                if !visible { return; }
                if let Some(home) = &s.homes[i] {
                    for next in home.shelves.iter().skip(index + 1).take(2) {
                        s.warm_shelf(next);
                    }
                }
            })));
    }
    page
}

/// The catalogue scopes: All (the home landing), your server, or your playlists (with sort/genre,
/// and a playlist selector when more than one playlist is configured).
fn browse_chips(s: &State, i: usize, owned: usize) -> El {
    let scope = s.scope[i];
    let mut r = row().gap(8.0).items_center()
        .child(chip(format!("have-all-{i}"), "All", scope == 0).tv().on_press(move |s: &mut State, tx: &mut Tx| { tx.instant(); s.scope[i] = 0; s.menu = None; tx.scroll_to_y("page", 0.0); }))
        .child(chip(format!("have-server-{i}"), &if s.server_media_pending(i) { "On your server · loading".to_string() } else { format!("On your server  {owned}") }, scope == 1)
            .tv().on_press(move |s: &mut State, tx: &mut Tx| { tx.instant(); s.scope[i] = 1; s.menu = None; if s.server_media_pending(i) { s.load_library(); } tx.scroll_to_y("page", 0.0); }))
;
    if scope != 0 {
        r = r.child(dropdown(s, "sort", SORTS[s.cur_sort() as usize % 4].to_string()))
            .child(dropdown(s, "genre", s.cur_genre().map(str::to_string).unwrap_or_else(|| "All genres".into())));
    }
    // Sticky (transparent, no fill/blur — that band caused lag and read as a stray top element):
    // the hero scrolls away under it while the controls stay anchored.
    el().sticky_top(header() + 2.0).w_full().child(r)
}

/// The hero: the featured title's art across the top, its logo, facts and overview, Details on the right.
fn hero(s: &State, home: &Home, i: usize, w: f32, h: f32) -> El {
    // Grows with the window (the art is 16:9 and full width, so a fixed cap left a thin band at full screen).
    let height = (h * 0.45).clamp(260.0, ((w * 9.0 / 16.0) * 0.8).max(260.0));
    let n = s.hero[i] % home.featured.len();
    let card = &home.featured[n];
    // Full width at its own aspect, from the top: the hero crops the bottom of the art, never the top.
    let backdrop = hero_art(s, card.backdrop.as_deref().or(card.poster.as_deref()), w)
        .key(format!("hero-art-{}", card.key)).transition(rune::Transition::opacity());
    let facts = [card.rank.map(|r| format!("#{r} this week")), card.year.map(|y| y.to_string()), card.network.clone(), card.status.clone(),
        rating(card.rating), quality(card.quality).map(String::from)].into_iter().flatten().collect::<Vec<_>>().join("  ·  ");
    let mut text_block = col().max_w(600.0f32.min(w - 48.0)).child(title_art(s, card.logo.as_deref(), &card.title, (w - 64.0).clamp(200.0, 440.0), 130.0)).child(el().h(10.0));
    if !facts.is_empty() { text_block = text_block.child(label(facts, 14.0, 500.0, c(0xC9C5C0)).truncate()); }
    if let Some(o) = &card.overview { text_block = text_block.child(label(o.clone(), 14.0, 400.0, c(0xDADADA)).wrap().max_lines(3).pt(12.0)); }
    let open = card.clone();
    let details = row().key("hero-details").on_hover_change(hover(card)).tv_follow(card, None, "hero-details").h(52.0).px(26.0).gap(6.0).radius(26.0).items_center().cursor(Cursor::Pointer)
        .backdrop_blur(20.0).fill(white(0.16)).border_gradient(1.0, white(0.42), white(0.12)).hover_fill(white(0.24))
        .tv().on_press(move |s: &mut State, tx: &mut Tx| s.open_card(open.clone(), tx))
        .child(icon(&icons::INFO, 22.0).color(Color::WHITE)).child(label("Details", 14.0, 600.0, Color::WHITE));
    let dots = row().gap(6.0).items_center().children((0..home.featured.len()).map(|d| {
        let sz = if d == n { 7.0 } else { 5.0 };
        el().key(format!("dot-{d}")).size(sz, sz).radius(sz / 2.0).fill(if d == n { Color::WHITE } else { white(0.4) })
            .cursor(Cursor::Pointer).tv().on_press(move |s: &mut State, tx: &mut Tx| { s.hero[i] = d; s.hero_at = s.clock; tx.animated(); })
    }));
    el().key(format!("hero-{i}")).w_full().h(height + 24.0)
        .child(hero_wash(height + 24.0))
        // The art and its shades fade out together over the lower 45%, so nothing ends in a line on the page.
        .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .mask_linear(std::f32::consts::PI, [(0.0, 1.0), (0.55, 1.0), (0.8, 0.55), (1.0, 0.0)])
            .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(backdrop))
            .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, black(0.75)), (0.35, black(0.45)), (0.7, black(0.0))]))
            .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .linear_gradient(std::f32::consts::PI, [(0.0, c(CANVAS)), (0.30, c(CANVAS).alpha(0.0)), (1.0, c(CANVAS).alpha(0.0))])))
        .child(el().pin(Some(page_start()), Some(0.0), Some(0.0), Some(24.0)).tv().on_press(move |s: &mut State, tx: &mut Tx| {
            let card = s.homes[i].as_ref().and_then(|h| h.featured.get(s.hero[i] % h.featured.len().max(1)).cloned());
            if let Some(c) = card { s.open_card(c, tx); }
        }))
        .child(row().pin(Some(page_start() + 44.0), None, Some(44.0), Some(24.0 + 36.0)).items_end().gap(32.0)
            .child(text_block.grow(1.0).shrink()).child(details))
        .child(dots.pin(Some(page_start() + 44.0), None, None, Some(24.0 + 14.0)))
}

/// The title's logo art (left-aligned, at its own shape), or its name until the logo loads.
fn title_art(s: &State, logo: Option<&str>, name: &str, max_w: f32, max_h: f32) -> El {
    if let Some(img) = logo.and_then(|l| s.images.get(&s.handle, &net::image(l, "w500"))) {
        if let Some([iw, ih]) = img.size() {
            let ratio = iw as f32 / ih.max(1) as f32;
            let (mut lw, mut lh) = (max_h * ratio, max_h);
            if lw > max_w { lw = max_w; lh = max_w / ratio; }
            return el().size(lw, lh).pixels_fit(img.pixels(), SurfaceFit::Fit);
        }
    }
    label(name.to_string(), 44.0, 800.0, Color::WHITE).wrap().max_lines(2).max_w(max_w)
}

fn pill(t: &str, i: &'static rune::Icon, primary: bool) -> El {
    let (bg, fg) = if primary { (Color::WHITE, Color::BLACK) } else { (white(0.16), Color::WHITE) };
    row().h(46.0).px(22.0).gap(8.0).radius(23.0).items_center().fill(bg).cursor(Cursor::Pointer)
        .hover_brightness(if primary { 0.9 } else { 1.25 }).border(1.0, if primary { white(0.0) } else { white(0.25) })
        .child(icon(i, 18.0).color(fg)).child(label(t, 15.0, 600.0, fg))
}

// ---- search, Library ---------------------------------------------------------------------------------------------

fn search_page(s: &State, w: f32) -> El {
    let q = s.query.text.trim().to_string();
    let mut page = col().w_full().pt(header() + 8.0).pb(40.0).gap(14.0).child(section_title(&format!("Results for “{q}”")).pl(page_start() + 16.0));
    // Scope and type filters over the merged results (availability flags ride on each card).
    let filtered: Vec<Card> = s.results.as_ref().map(|r| r.iter().filter(|c| {
        (s.search_scope == 0 || (s.search_scope == 1 && c.owned) || (s.search_scope == 2 && c.playlists))
            && (s.search_type == 0 || (s.search_type == 1 && !c.show) || (s.search_type == 2 && c.show))
    }).cloned().collect()).unwrap_or_default();
    let chips = row().gap(8.0).items_center().pl(page_start() + 16.0)
        .child(chip("search-scope-all".into(), "All sources", s.search_scope == 0).tv().on_press(|s: &mut State| s.search_scope = 0))
        .child(chip("search-scope-server".into(), "On your server", s.search_scope == 1).tv().on_press(|s: &mut State| s.search_scope = 1))
        .child(chip("search-scope-playlists".into(), "Playlists", s.search_scope == 2).tv().on_press(|s: &mut State| s.search_scope = 2))
        .child(el().w(8.0))
        .child(chip("search-type-all".into(), "All", s.search_type == 0).tv().on_press(|s: &mut State| s.search_type = 0))
        .child(chip("search-type-movies".into(), "Movies", s.search_type == 1).tv().on_press(|s: &mut State| s.search_type = 1))
        .child(chip("search-type-shows".into(), "Shows", s.search_type == 2).tv().on_press(|s: &mut State| s.search_type = 2));
    page = page.child(chips);
    match &s.results {
        None => page = page.child(label("Searching…", 14.0, 400.0, c(DIM)).pl(page_start() + 16.0)),
        Some(r) if r.is_empty() => page = page.child(label(format!("Nothing matches “{q}”"), 14.0, 400.0, c(DIM)).pl(page_start() + 16.0)),
        Some(_) if filtered.is_empty() => page = page.child(label("Nothing matches these filters.", 14.0, 400.0, c(DIM)).pl(page_start() + 16.0)),
        Some(_) => page = page.child(card_grid(s, &filtered, w, "search")),
    }
    page
}

/// Home: the personal landing — resume, your list, and what your server recently gained.
/// (Library keeps the full dashboard; Home is the quick-pick surface.)
/// Home's Continue Watching row: a wide surface (still, identity, status, play) that uses the
/// column width instead of leaving a carousel's right half empty when only a few items exist.
fn home_continue_row(s: &State, w: &Watching, i: usize) -> El {
    let status = if w.new_episode { "New episode".to_string() }
        else if w.up_next { w.left.clone().unwrap_or_else(|| "Not started".into()) }
        else { w.left.clone().unwrap_or_default() };
    let detail = [w.detail.clone(), w.episode_name.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let mut thumb = art(s, w.art.as_deref().or(w.card.backdrop.as_deref()).or(w.card.poster.as_deref()), "w500",
        el().w(176.0).h(99.0).radius(10.0).clip_rounded(10.0).fill(c(0x26231F)));
    if w.progress > 0.0 {
        thumb = thumb.child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(4.0).fill(white(0.24))
            .child(el().h_full().w(208.0 * (w.progress as f32).clamp(0.0, 1.0)).fill(Color::WHITE)));
    }
    if w.up_next || w.new_episode {
        let badge = if w.new_episode { "New episode" } else { "Up next" };
        thumb = thumb.child(el().pin(Some(8.0), Some(8.0), None, None).h(20.0).px(8.0).radius(10.0).center().fill(white(0.92))
            .child(label(badge, 10.0, 700.0, Color::BLACK)));
    }
    let mut thumb_box = el().size(208.0, 117.0).child(thumb);
    if !w.identity.is_empty() {
        let target = w.clone();
        thumb_box = thumb_box.child(el().key(format!("home-remove-{i}")).pin(None, Some(6.0), Some(6.0), None)
            .size(26.0, 26.0).radius(13.0).fill(black(0.6)).hover_fill(black(0.85)).center()
            .cursor(Cursor::Pointer).help("Remove from Continue watching").focusable(true).press_on_return()
            .on_press(move |s: &mut State| s.remove_watching(target.clone()))
            .child(icon(&icons::CLOSE, 13.0).color(Color::WHITE)));
    }
    let item = w.clone();
    let open = row().key(format!("home-cont-{i}")).grow(1.0).shrink().gap(14.0).items_center().cursor(Cursor::Pointer)
        .on_hover_change(hover(&w.card)).tv_follow(&w.card, Some("home-continue"), &format!("home-cont-{i}"))
        .help("Open title").tv().on_press(move |s: &mut State, tx: &mut Tx| {
            if item.card.tmdb.is_none() {
                if let Some(mut play) = item.play.clone() { stamp_identity(&mut play, &item.card, item.season.zip(item.episode)); s.play(play.clone(), play.next); return; }
            }
            s.open_card(item.card.clone(), tx);
        })
        .child(thumb_box)
        .child(col().grow(1.0).shrink().gap(3.0)
            .child(label(w.name.clone(), 17.0, 600.0, c(INK)).truncate())
            .child(label(detail, 13.0, 400.0, c(DIM)).truncate())
            .child(label(status, 12.0, 500.0, c(0xDADADA)).truncate()));
    let mut row = row().w_full().h(132.0).radius(14.0).px(10.0).gap(10.0).items_center().fill(white(0.04)).hover_fill(white(0.09)).child(open);
    if let Some(play) = &w.play {
        let mut play = play.clone();
        stamp_identity(&mut play, &w.card, w.season.zip(w.episode));
        row = row.child(el().key(format!("home-play-{i}")).size(42.0, 42.0).radius(21.0).center()
            .fill(white(0.12)).hover_fill(white(0.22)).cursor(Cursor::Pointer)
            .help(if w.up_next { "Play next episode" } else { "Resume" }).focusable(true).press_on_return().tv()
            .on_press(move |s: &mut State| s.play(play.clone(), play.next.clone()))
            .child(icon(&icons::PLAY, 19.0).color(Color::WHITE)));
    }
    row
}

/// Home's watchlist row: poster identity on the left, activity underneath the title.
fn home_watchlist_row(s: &State, card: &Card, n: usize) -> El {
    let (detail, status) = match &card.activity {
        Some(a) if a.completed => (a.detail.clone().filter(|d| !d.is_empty()).or_else(|| card.year.map(|y| y.to_string())).unwrap_or_default(), if card.show { "Caught up".into() } else { "Watched".into() }),
        Some(a) => (a.detail.clone().filter(|d| !d.is_empty()).or_else(|| card.year.map(|y| y.to_string())).unwrap_or_default(), if a.new_episode { "New episode".into() } else if a.up_next { "Up next".into() } else { a.left.clone().unwrap_or_else(|| "In progress".into()) }),
        None => (card.year.map(|y| y.to_string()).unwrap_or_default(), "Not started".into()),
    };
    let target = card.clone();
    row().key(format!("home-wl-{n}")).w_full().h(104.0).radius(12.0).px(10.0).gap(12.0).items_center()
        .fill(white(0.04)).hover_fill(white(0.09)).cursor(Cursor::Pointer)
        .on_hover_change(hover(card)).tv_follow(card, Some("home-watchlist"), &format!("home-wl-{n}"))
        .tv().on_press(move |s: &mut State, tx: &mut Tx| s.open_card(target.clone(), tx))
        .child(media_card(s, card, 60.0, String::new(), None, CardOpts {
            wide: false, below: false, scale: 1.0,
            adorn: Adorn { rank: false, chips: false, overhang: -4.0, ..Adorn::default() },
            caption: None, still: None,
        }))
        .child(col().grow(1.0).shrink().gap(3.0)
            .child(label(card.title.clone(), 14.5, 600.0, c(INK)).truncate())
            .child(label(detail, 12.0, 400.0, c(DIM)).truncate())
            .child(label(status, 12.0, 500.0, c(0xDADADA)).truncate()))
}

/// Home's lead banner: the first thing to resume (or the first watchlist title), full-bleed with
/// its still/backdrop, identity and a direct play action.
fn home_banner(s: &State, w: &Watching, banner_h: f32) -> El {
    let detail = [w.detail.clone(), w.episode_name.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let status = if w.new_episode { "New episode".to_string() }
        else if w.up_next { "Up next".to_string() }
        else { w.left.clone().unwrap_or_default() };
    let mut facts_v = vec![detail, status];
    if let Some(r) = w.card.rating.filter(|r| *r > 0.0) { facts_v.push(format!("★ {r:.1}")); }
    if let Some(y) = w.card.year { facts_v.push(y.to_string()); }
    let facts = facts_v.into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
    let mut banner = el().key("home-banner").w_full().h(banner_h).radius(20.0).clip_rounded(20.0).fill(c(0x26231F));
    banner = banner.child(art(s, w.art.as_deref().or(w.card.backdrop.as_deref()).or(w.card.poster.as_deref()), "w1280",
        el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))));
    banner = banner.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, black(0.0)), (0.55, black(0.25)), (1.0, black(0.72))]));
    if w.up_next || w.new_episode {
        let badge = if w.new_episode { "New episode" } else { "Up next" };
        banner = banner.child(el().pin(Some(20.0), Some(20.0), None, None).h(24.0).px(10.0).radius(12.0).center().fill(white(0.92))
            .child(label(badge, 11.0, 700.0, Color::BLACK)));
    }
    if w.progress > 0.0 {
        banner = banner.child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(5.0).fill(white(0.25))
            .child(el().h_full().w_frac(w.progress.clamp(0.0, 1.0) as f32).fill(Color::WHITE)));
    }
    let mut actions = row().gap(12.0).items_center();
    if let Some(play) = &w.play {
        let mut play = play.clone();
        stamp_identity(&mut play, &w.card, w.season.zip(w.episode));
        actions = actions.child(pill(if w.up_next { "Play next episode" } else { "Resume" }, &icons::PLAY, true)
            .tv().on_press(move |s: &mut State| s.play(play.clone(), play.next.clone())));
    }
    let item = w.clone();
    actions = actions.child(pill("Details", &icons::INFO, false)
        .tv().on_press(move |s: &mut State, tx: &mut Tx| {
            if item.card.tmdb.is_none() {
                if let Some(mut play) = item.play.clone() { stamp_identity(&mut play, &item.card, item.season.zip(item.episode)); s.play(play.clone(), play.next); return; }
            }
            s.open_card(item.card.clone(), tx);
        }));
    banner.child(col().pin(Some(36.0), None, Some(36.0), Some(36.0)).gap(6.0)
        .child(label(w.name.clone(), 38.0, 700.0, Color::WHITE).truncate())
        .child(label(facts, 14.0, 400.0, c(0xD8D8D8)).truncate())
        .child(actions.pt(10.0)))
}

/// Home: a personal launcher — resume banner, then continue/watchlist columns, then what your
/// server recently gained. (Library keeps the full grid; Movies/Shows are discovery.)
fn home_dest_page(s: &State, w: f32, _h: f32) -> El {
    let mut page = col().w_full().pt(header() + 8.0).pb(48.0).gap(18.0)
        .child(label("Home", 30.0, 700.0, c(INK)).pl(page_start() + 16.0))
        .child(label("Pick up where you left off, or choose from your list and library.", 13.5, 400.0, c(DIM)).pl(page_start() + 16.0));
    let watchlist: &[Card] = s.library.as_ref().map(|l| l.watchlist.as_slice()).unwrap_or(&[]);
    // Banner: the first resume item, else the first watchlist title (as a Watching-shaped row).
    let banner_from_watchlist = s.watching.is_empty() && !watchlist.is_empty();
    if let Some(first) = s.watching.first() {
        page = page.child(el().w_full().pl(page_start() + 16.0).pr(16.0).child(home_banner(s, first, (w * 0.17).clamp(300.0, 420.0))));
    } else if banner_from_watchlist {
        let c = &watchlist[0];
        let pseudo = Watching {
            key: String::new(), card: c.clone(), name: c.title.clone(), detail: None,
            art: c.backdrop.clone().or(c.poster.clone()), progress: 0.0, left: None, play: None,
            up_next: false, season: None, episode: None, identity: String::new(), updated_at: 0,
            episode_name: None, state: String::new(), new_episode: false,
        };
        page = page.child(el().w_full().pl(page_start() + 16.0).pr(16.0).child(home_banner(s, &pseudo, (w * 0.17).clamp(300.0, 420.0))));
    }
    let skip_watch = if s.watching.is_empty() { 0 } else { 1 };
    let skip_list = if banner_from_watchlist { 1 } else { 0 };
    if !s.watching.is_empty() || !watchlist.is_empty() {
        let mut left = col().grow(1.55).shrink().min_w(0.0).gap(10.0).child(section_title("Continue watching"));
        if s.watching.len() <= skip_watch {
            left = left.child(label("That's everything in progress.", 13.0, 400.0, c(DIM)));
        } else {
            for (i, item) in s.watching.iter().skip(skip_watch).enumerate() {
                left = left.child(home_continue_row(s, item, skip_watch + i));
            }
        }
        if let Some(note) = &s.watching_note {
            left = left.child(label(note.clone(), 13.0, 400.0, c(DIM)));
        }
        let mut right = col().grow(1.0).shrink().min_w(0.0).gap(10.0).child(section_title("Your watchlist"));
        if watchlist.len() <= skip_list {
            right = right.child(label("Your watchlist is empty — add titles with + Watchlist.", 13.0, 400.0, c(DIM)).wrap());
        } else {
            for (n, card) in watchlist.iter().skip(skip_list).take(5).enumerate() {
                right = right.child(home_watchlist_row(s, card, skip_list + n));
            }
            if watchlist.len() > skip_list + 5 {
                right = right.child(el().key("home-watchlist-all").h(32.0).px(12.0).radius(16.0).center().self_start()
                    .fill(white(0.08)).hover_fill(white(0.16)).cursor(Cursor::Pointer).tv()
                    .on_press(|s: &mut State, tx: &mut Tx| s.select(Dest::Library, tx))
                    .child(label(format!("See all {} in Library", watchlist.len()), 12.5, 600.0, c(0xD8D8D8))));
            }
        }
        page = page.child(row().w_full().gap(28.0).pl(page_start() + 16.0).pr(16.0).items_start().child(left).child(right));
    }
    if s.watching.is_empty() && watchlist.is_empty() {
        page = page.child(label("Nothing here yet — browse Movies or Shows to get started.", 14.0, 400.0, c(DIM)).pl(page_start() + 16.0));
    }
    page
}

fn library_page(s: &State, w: f32) -> El {
    // The media server's whole catalogue (personal picks live on Home now).
    let Some(lib) = &s.library else { return message("Loading…") };
    let films = lib.owned.iter().filter(|c| !c.show).count();
    let shows = lib.owned.iter().filter(|c| c.show).count();
    let mut page = col().w_full().pt(header() + 8.0).pb(48.0).gap(14.0)
        .child(label("Media server", 30.0, 700.0, c(INK)).pl(page_start() + 16.0));
    if lib.owned.is_empty() {
        let message = match &s.server {
            ServerState::Connected(server) if server.library.is_some_and(|(films, shows)| films + shows > 0) =>
                "Loading your media server catalogue…",
            ServerState::Connected(_) => "Your connected server has no media in its library.",
            ServerState::Checking => "Checking for your server’s library…",
            _ => "No jaskTV server with a library connected.",
        };
        return page.child(label(message, 14.0, 400.0, c(DIM)).pl(page_start() + 16.0));
    }
    page = page.child(label(format!("{films} films · {shows} shows"), 13.5, 400.0, c(DIM)).pl(page_start() + 16.0))
        .child(row().gap(8.0).items_center().pl(page_start() + 16.0)
            .children(["All", "Movies", "TV shows"].iter().enumerate().map(|(i, l)|
                chip(format!("type-{i}"), l, s.lib_type == i as u8).tv().on_press(move |s: &mut State| { s.lib_type = i as u8; let slot = s.filter_slot(); s.genres[slot] = None; })))
            .child(dropdown(s, "genre", s.cur_genre().map(str::to_string).unwrap_or_else(|| "All genres".into())))
            .child(dropdown(s, "sort", SORTS[s.cur_sort() as usize % 4].to_string())));
    let mine = sorted(s, filterable(s));
    if mine.is_empty() {
        page = page.child(label("No titles match these filters.", 14.0, 400.0, c(DIM)).pl(page_start() + 16.0));
    }
    page.child(card_grid(s, &mine, w, "mine"))
}

fn chip(key: String, t: &str, on: bool) -> El {
    el().key(key).h(32.0).px(14.0).radius(16.0).center().cursor(Cursor::Pointer)
        .fill(if on { Color::WHITE } else { white(0.1) }).hover_fill(if on { Color::WHITE } else { white(0.18) })
        .child(label(t, 13.0, 600.0, if on { Color::BLACK } else { Color::WHITE }))
}

// ---- a title ----------------------------------------------------------------------------------------------------

fn title_page(s: &State, open: &crate::Open, w: f32, h: f32) -> El {
    let card = &open.card;
    let page = open.page.as_ref();
    let d = page.and_then(|p| p.details.as_ref());
    let eps = page.filter(|_| card.show).map(TitlePage::merged).unwrap_or_default();
    let height = (h * 0.75).clamp(460.0, ((w * 9.0 / 16.0) * 0.85).max(460.0));
    let backdrop = card.backdrop.as_deref().or(d.and_then(|d| d.backdrop.as_deref())).or(card.poster.as_deref());
    let logo = d.and_then(|d| d.logo.as_deref()).or(card.logo.as_deref());
    let width = (w - page_start() - 88.0).clamp(0.0, 620.0);
    let compact = height < 520.0;
    let mut head = col().w(width).items_start()
        .child(title_art(s, logo, &card.title, width.min(460.0), if compact { 80.0 } else { 140.0 }));
    if let Some(t) = d.and_then(|d| d.tagline.as_deref()).filter(|t| !t.is_empty()) {
        head = head.child(label(t, 14.0, 500.0, c(0xD8D8D8)).w_full().truncate().pt(8.0));
    }
    head = head.child(title_badges(s, card, page, d).pt(10.0));
    if let Some(p) = page {
        head = head.child(play_buttons(s, p, card, &eps, width.min(560.0)).pt(18.0));
        if let Some(note) = &s.watchlist_note { head = head.child(label(note.clone(), 12.0, 400.0, c(DIM))); }
    }
    if let Some(o) = d.and_then(|d| d.overview.as_deref()).or(card.overview.as_deref()).filter(|o| !o.is_empty()) {
        head = head.child(label(o, 14.0, 400.0, c(0xE2E2E2)).w_full().max_lines(if compact { 2 } else { 4 }).pt(16.0));
    }

    let mut body = col().w_full().pb(60.0).gap(14.0)
        .child(el().key("title-hero").w_full().h(height).child(hero_wash(height))
            // The art fades out to the left (behind the text) and at the bottom, into the page, as on the desktop
            // app: masks, not a dark overlay, so there's no edge where an overlay stops.
            .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .mask_linear(std::f32::consts::FRAC_PI_2, [(0.0, 0.15), (0.45, 1.0), (1.0, 1.0)])
                .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(hero_art(s, backdrop, w))
                    .mask_linear(std::f32::consts::PI, [(0.0, 1.0), (0.55, 1.0), (1.0, 0.0)])))
            .child(head.pin(Some(page_start() + 44.0), None, None, Some(28.0))));
    if page.is_none() && card.tmdb.is_some() { body = body.child(label("Loading…", 14.0, 400.0, c(DIM)).pl(page_start() + 44.0)); }
    if card.show && page.is_some() {
        if !eps.is_empty() { body = body.child(episodes(s, &eps, open.season, card, w)); }
        else if !open.guide.is_empty() { body = body.child(guide(s, open, d)); }
    }
    if let Some(d) = d {
        if !d.cast.is_empty() {
            body = body.child(section_title("Cast").pl(page_start() + 44.0).pt(10.0))
                .child(carousel_at(s, "cast".into(), page_start() + 44.0, d.cast.iter().take(20).enumerate().map(|(n, p)| cast_card(s, p, n)).collect()));
        }
        if !d.collection.is_empty() {
            body = body.child(section_title(d.collection_name.as_deref().unwrap_or("Collection")).pl(page_start() + 44.0).pt(10.0))
                .child(carousel_at(s, "collection".into(), page_start() + 44.0, d.collection.iter().enumerate().map(|(n, r)| ref_card(s, r, format!("col-{n}"))).collect()));
        }
        if !d.recommendations.is_empty() {
            body = body.child(section_title("More like this").pl(page_start() + 44.0).pt(10.0))
                .child(carousel_at(s, "recs".into(), page_start() + 44.0, d.recommendations.iter().take(20).enumerate().map(|(n, r)| ref_card(s, r, format!("rec-{n}"))).collect()));
        }
        body = body.child(about(d));
    }
    body
}

/// JaskHeroBadges: a network mark, outlined quality, plain facts and a named score underneath.
fn title_badges(s: &State, card: &Card, page: Option<&TitlePage>, d: Option<&Details>) -> El {
    let info = page.map(|p| &p.card).unwrap_or(card);
    let mut line = row().w_full().items_center().gap(8.0);
    if let Some(rank) = card.rank {
        line = line.child(label(format!("#{rank} this week"), 14.0, 700.0, Color::WHITE));
    }
    let network = info.network.as_ref().or(card.network.as_ref());
    let logo = info.network_logo.as_deref().or(card.network_logo.as_deref()).filter(|l| !l.is_empty())
        .and_then(|l| s.images.get(&s.handle, &net::image(l, "w154")));
    if let Some((img, [iw, ih])) = logo.as_ref().and_then(|img| img.size().map(|size| (img, size))) {
        let width = (14.0 * iw as f32 / ih.max(1) as f32).min(64.0);
        line = line.child(el().size(width, 14.0).pixels_fit(img.pixels(), SurfaceFit::Fit).pixels_tint(Color::WHITE));
    } else if let Some(n) = network {
        line = line.child(label(n, 14.0, 500.0, c(0xEDEDED)).max_w(120.0).truncate());
    }
    let q = quality(card.quality).or_else(|| quality(info.quality))
        .or_else(|| quality(page.filter(|p| p.own.is_empty())?.copies.first()?.quality));
    if let Some(q) = q {
        line = line.child(el().px(4.0).radius(3.0).border(1.0, white(0.85))
            .child(label(q, 14.0, 700.0, Color::WHITE)));
    }
    let runtime = d.and_then(|d| d.runtime).filter(|m| *m > 0).map(|m| if card.show { format!("{m}m episodes") }
        else if m >= 60 { format!("{}h {}m", m / 60, m % 60) } else { format!("{m}m") });
    let seasons = d.and_then(|d| d.seasons).filter(|_| card.show).map(|n| format!("{n} season{}", if n == 1 { "" } else { "s" }));
    let genres = d.map(|d| &d.genres).filter(|g| !g.is_empty()).unwrap_or(&card.genres);
    let facts = [card.year.or(info.year).or(d.and_then(|d| d.year)).map(|y| y.to_string()), d.and_then(|d| d.age_rating.clone()),
        runtime, seasons, d.and_then(|d| d.status.clone()).or_else(|| info.status.clone()),
        (!genres.is_empty()).then(|| genres[..genres.len().min(3)].join(", "))]
        .into_iter().flatten().filter(|f| !f.is_empty()).collect::<Vec<_>>().join("  ·  ");
    let mut out = col().w_full().gap(8.0).child(line.child(label(facts, 14.0, 500.0, c(0xEDEDED)).grow(1.0).shrink().max_lines(2)));
    let mut ratings = row().items_center().gap(6.0);
    if let Some(score) = d.and_then(|d| d.tmdb_score).or(card.rating).or(info.rating).filter(|r| *r > 0.0) {
        ratings = ratings.child(el().px(4.0).radius(3.0).fill(c(0x01B4E4)).child(label("TMDB", 11.0, 900.0, Color::BLACK)))
            .child(label(format!("{score:.1}"), 14.0, 600.0, Color::WHITE));
    }
    if let Some(imdb) = d.and_then(|d| d.imdb.as_ref()).and_then(|id| s.imdb_scores.get(id)).and_then(|score| score.as_ref()) {
        ratings = ratings.child(el().w(6.0)).child(el().px(4.0).radius(3.0).fill(c(0xF5C518)).child(label("IMDb", 11.0, 900.0, Color::BLACK)))
            .child(label(imdb.clone(), 14.0, 600.0, Color::WHITE));
    }
    out.child(ratings)
}

fn playing(card: &Card, e: &Episode) -> Playing {
    Playing { url: e.url.clone(), media_key: e.media_key.clone(),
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

/// A choice only replaces what plays now. Build the usual merged queue once, on the press.
fn play_title(s: &mut State, item: &Playing, episode: Option<(i64, i64)>) {
    let Some(o) = s.open.last_mut() else { return };
    o.sources = None;
    let mut item = item.clone();
    stamp_identity(&mut item, &o.card.clone(), episode);
    let item = &item;
    let next = if !item.next.is_empty() { item.next.clone() } else { match (episode, &o.page) {
        (Some(key), Some(page)) => page.merged().into_iter()
            .skip_while(|(e, _)| (e.season, e.episode) != key).skip(1)
            .map(|(e, _)| playing(&o.card, &e)).collect(),
        _ => vec![],
    }};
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

/// The show's button names the episode Play will start, so Sources counts copies of just that episode.
fn watchlist_action(s: &State, card: &Card) -> El {
    let saved = s.watchlisted(card);
    let target = card.clone();
    title_action("watchlist-toggle", if s.watchlist_pending { "Saving…" } else if saved { "On Watchlist" } else { "Watchlist" },
        if saved { &icons::STAR_FILLED } else { &icons::STAR }, saved)
        .on_press(move |s: &mut State| s.toggle_watchlist(target.clone()))
}

fn title_action(key: &str, text: &str, glyph: &'static rune::Icon, active: bool) -> El {
    col().key(key.to_string()).w(78.0).gap(5.0).items_center().cursor(Cursor::Pointer)
        .focusable(true).press_on_return().help(text.to_owned())
        .child(glass(el().size(44.0, 44.0).radius(22.0).center(), 24.0, 0.5)
            .fill(if active { white(0.27) } else { white(0.1) })
            .border(1.0, white(0.23)).hover_fill(white(0.25))
            .child(icon(glyph, 21.0).color(Color::WHITE)))
        .child(label(text, 11.0, 500.0, c(0xE0E0E0)).truncate())
}

fn play_buttons(
    s: &State,
    page: &TitlePage,
    card: &Card,
    eps: &[(Episode, usize)],
    width: f32,
) -> El {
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
    } else {
        let mut actions = col().gap(10.0).child(label(
            "Not in your library or on your server",
            14.0,
            500.0,
            c(DIM),
        ));
        if card.tmdb.is_some() {
            actions = actions.child(watchlist_action(s, card));
        }
        return actions;
    };
    let item = choice.and_then(|c| c.play.clone()).unwrap_or(item);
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
    #[cfg(engine)]
    let cast = jasktv_core::CastItem::from_key(
        &item.media_key,
        &item.title,
        item.start.unwrap_or(0),
        pos.map_or(0, |p| p.d),
    )
    .filter(|_| net::embedded());
    let source_width = (width * 0.35).clamp(105.0, 150.0);
    let play_width = (width - source_width - 8.0).max(0.0);
    let mut play = row()
        .key("play")
        .w(play_width)
        .h(48.0)
        .px(12.0)
        .gap(4.0)
        .radius(24.0)
        .center()
        .fill(white(0.20))
        .hover_fill(white(0.34))
        .focus_ring(2.0, 2.0, Color::WHITE)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .press_on_return()
        .on_press(move |s: &mut State| play_title(s, &item, episode))
        .child(icon(&icons::PLAY, 22.0).color(Color::WHITE))
        .child(label(caption, 14.0, 600.0, Color::WHITE).truncate());
    if let Some(p) = resume.filter(|p| p.d > 0) {
        let track = (play_width - 44.0).max(0.0);
        play = play.child(
            el().pin(Some(22.0), None, None, Some(6.0))
                .w(track)
                .h(3.0)
                .radius(2.0)
                .fill(black(0.15))
                .child(
                    el().h_full()
                        .w(track * (p.p as f32 / p.d as f32).clamp(0.0, 1.0))
                        .radius(2.0)
                        .fill(black(0.7)),
                ),
        );
    }
    let sources = glass(
        row()
            .key("sources")
            .w(source_width)
            .h(48.0)
            .px(8.0)
            .gap(5.0)
            .radius(24.0)
            .center(),
        28.0,
        0.55,
    )
    .gradient(white(0.14), black(0.28))
    .border_gradient(1.0, white(0.38), white(0.12))
    .hover(white(0.12))
    .focus_ring(2.0, 2.0, Color::WHITE)
    .cursor(Cursor::Pointer)
    .focusable(true)
    .press_on_return()
    .on_press(move |s: &mut State| s.show_sources(episode))
    .child(icon(&icons::LAYERS, 18.0).color(Color::WHITE))
    .child(label(format!("Sources · {count}"), 14.0, 500.0, Color::WHITE).truncate());
    let mut secondary = row().gap(12.0).items_center();
    if card.tmdb.is_some() {
        secondary = secondary.child(watchlist_action(s, card));
    }
    #[cfg(engine)]
    if let Some(item) = cast {
        secondary = secondary.child(
            title_action("play-on", "Play on", &icons::CAST, false)
                .on_press(move |s: &mut State| crate::devices::show(s, Some(item.clone()))),
        );
    }
    col()
        .w(width)
        .gap(12.0)
        .child(
            row()
                .w(width)
                .gap(8.0)
                .items_center()
                .child(play)
                .child(sources),
        )
        .child(secondary)
}

fn season_name(n: i64) -> String { if n == 0 { "Specials".into() } else { format!("Season {n}") } }

fn watched(e: &Episode) -> bool { e.position.as_ref().is_some_and(|p| p.d > 0 && p.p as f64 / p.d as f64 > 0.95) }

/// As the Android app on wide screens: the seasons in a column (poster, name, watched), the chosen season's episodes
/// beside it in two columns of tiles (still with progress, number and title, up next or watched, two lines of plot).
fn episodes(s: &State, eps: &[(Episode, usize)], season: i64, card: &Card, w: f32) -> El {
    let mut seasons: Vec<i64> = eps.iter().map(|(e, _)| e.season).collect();
    seasons.dedup();
    let season = if seasons.contains(&season) { season } else { seasons[0] };
    let next = next_episode(eps);
    let inset = if w < 900.0 { 16.0 } else { 44.0 };
    let room = w - page_start() - 2.0 * inset - 24.0;
    let side = (room - 360.0).clamp(156.0, 260.0);
    let list = col().w(side).gap(4.0).children(seasons.iter().map(|&n| {
        let total = eps.iter().filter(|(e, _)| e.season == n).count();
        let seen = eps.iter().filter(|(e, _)| e.season == n && watched(e)).count();
        let on = n == season;
        let note = if seen >= total { "Watched".to_string() } else if seen > 0 { format!("{seen}/{total} watched") } else { format!("{total} episodes") };
        let mut text = col().grow(1.0).shrink().gap(2.0).pl(12.0)
            .child(label(season_name(n), 14.0, if on { 600.0 } else { 400.0 }, if on { Color::WHITE } else { c(0xC4C4C4) }).truncate())
            .child(label(note, 12.0, 400.0, c(0x9A9A9A)).truncate());
        if seen > 0 {
            let bar = side - 12.0 - 40.0 - 12.0 - 12.0;
            text = text.child(el().w(bar).h(3.0).radius(2.0).fill(white(0.2))
                .child(el().h_full().w(bar * seen as f32 / total.max(1) as f32).fill(Color::WHITE)));
        }
        row().key(format!("season-{n}")).w_full().px(6.0).py(6.0).radius(10.0).items_center().cursor(Cursor::Pointer)
            .fill(if on { white(0.12) } else { white(0.0) }).hover_fill(white(0.08))
            .focus_ring(2.0, 1.0, Color::WHITE).focusable(true).press_on_return()
            .tv().on_press(move |s: &mut State| { if let Some(o) = s.open.last_mut() { o.season = n; } })
            .child(art(s, card.poster.as_deref(), "w185", el().w(40.0).h(60.0).radius(5.0).clip_rounded(5.0).fill(c(0x2A2826))).opacity(if on { 1.0 } else { 0.6 }))
            .child(text)
    }));

    let usable = (room - side).max(0.0);
    let cols = if usable > 760.0 { 2.0 } else { 1.0 };
    let cell = (usable - (cols - 1.0) * 12.0) / cols;
    let grid = row().grow(1.0).shrink().flex_wrap().gap(12.0).children(eps.iter().enumerate().filter(|(_, (e, _))| e.season == season).map(|(at, (e, copies))| {
        let item = playing(card, e);
        let episode = Some((e.season, e.episode));
        let progress = e.position.as_ref().filter(|p| p.d > 0 && !watched(e)).map(|p| p.p as f32 / p.d as f32).filter(|p| *p > 0.0);
        // Leave room for the episode name beside the Sources button at high interface zoom.
        let thumb = if cell < 280.0 { 64.0 } else if cell < 330.0 { 90.0 } else { 136.0 };
        let mut still = art(s, e.still.as_deref(), "w300", el().w(thumb).h(thumb * 9.0 / 16.0).radius(6.0).clip_rounded(6.0).fill(c(0x2A2826)));
        if e.still.is_none() { still = still.center().child(label(format!("E{}", e.episode), 13.0, 500.0, c(0x9E9E9E))); }
        if let Some(p) = progress {
            still = still.child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(3.0).fill(white(0.3)).child(el().h_full().w(thumb * p.clamp(0.0, 1.0)).fill(Color::WHITE)));
        }
        if watched(e) {
            still = still.child(el().pin(None, Some(4.0), Some(4.0), None).size(18.0, 18.0).radius(9.0).fill(black(0.45)).center()
                .child(icon(&icons::CHECK, 14.0).color(Color::WHITE)));
        }
        let name = e.name.clone().filter(|n| !n.trim().to_lowercase().starts_with("episode"));
        let meta = if watched(e) { Some("Watched") } else if at == next { Some("Up next") } else { None };
        let mut text = col().grow(1.0).shrink().gap(2.0)
            .child(label(match name { Some(n) => format!("{}. {n}", e.episode), None => format!("Episode {}", e.episode) }, 14.0, 600.0, Color::WHITE).wrap().max_lines(2));
        if let Some(meta) = meta { text = text.child(label(meta, 12.0, 500.0, c(0xBDBDBD))); }
        if let Some(o) = e.overview.clone().filter(|o| !o.trim().is_empty()) { text = text.child(label(o, 12.0, 400.0, c(0xA8A8A8)).wrap().max_lines(2)); }
        let mut play = row().grow(1.0).shrink().px(10.0).py(10.0).gap(12.0).radius(12.0).cursor(Cursor::Pointer)
            .hover(white(0.04)).press(white(0.10)).focus_ring(2.0, 1.0, Color::WHITE).focusable(true).press_on_return()
            .tv().on_press(move |s: &mut State| play_title(s, &item, episode)).child(still).child(text);
        let tile = row().key(format!("ep-{}-{}", e.season, e.episode)).w(cell).radius(12.0).fill(white(0.03));
        if *copies == 1 { return tile.child(play); }
        // Rune suppresses the normal press after a hold. The button is a sibling so it can't also start Play.
        play = play.long_press_delay(std::time::Duration::from_millis(600))
            .on_long_press(move |s: &mut State, _, _| s.show_sources(episode))
            .on_secondary_press(move |s: &mut State, _, _| s.show_sources(episode));
        let choose = row().key(format!("ep-sources-{}-{}", e.season, e.episode)).self_center()
            .h(36.0).px(9.0).gap(4.0).radius(18.0).items_center().fill(white(0.08)).hover_fill(white(0.18))
            .border_gradient(1.0, white(0.25), white(0.08)).focus_ring(2.0, 1.0, Color::WHITE).cursor(Cursor::Pointer)
            .label(format!("{copies} sources for {}", e.label)).help(format!("Sources · {copies}")).focusable(true).press_on_return()
            .tv().on_press(move |s: &mut State| s.show_sources(episode))
            .child(icon(&icons::LAYERS, 16.0).color(Color::WHITE))
            .child(label(copies.to_string(), 12.0, 600.0, c(0xE8E8E8)));
        tile.pr(10.0).child(play).child(choose)
    }));
    col().w_full().gap(12.0).pt(6.0)
        .child(section_title("Episodes").pl(page_start() + inset))
        .child(row().w_full().gap(24.0).pl(page_start() + inset).pr(inset).items_start().child(list).child(grid))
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
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
    let days = (now - t) / 86_400;
    if t <= 0 || days < 0 { return None; }
    Some(match days { 0 => "today".into(), 1 => "yesterday".into(), d if d < 31 => format!("{d} days ago"), d if d < 365 => format!("{} months ago", (d / 30).max(1)),
        d => format!("{} years ago", d / 365) })
}

/// "2.4 GB", "820 MB".
fn bytes_text(b: f64) -> String { if b >= 1e9 { format!("{:.1} GB", b / 1e9) } else { format!("{:.0} MB", b / 1e6) } }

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
fn health(seeders: i64) -> &'static str {
    match seeders { s if s >= 50 => "Fast", s if s >= 10 => "Good", s if s >= 3 => "Slow", _ => "May not finish" }
}

/// Sources, as a desktop dialog: every copy of the film (or the episode), from your server, your playlists and
/// Prowlarr, as one list (the server's /api/sources). Each line says what it is (version, picture, codec, HDR,
/// sound, size, seeders) and where it's from, and has Play and Save to server. Filters across the top.
/// The player's episode selector: a compact popover over the picture. Season submenu chips on top
/// (defaulting to the playing episode's season), then that season's episodes with still previews.
/// Pressing one starts it from its own saved position, with everything after it queued behind it.
fn episode_sheet(s: &State, p: &Play, w: f32, h: f32) -> El {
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
            let merged = page.merged();
            let mut seasons: Vec<i64> = Vec::new();
            for (ep, _) in &merged {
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
                    .on_press(move |s: &mut State| s.player_episode_season = Some(season)),
                );
            }
            for (ep, _count) in &merged {
                let Some(selected) = selected else { break };
                if ep.season != selected {
                    continue;
                }
                let ep = ep.clone();
                let current =
                    p.item.season == Some(ep.season) && p.item.episode == Some(ep.episode);
                let status = if watched(&ep) {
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
                let item = playing(&page.card, &ep);
                let ep_key = (ep.season, ep.episode);
                let mut row = row()
                    .key(format!("ep-{}-{}", ep.season, ep.episode))
                    .w_full()
                    .px(8.0)
                    .py(6.0)
                    .gap(12.0)
                    .radius(12.0)
                    .items_center()
                    .fill(white(if current { 0.12 } else { 0.0 }))
                    .hover(white(0.06))
                    .cursor(Cursor::Pointer)
                    .focusable(true)
                    .press_on_return()
                    .help(format!("{} · {name}", ep.label))
                    // The queue behind the chosen episode is built on the press, not captured per
                    // row here: capturing it made every render O(n²) in Playing clones.
                    .tv()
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
                        el().w(104.0)
                            .h(59.0)
                            .radius(8.0)
                            .clip_rounded(8.0)
                            .fill(c(0x26231F)),
                    ))
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .gap(2.0)
                            .child(
                                label(
                                    name,
                                    14.0,
                                    600.0,
                                    if current { Color::WHITE } else { c(0xEDEDED) },
                                )
                                .truncate(),
                            )
                            .child(label(sub, 12.0, 500.0, c(0x8E8E8E)).truncate()),
                    );
                if current {
                    row = row.child(
                        el().h(20.0)
                            .px(8.0)
                            .radius(10.0)
                            .center()
                            .fill(white(0.9))
                            .child(label("Playing", 10.0, 700.0, Color::BLACK)),
                    );
                }
                body = body.child(row);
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
        .gap(12.0)
        .px(20.0)
        .pt(16.0)
        .pb(8.0)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(2.0)
                .child(label(heading, 18.0, 700.0, Color::WHITE).truncate())
                .child(label("Episodes", 12.0, 500.0, c(0xA8A8A8)).truncate()),
        )
        .child(
            el().key("close-episodes")
                .size(32.0, 32.0)
                .radius(16.0)
                .center()
                .fill(white(0.07))
                .hover_fill(white(0.16))
                .label("Close Episodes")
                .help("Close (Esc)")
                .cursor(Cursor::Pointer)
                .focus_ring(2.0, 1.0, Color::WHITE)
                .focusable(true)
                .press_on_return()
                .on_press(State::dismiss_sources)
                .child(icon(&icons::CLOSE, 15.0).color(Color::WHITE)),
        );
    let mut panel_col = col()
        .key("episodes-sheet")
        .w(((w - 32.0).min(560.0)).clamp(240.0, 560.0))
        .radius(16.0)
        .child(head);
    if s.player_title.is_some() {
        panel_col = panel_col.child(chips);
    }
    let panel = glass(panel_col, 28.0, 0.9)
        .gradient(white(0.05), black(0.2))
        .border_gradient(1.0, white(0.3), white(0.1))
        .role("dialog")
        .label("Episodes")
        .modal(true, State::dismiss_sources)
        .directional_focus()
        .child(
            col()
                .key("episode-list")
                .w_full()
                .min_h(0.0)
                .max_h((h * 0.62 - 140.0).max(180.0))
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(12.0)
                .child(body),
        );
    col()
        .key("episodes-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(black(0.5))
        .child(
            col()
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .center()
                .child(panel),
        )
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
) -> El {
    let matches = |e: &&Episode| sheet.episode.is_none_or(|key| (e.season, e.episode) == key);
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
        list.map(|_| format!("{} versions", all.len())),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("  ·  ");

    let filters = [
        ("All", all.len(), "all"),
        ("Your server", count("server"), "server"),
        ("Playlists", count("playlist"), "playlist"),
        ("Torrents", count("torrent"), "torrent"),
    ];
    let mut chips = row().gap(8.0).items_center().px(28.0).pb(8.0);
    for (i, (name, n, _)) in filters.iter().enumerate() {
        if i > 0 && *n == 0 && !(i == 3 && searching) {
            continue;
        }
        let text_ = if i == 3 && searching {
            "Torrents · searching…".to_string()
        } else {
            format!("{name}  {n}")
        };
        chips = chips.child(
            chip(
                format!("src-filter-{i}"),
                &text_,
                s.source_filter as usize == i,
            )
            .tv()
            .on_press(move |s: &mut State| s.source_filter = i as u8),
        );
    }

    let mut body = col().w_full().px(16.0).pb(16.0).gap(2.0);
    match list {
        None => {
            body = body.child(
                label("Finding every copy…", 14.0, 400.0, c(DIM))
                    .px(12.0)
                    .py(16.0),
            )
        }
        Some(l) => {
            for sv in &l.saving {
                let pct = if sv.size > 0.0 {
                    format!("{:.0}%", sv.got / sv.size * 100.0)
                } else {
                    "starting".into()
                };
                let what = match sv.state.as_str() {
                    "failed" => format!(
                        "Couldn't save {}: {}",
                        sv.label,
                        sv.error.clone().unwrap_or_default()
                    ),
                    "queued" => format!("Waiting to save {}", sv.label),
                    _ => format!(
                        "Saving {} to your server · {pct}{}",
                        sv.label,
                        if sv.size > 0.0 {
                            format!(" of {}", bytes_text(sv.size))
                        } else {
                            String::new()
                        }
                    ),
                };
                body = body.child(
                    col()
                        .key(format!("saving-{}", sv.id))
                        .w_full()
                        .px(12.0)
                        .py(10.0)
                        .radius(12.0)
                        .fill(white(0.06))
                        .gap(6.0)
                        .child(label(what, 13.0, 500.0, c(0xE8E8E8)).truncate()),
                );
            }
            let want = filters[s.source_filter as usize % 4].2;
            let shown: Vec<&Source> = all
                .iter()
                .filter(|x| want == "all" || x.origin == want)
                .collect();
            let explicit_recommendation = all.iter().any(|x| x.recommended);
            let first_watch = all.iter().position(|x| x.origin != "torrent");
            if shown.is_empty() {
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
            let mut last = "";
            for (i, src) in all
                .iter()
                .enumerate()
                .filter(|(_, x)| want == "all" || x.origin == want)
            {
                if src.origin != last && want == "all" {
                    last = &src.origin;
                    let group = match last {
                        "server" => "On your server",
                        "playlist" => "From your playlists",
                        _ => "Torrents · through your server",
                    };
                    body = body.child(
                        label(group.to_uppercase(), 11.0, 700.0, c(0x8E8E8E))
                            .px(12.0)
                            .pt(12.0)
                            .pb(4.0),
                    );
                }
                body = body.child(source_line(
                    s,
                    card,
                    src,
                    src.recommended || (!explicit_recommendation && Some(i) == first_watch),
                    sheet.episode,
                ));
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
                .gap(12.0)
                .px(28.0)
                .pt(22.0)
                .pb(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .gap(3.0)
                        .child(label(heading, 22.0, 700.0, Color::WHITE).truncate())
                        .child(label(sub, 13.0, 500.0, c(0xA8A8A8)).truncate()),
                )
                .child(
                    el().key("close-sources")
                        .size(34.0, 34.0)
                        .radius(17.0)
                        .center()
                        .fill(white(0.07))
                        .hover_fill(white(0.16))
                        .label("Close Sources")
                        .help("Close (Esc)")
                        .cursor(Cursor::Pointer)
                        .focus_ring(2.0, 1.0, Color::WHITE)
                        .focusable(true)
                        .press_on_return()
                        .on_press(State::dismiss_sources)
                        .child(icon(&icons::CLOSE, 16.0).color(Color::WHITE)),
                ),
        )
        .child(chips);
    if let Some(note) = &s.source_note {
        head = head.child(
            label(note.clone(), 12.0, 500.0, c(0xCFCFCF))
                .px(28.0)
                .pb(8.0),
        );
    }

    // As wide as it reads well, down to the screen's width less a margin on a phone.
    let avail = w - left;
    let width = (avail - 80.0).clamp((avail - 16.0).min(560.0), 980.0);
    let panel = glass(col().key("sources-sheet").w(width).radius(20.0), 28.0, 0.9)
        .gradient(white(0.05), black(0.2))
        .border_gradient(1.0, white(0.3), white(0.1))
        .role("dialog")
        .label("Sources")
        .modal(true, State::dismiss_sources)
        .directional_focus()
        .child(head)
        .child(
            col()
                .key("source-list")
                .w_full()
                .min_h(0.0)
                .max_h((h * 0.82 - 130.0).max(200.0))
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(12.0)
                .child(body),
        );
    col()
        .key("sources-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(black(0.5))
        .child(
            col()
                .pin(Some(left), Some(0.0), Some(0.0), Some(0.0))
                .center()
                .child(panel),
        )
}

/// One copy: a quality badge; what it is and where from; what the file is; Play, and Save to server.
fn source_line(s: &State, card: &Card, src: &Source, recommended: bool, episode: Option<(i64, i64)>) -> El {
    let probe = src.probe.clone().or_else(|| s.probes.get(&src.key).cloned().flatten());
    let playing_now = s.play.as_ref().is_some_and(|p| p.item.media_key == src.key);
    let emph = recommended || src.preferred || playing_now;
    let measured = probe.as_ref().and_then(|p| p.width.map(|w| match w {
        w if w >= 7500 => 4320, w if w >= 3700 => 2160, w if w >= 2450 => 1440,
        w if w >= 1850 => 1080, w if w >= 1200 => 720, _ => p.height.unwrap_or(480),
    }));
    let height = measured.unwrap_or_else(|| if src.resolution > 0 { src.resolution } else {
        match src.res { 4 => 2160, 3 => 1080, 2 => 720, 1 => 480, _ => 0 }
    });
    let badge = match height { 4320 => "8K".into(), 2160 => "4K".into(), 0 => "—".into(), p => format!("{p}p") };
    let res_badge = el().w(58.0).h(26.0).radius(6.0).center().border(1.0, white(if measured.is_some() || src.verified { 0.7 } else { 0.3 }))
        .help(if probe.as_ref().is_some_and(|p| p.metadata_origin.as_deref() == Some("provider")) { "Provider stream metadata" }
            else if measured.is_some() || src.verified { "Verified stream resolution" } else { "Resolution inferred from the source name" })
        .child(label(badge, 11.0, 700.0, Color::WHITE));
    let mut name = row().gap(8.0).items_center().child(label(&src.version, 15.0, 600.0, Color::WHITE).truncate().shrink());
    if playing_now {
        name = name.child(el().h(20.0).px(8.0).radius(10.0).center().fill(white(0.9)).child(label("Playing", 10.0, 700.0, Color::BLACK)));
    } else if src.preferred {
        name = name.child(el().h(20.0).px(8.0).radius(10.0).center().fill(white(0.9)).child(label("Preferred", 10.0, 700.0, Color::BLACK)));
    } else if recommended {
        name = name.child(el().h(20.0).px(8.0).radius(10.0).center().fill(white(0.9)).child(label("Recommended", 10.0, 700.0, Color::BLACK)));
    }
    if src.pack { name = name.child(el().h(20.0).px(8.0).radius(10.0).center().fill(white(0.12)).child(label("Season pack", 10.0, 700.0, Color::WHITE))); }
    // What the file is: the probe when the server has read it; else what its name says, and its size.
    let tech = match &probe {
        Some(p) => if p.metadata_origin.as_deref() == Some("provider") { format!("{} · Provider metadata", p.line()) } else { p.line() },
        None => {
            let mut bits: Vec<String> = src.file.as_deref().map(name_tech).unwrap_or_default().into_iter().map(String::from).collect();
            if height > 0 { bits.push("Inferred".into()); }
            if let Some(b) = src.size { bits.push(bytes_text(b)); }
            if s.probes.get(&src.key).is_some_and(|p| p.is_none()) { bits.push("reading the file…".into()); }
            bits.join(" · ")
        }
    };
    let mut origin: Vec<String> = vec![src.from.clone()];
    if let Some(n) = src.seeders { origin.push(format!("{} · {n} seeders", health(n))); }
    if let Some(cn) = src.container.as_deref().filter(|x| !x.is_empty()) { origin.push(cn.to_string()); }
    let words = col().grow(1.0).shrink().gap(3.0).child(name)
        .child(label(tech, 13.0, 500.0, c(0xDADADA)).truncate())
        .child(label(origin.join(" · "), 12.0, 500.0, c(0x8E8E8E)).truncate());
    let previous = s.open.last().and_then(|o| o.page.as_ref()).and_then(|p| p.continuation.as_ref())
        .filter(|w| episode == w.season.zip(w.episode)).and_then(|w| w.play.as_ref());
    let title = if let Some((season, number)) = episode {
        format!("S{season} E{number}")
    } else { card.title.clone() };
    let item = Playing { url: String::new(), media_key: src.key.clone(), title,
        tmdb: card.tmdb, show: card.show, season: episode.map(|e| e.0), episode: episode.map(|e| e.1),
        subtitle: card.show.then(|| card.title.clone()),
        start: src.position.as_ref().filter(|p| !p.finished()).map(|p| p.p)
            .or_else(|| previous.and_then(|p| p.start)).filter(|at| probe.as_ref().is_none_or(|p| *at < (p.duration * 1000.0) as i64)),
        ..Default::default() };
    let file = src.file.clone().unwrap_or_default();
    let mut line = row().key(format!("source-{}", src.key)).w_full().min_h(62.0).px(12.0).py(10.0).gap(14.0)
        .radius(12.0).items_center().fill(white(if recommended { 0.08 } else { 0.0 })).hover(white(0.06))
        .help(file).child(res_badge).child(words);
    if let Some(p) = src.position.as_ref().and_then(|p| if p.d > 0 && p.p as f64 / p.d as f64 > 0.95 { Some("Watched".into()) } else { time_left(p) }) {
        line = line.child(label(p, 12.0, 500.0, c(0xBDBDBD)));
    }
    if src.server {
        let save = src.clone();
        line = line.child(row().key(format!("save-{}", src.key)).h(36.0).px(14.0).gap(6.0).radius(18.0).items_center().cursor(Cursor::Pointer)
            .fill(white(0.08)).hover_fill(white(0.18)).help("Save a copy to your server: it plays from there on every device")
            .focusable(true).press_on_return().on_press(move |s: &mut State| s.save_source(&save, episode))
            .child(icon(&icons::SERVER, 16.0).color(Color::WHITE)).child(label("Save to server", 12.0, 600.0, Color::WHITE)));
    }
    // Set this copy as the episode's source (persisted in core): Play/resume then default to it,
    // without starting playback now. Pressing again clears the preference.
    if src.origin != "torrent" {
        let set_key = src.key.clone();
        let set_tmdb = card.tmdb;
        let set_show = card.show;
        let preferred_now = src.preferred;
        line = line.child(row().key(format!("set-{}", src.key)).h(36.0).px(14.0).gap(6.0).radius(18.0).items_center().cursor(Cursor::Pointer)
            .fill(white(if preferred_now { 0.92 } else { 0.08 })).hover_fill(white(if preferred_now { 1.0 } else { 0.18 }))
            .help(if preferred_now { "This is the set source: press again to clear it" } else { "Set this as the source for this episode: Play uses it by default" })
            .focusable(true).press_on_return()
            .on_press(move |s: &mut State| {
                let body = serde_json::json!({ "key": set_key, "tmdb": set_tmdb, "show": set_show,
                    "season": episode.map(|e| e.0), "episode": episode.map(|e| e.1), "saved": !preferred_now }).to_string();
                net::post_then(&s.handle, "/api/sourcepref", body, |s, _, _| {
                    if let Some((path, _)) = s.sources.clone() { s.fetch_sources(&path, false); }
                });
            })
            .child(label(if preferred_now { "Preferred" } else { "Set" }, 12.0, 600.0, if preferred_now { Color::BLACK } else { Color::WHITE })));
    }
    let switch_item = item.clone();
    let play = row().key(format!("play-{}", src.key)).h(36.0).px(16.0).gap(6.0).radius(18.0).items_center().cursor(Cursor::Pointer)
        .fill(white(if emph { 0.92 } else { 0.16 })).hover_fill(white(if emph { 1.0 } else { 0.26 }))
        .focusable(true).press_on_return().on_press(move |s: &mut State| if s.player_sources { s.switch_source(switch_item.clone()); } else { play_title(s, &item, episode); })
        .child(icon(&icons::PLAY, 15.0).color(if emph { Color::BLACK } else { Color::WHITE }))
        .child(label(if playing_now { "Playing" } else { "Play" }, 13.0, 700.0, if emph { Color::BLACK } else { Color::WHITE }));
    let play = if emph { play.autofocus() } else { play };
    line.child(play)
}

fn guide(s: &State, open: &crate::Open, d: Option<&Details>) -> El {
    let seasons = d.and_then(|d| d.seasons).unwrap_or(1).max(1);
    let chips = row().gap(8.0).pl(page_start() + 44.0).children((1..=seasons).map(|n| {
        let on = n == open.season;
        el().key(format!("gs-{n}")).h(34.0).px(14.0).radius(17.0).center().fill(if on { Color::WHITE } else { white(0.1) }).cursor(Cursor::Pointer)
            .tv().on_press(move |s: &mut State| { let at = s.open.len() - 1; s.load_guide(at, n); })
            .child(label(format!("Season {n}"), 13.0, 600.0, if on { Color::BLACK } else { Color::WHITE }))
    }));
    let list = row().w_full().flex_wrap().gap(16.0).pl(page_start() + 44.0).pr(44.0).children(open.guide.iter().map(|e| {
        col().key(format!("g-{}-{}", e.season, e.episode)).w(300.0).gap(6.0)
            .child(art(s, e.still.as_deref(), "w300", el().w(300.0).h(169.0).radius(10.0).clip_rounded(10.0).fill(c(0x26231F))))
            .child(label(format!("E{} · {}", e.episode, e.name.clone().unwrap_or_default()), 14.0, 600.0, c(INK)).truncate())
            .child(label(e.overview.clone().unwrap_or_default(), 12.0, 400.0, c(DIM)).wrap().max_lines(2))
    }));
    col().w_full().gap(14.0).child(section_title("Episodes").pl(page_start() + 44.0)).child(chips).child(list)
}

fn cast_card(s: &State, p: &Person, n: usize) -> El {
    let who = p.clone();
    col().key(format!("cast-{n}")).w(110.0).gap(6.0).items_center().cursor(Cursor::Pointer).hover_scale(1.04)
        .tv().on_press(move |s: &mut State, tx: &mut Tx| s.open_person(&who, tx))
        .child(art(s, p.photo.as_deref(), "w185", el().size(96.0, 96.0).radius(48.0).clip_rounded(48.0).fill(c(0x26231F))))
        .child(label(p.name.clone(), 13.0, 600.0, c(INK)).truncate().max_w(110.0))
        .child(label(p.role.clone().unwrap_or_default(), 11.0, 400.0, c(DIM)).truncate().max_w(110.0))
}

/// A cast or crew member: their photo, name, what they're known for and when they were born, the biography, then
/// the titles they're best known for (a press opens one), as the Compose app's PersonScreen has it.
fn person_page(s: &State, card: &Card, page: Option<&PersonPage>, w: f32) -> El {
    let inset = page_start() + 44.0;
    let photo = art(s, page.and_then(|p| p.photo.as_deref()).or(card.poster.as_deref()), "w342",
        el().w(180.0).h(270.0).radius(14.0).clip_rounded(14.0).fill(c(0x26231F)));
    let mut facts = col().grow(1.0).shrink().gap(10.0).max_w(760.0)
        .child(label(page.map(|p| p.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| card.title.clone()), 34.0, 700.0, c(INK)).wrap());
    let Some(p) = page else {
        return col().w_full().pt(96.0).pb(48.0).gap(24.0)
            .child(row().pl(inset).pr(44.0).gap(28.0).items_start().child(photo).child(facts.child(label("Loading…", 14.0, 400.0, c(DIM)))));
    };
    let sub = [p.department.clone(), p.born.clone()].into_iter().flatten().collect::<Vec<_>>().join("  ·  ");
    if !sub.is_empty() { facts = facts.child(label(sub, 14.0, 500.0, c(DIM)).wrap()); }
    if let Some(bio) = &p.bio {
        // A focus stop, so a TV remote can rest on it.
        facts = facts.child(label(bio.chars().take(1400).collect::<String>(), 14.0, 400.0, white(0.8)).wrap().max_lines(10).key("bio").tv());
    }
    let header = if w - inset < 520.0 { col().pl(inset).pr(16.0).gap(18.0).child(photo).child(facts) }
        else { row().pl(inset).pr(44.0).gap(28.0).items_start().child(photo).child(facts) };
    let mut body = col().w_full().pt(96.0).pb(48.0).gap(18.0).child(header);
    if !p.credits.is_empty() {
        body = body.child(section_title("Known for").pl(inset).pt(14.0))
            .child(row().w_full().flex_wrap().gap(16.0).pl(inset).pr(44.0)
                .children(p.credits.iter().enumerate().map(|(n, r)| ref_card(s, r, format!("known-{n}")))));
    }
    body
}

fn ref_card(s: &State, r: &TitleRef, key: String) -> El {
    let rr = r.clone();
    let meta = [r.year.map(|y| y.to_string()), rating(r.rating)].into_iter().flatten().collect::<Vec<_>>().join("  ·  ");
    col().key(key).w(150.0).gap(6.0).cursor(Cursor::Pointer).hover_scale(1.03)
        .tv().on_press(move |s: &mut State, tx: &mut Tx| s.open_ref(&rr, tx))
        .child(art(s, r.poster.as_deref(), "w342", el().w(150.0).h(225.0).radius(10.0).clip_rounded(10.0).fill(c(0x26231F))))
        .child(label(r.title.clone(), 13.0, 600.0, c(INK)).truncate())
        .child(label(meta, 11.0, 400.0, c(DIM)))
}

fn about(d: &Details) -> El {
    let mut rows: Vec<(String, String)> = Vec::new();
    for p in &d.crew { rows.push((p.role.clone().unwrap_or_default(), p.name.clone())); }
    if !d.genres.is_empty() { rows.push(("Genres".into(), d.genres.join(", "))); }
    if let Some(n) = &d.next_episode { rows.push(("Next episode".into(), n.clone())); }
    if !d.networks.is_empty() { rows.push(("Networks".into(), d.networks.join(", "))); }
    if let (Some(s), Some(v)) = (d.tmdb_score, d.votes) { rows.push(("TMDB".into(), format!("{s:.1} from {v} votes"))); }
    // A focus stop of its own, so a TV remote scrolls down to read it.
    let mut col_ = col().key("about").gap(10.0).pl(page_start() + 44.0).pr(44.0).pt(10.0).tv().child(section_title("About"));
    for (k, v) in rows {
        col_ = col_.child(row().gap(16.0).child(label(k, 13.0, 500.0, c(DIM)).w(140.0)).child(label(v, 13.0, 400.0, c(INK)).wrap().max_w(700.0)));
    }
    if let Some(r) = &d.review {
        col_ = col_.child(col().gap(8.0).mt(8.0).padding(18.0).radius(14.0).fill(white(0.06)).max_w(820.0)
            .child(label(format!("{}{}", r.author, r.rating.map(|x| format!("  ·  ★ {x:.0}/10")).unwrap_or_default()), 13.0, 600.0, c(INK)))
            .child(label(r.text.chars().take(900).collect::<String>(), 13.0, 400.0, white(0.78)).wrap().max_lines(8)));
    }
    col_
}

// ---- the player --------------------------------------------------------------------------------------------------

pub(crate) fn clock_text(t: f64) -> String {
    let t = t.max(0.0) as i64;
    if t >= 3600 { format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60) } else { format!("{}:{:02}", t / 60, t % 60) }
}

/// The player's round button: a plain light fill, no backdrop blur (blurring live 4K video each frame costs too much).
fn player_circle(i: &'static rune::Icon, help: &str, size: f32) -> El {
    el().size(size, size).radius(size / 2.0).center().fill(white(0.22)).hover_fill(white(0.32)).border(1.0, white(0.18))
        .cursor(Cursor::Pointer).help(help).child(icon(i, size * 0.46).color(c(0xF2F2F2)))
}

fn player(s: &State, p: &Play, w: f32, h: f32) -> El {
    let (t, dur) = (p.time(), p.duration);
    let playing = p.playing();
    // Picture in picture is a small window with no controls of its own.
    let shown = p.controls_shown(s.clock, playing) && (w >= 400.0 || h >= 300.0);
    let fit = if p.fill {
        SurfaceFit::Fill
    } else {
        SurfaceFit::Fit
    };
    let mut root = el()
        .key("player")
        .w_full()
        .h_full()
        .fill(Color::BLACK)
        .tv_scope()
        .on_pointer_move(|s: &mut State, _| {
            if let Some(p) = &mut s.play {
                p.shown_until = s.clock + 3.0;
            }
        });
    let picture = || {
        el().key("video")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .cursor(if shown {
                Cursor::Default
            } else {
                Cursor::Hidden
            })
            .on_press(|s: &mut State| {
                if let Some(p) = &mut s.play {
                    // A tap on a phone shows or hides the controls (play is the big button in the middle), as the Compose app.
                    if p.panels_open() {
                        p.close_panels();
                    } else if cfg!(target_os = "android") {
                        let on = p.controls_shown(s.clock, p.playing());
                        p.shown_until = if on { s.clock } else { s.clock + 3.0 };
                        return;
                    } else {
                        p.toggle();
                    }
                    p.shown_until = s.clock + 3.0;
                }
            })
    };
    #[cfg(engine)]
    if let Some(v) = &p.video {
        root = root.child(picture().native_surface(v.surface(), fit));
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
    if let Some(e) = &p.error {
        root = root.child(
            col()
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .center()
                .gap(10.0)
                .child(
                    label(e.clone(), 15.0, 500.0, white(0.85))
                        .wrap()
                        .max_w(640.0),
                )
                .child(
                    el().key("retry-playback")
                        .h(40.0)
                        .px(20.0)
                        .radius(20.0)
                        .center()
                        .fill(white(0.15))
                        .hover_fill(white(0.25))
                        .cursor(Cursor::Pointer)
                        .tv()
                        .on_press(|s: &mut State| s.retry_playback())
                        .child(label("Retry playback", 14.0, 600.0, Color::WHITE)),
                ),
        );
    } else if p.loading() {
        // A ring turning, bright at one end and fading round to nothing, as the Android player's spinner.
        let turn = (s.clock as f32 * 1.4).fract() * std::f32::consts::TAU;
        root = root.child(
            col()
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .center()
                .child(
                    el().key("opening")
                        .size(44.0, 44.0)
                        .radius(22.0)
                        .border_gradient(3.5, white(0.95), white(0.0))
                        .rotate(turn),
                ),
        );
    }
    // The Sources and Episodes popovers, over the picture.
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
                w,
                h,
                0.0,
            ));
        }
    }
    if s.player_episodes {
        root = root.child(episode_sheet(s, p, w, h));
    }
    // Skip intro / Skip credits / Next episode, where the server found them.
    let in_range = |r: Option<[f64; 2]>| r.filter(|r| t >= r[0] && t < r[1] - 1.0);
    let skip = if let Some(r) = in_range(p.item.intro) {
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
    };
    #[cfg(engine)]
    if let Some(cue) = p.video.as_ref().and_then(|v| v.subtitle_at(t)) {
        let bottom = if shown { 132.0 } else { 40.0 } + if skip.is_some() { 56.0 } else { 0.0 };
        root = root.child(
            col()
                .key("subtitle")
                .pin(Some(w * 0.08), None, Some(w * 0.08), Some(bottom))
                .items_center()
                .child(
                    label(cue, (w * 0.035).clamp(18.0, 28.0), 600.0, Color::WHITE)
                        .w((w * 0.84).max(1.0))
                        .align(Align::Center)
                        .wrap()
                        .max_lines(4)
                        .text_stroke(1.2, black(0.85))
                        .text_shadow(0.0, 2.0, 5.0, black(0.95)),
                ),
        );
    }
    if let Some((label_, to)) = skip {
        root = root.child(
            row()
                .key("skip")
                .pin(
                    None,
                    None,
                    Some(28.0),
                    Some(if shown { 120.0 } else { 40.0 }),
                )
                .h(46.0)
                .px(22.0)
                .radius(23.0)
                .items_center()
                .gap(8.0)
                .fill(white(0.92))
                .cursor(Cursor::Pointer)
                .hover_fill(Color::WHITE)
                .tv()
                .on_press(move |s: &mut State, tx: &mut Tx| match to {
                    Some(at) => s.seek_to(at),
                    None => s.finish_credits(tx),
                })
                .child(icon(&icons::NEXT, 16.0).color(Color::BLACK))
                .child(label(label_, 15.0, 600.0, Color::BLACK)),
        );
    }
    if !shown {
        return root;
    }
    let at = p.scrub.unwrap_or(t);
    let fraction = if dur > 0.0 { (at / dur) as f32 } else { 0.0 };
    let bar_w = (w - 56.0).max(1.0);
    let mut title = col().gap(3.0).grow(1.0).min_w(0.0).window_drag();
    if let Some(series) = &p.item.subtitle {
        title = title.child(label(series.clone(), 13.0, 500.0, white(0.7)).truncate());
    }
    // Windowed, the row sits below a band that moves the window (Windows' caption buttons sit over its right end),
    // so the clock reaches the corner as in the Compose app.
    // Android has no window to move, so the player always lays out as fullscreen there.
    let windowed = !s.fullscreen && !cfg!(target_os = "android");
    let band = if windowed { 34.0 } else { 0.0 };
    let top = row()
        .key("player-top")
        .transition(rune::Transition::opacity())
        .pin(Some(0.0), Some(0.0), Some(0.0), None)
        .h(180.0 + band)
        .pl(28.0)
        .pr(28.0)
        .pt(22.0 + band)
        .gap(16.0)
        .gradient(black(0.72), black(0.0))
        .child(
            player_circle(&icons::BACK, "Back (Esc)", 44.0)
                .tv()
                .on_press(|s: &mut State, tx: &mut Tx| s.stop(tx)),
        )
        .child(title.child(label(p.item.title.clone(), 20.0, 600.0, Color::WHITE).truncate()));
    #[cfg(engine)]
    let top = {
        let mut clock = col().items_end().gap(3.0).child(label(
            crate::backend::wall_time(0.0),
            18.0,
            600.0,
            Color::WHITE,
        ));
        if dur > 0.0 {
            let rate = p.video.as_ref().map_or(1.0, |v| v.speed());
            clock = clock.child(label(
                format!("Ends at {}", crate::backend::wall_time((dur - t) / rate)),
                13.0,
                400.0,
                white(0.7),
            ));
        }
        let top = if net::embedded() {
            top.child(
                player_circle(&icons::TV, "Play on / Devices", 44.0)
                    .tv()
                    .on_press(|s: &mut State| crate::devices::show(s, None)),
            )
        } else {
            top
        };
        let top = top.child(clock);
        if let Some(badge) = p.video.as_ref().and_then(|v| v.badge()) {
            top.child(
                el().key("quality")
                    .mt(4.0)
                    .h(28.0)
                    .px(10.0)
                    .center()
                    .radius(8.0)
                    .fill(black(0.48))
                    .border(1.0, white(0.18))
                    .hover_fill(white(0.16))
                    .cursor(Cursor::Pointer)
                    .help("Stream details")
                    .tv()
                    .on_press(|s: &mut State| {
                        if let Some(p) = &mut s.play {
                            p.stats_open = !p.stats_open;
                            p.player_menu = None;
                        }
                    })
                    .child(label(badge, 13.0, 600.0, Color::WHITE)),
            )
        } else {
            top
        }
    };
    let seek = el()
        .key("seek")
        .w(bar_w)
        .h(30.0)
        .center()
        .cursor(Cursor::Pointer)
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
            // End of the precached region in media seconds: RAM read-ahead plus the disk runway.
            #[cfg(engine)]
            let precached_end = p.stream.last.read_to + p.stream.last.disk_ahead;
            #[cfg(not(engine))]
            let precached_end = 0.0;
            let shown_t = p.time();
            let at = (d.x / d.w).clamp(0.0, 1.0) as f64 * dur;
            let up = d.phase == Phase::Up;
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
                (p.stream.last.read_to / dur) as f32
            } else {
                0.0
            };
            #[cfg(engine)]
            let loaded_disk = if dur > 0.0 && p.stream.last.disk_ahead > 0.0 {
                (((p.stream.last.read_to + p.stream.last.disk_ahead) / dur) as f32).max(loaded)
            } else {
                loaded
            };
            #[cfg(not(engine))]
            let (loaded, loaded_disk) = (0.0f32, 0.0f32);
            el().w(bar_w)
                .h(4.0)
                .radius(2.0)
                .fill(white(0.2))
                .child(
                    el().pin(Some(0.0), Some(0.0), None, Some(0.0))
                        .w(bar_w * loaded_disk.clamp(0.0, 1.0))
                        .radius(2.0)
                        .fill(white(0.27)),
                )
                .child(
                    el().pin(Some(0.0), Some(0.0), None, Some(0.0))
                        .w(bar_w * loaded.clamp(0.0, 1.0))
                        .radius(2.0)
                        .fill(white(0.4)),
                )
                .child(
                    el().pin(Some(0.0), Some(0.0), None, Some(0.0))
                        .w(bar_w * fraction.clamp(0.0, 1.0))
                        .radius(2.0)
                        .fill(Color::WHITE),
                )
        });
    let compact = w < 900.0;
    let buttons = row().gap(if compact { 6.0 } else { 10.0 }).items_center();
    // On Android, play and the ten-second skips sit large in the middle of the picture, as the Compose app's
    // transport does (and easy to reach with a thumb); the desktop keeps them at the start of the bottom row.
    #[cfg(target_os = "android")]
    {
        root = root.child(centre_transport(p, playing));
    }
    #[cfg(not(target_os = "android"))]
    let mut buttons = buttons.child(
        row()
            .key("pause")
            .h(48.0)
            .pl(14.0)
            .pr(20.0)
            .radius(24.0)
            .gap(6.0)
            .items_center()
            .fill(white(0.22))
            .hover_fill(white(0.32))
            .border(1.0, white(0.18))
            .cursor(Cursor::Pointer)
            .help("Play or pause (Space)")
            .tv_first()
            .on_press(|s: &mut State| {
                if let Some(p) = &mut s.play {
                    p.toggle();
                }
            })
            .child(
                icon(if playing { &icons::PAUSE } else { &icons::PLAY }, 26.0).color(Color::WHITE),
            )
            .child(label(
                if playing { "Pause" } else { "Play" },
                15.0,
                600.0,
                Color::WHITE,
            )),
    );
    #[cfg(target_os = "android")]
    let mut buttons = buttons;
    if p.is_live() {
        for (word, step) in [("CH −", -1), ("CH +", 1)] {
            buttons = buttons.child(
                el().h(44.0)
                    .px(14.0)
                    .radius(22.0)
                    .center()
                    .fill(white(0.22))
                    .hover_fill(white(0.32))
                    .cursor(Cursor::Pointer)
                    .help(if step < 0 {
                        "Previous channel (←)"
                    } else {
                        "Next channel (→)"
                    })
                    .tv()
                    .on_press(move |s: &mut State| s.channel(step))
                    .child(label(word, 14.0, 600.0, Color::WHITE)),
            );
        }
    } else if !cfg!(target_os = "android") {
        for (image, help, delta) in [
            (&icons::REWIND, "Back 10 s (←)", -10.0),
            (&icons::FORWARD, "Forward 10 s (→)", 10.0),
        ] {
            buttons = buttons.child(player_circle(image, help, 44.0).tv().on_press(
                move |s: &mut State| {
                    if let Some(p) = &s.play {
                        s.seek_to(p.time() + delta);
                    }
                },
            ));
        }
    }
    if !p.queue.is_empty() {
        buttons = buttons.child(
            player_circle(&icons::NEXT, "Next episode", 44.0)
                .tv()
                .on_press(|s: &mut State, tx: &mut Tx| s.next(tx)),
        );
    }
    let volume = format!(
        "{} (M) · {}% (↑/↓)",
        if p.muted { "Unmute" } else { "Mute" },
        (p.volume * 100.0).round()
    );
    // Inline volume slider beside the mute button: 0..200% (past the midpoint tick is boost,
    // applied as software gain in the audio worker). Hidden in the compact controls row.
    let volume_slider = if compact {
        el().size(0.0, 0.0)
    } else {
        let frac = (p.volume / 2.0).clamp(0.0, 1.0);
        el().key("volume-slider").w(110.0).h(30.0).center().cursor(Cursor::Pointer)
            .help("Volume (up to 200%)")
            .on_drag(move |s: &mut State, d: &mut rune::Drag, _: &mut Tx| {
                if d.w <= 0.0 { return; }
                let target = (d.x / d.w).clamp(0.0, 1.0) * 2.0;
                if let Some(p) = &mut s.play {
                    p.shown_until = s.clock + 3.0;
                    p.adjust_volume(Some(target - p.volume));
                }
            })
            .child(el().w_full().h(4.0).radius(2.0).fill(white(0.25))
                .child(el().h_full().w(110.0 * frac).fill(Color::WHITE)))
            .child(el().pin(Some(54.0), Some(9.0), None, None).size(2.0, 12.0).fill(white(0.4)))
            .child(el().pin(Some(110.0 * frac - 5.0), Some(10.0), None, None).size(10.0, 10.0).radius(5.0).fill(Color::WHITE))
    };
    buttons = buttons
        .child(
            player_circle(
                if p.muted || p.volume == 0.0 {
                    &icons::MUTE
                } else {
                    &icons::SOUND
                },
                &volume,
                44.0,
            )
            .tv()
            .on_press(|s: &mut State| {
                if let Some(p) = &mut s.play {
                    p.adjust_volume(None);
                }
            }),
        )
        .child(volume_slider)
        .child(
            label(
                if p.is_live() {
                    "● LIVE".to_string()
                } else {
                    format!("{} / {}", clock_text(at), clock_text(dur))
                },
                14.0,
                500.0,
                white(0.9),
            )
            .pl(6.0),
        )
        .child(el().grow(1.0));
    // Play on / Devices lives with the other session controls, not up by the clock.
    if net::embedded() {
        buttons = buttons.child(
            player_circle(&icons::TV, "Play on / Devices", 44.0)
                .key("player-devices")
                .tv()
                .on_press(|s: &mut State| crate::devices::show(s, None)),
        );
    }
    #[cfg(engine)]
    // Audio track switching seeks to the current position, which a live stream cannot do.
    if p.video.is_some() && !p.is_live() {
        let tracks = if compact {
            player_circle(&icons::CAPTIONS, "Audio & subtitles", 44.0)
        } else {
            row()
                .h(44.0)
                .px(20.0)
                .gap(8.0)
                .radius(22.0)
                .items_center()
                .fill(white(0.22))
                .hover_fill(white(0.32))
                .border(1.0, white(0.18))
                .cursor(Cursor::Pointer)
                .child(icon(&icons::CAPTIONS, 18.0).color(Color::WHITE))
                .child(label("Audio & subtitles", 15.0, 600.0, Color::WHITE))
        };
        buttons = buttons.child(tracks.tv().on_press(|s: &mut State| {
            if let Some(p) = &mut s.play {
                p.toggle_menu(PlayerMenu::Tracks);
            }
        }));
        let rate = p.video.as_ref().map_or(1.0, |v| v.speed());
        let speed = if rate == 1.0 {
            player_circle(&icons::SPEED, "Speed", 44.0)
        } else {
            el().size(44.0, 44.0)
                .radius(22.0)
                .center()
                .fill(white(0.22))
                .hover_fill(white(0.32))
                .border(1.0, white(0.18))
                .cursor(Cursor::Pointer)
                .help("Speed")
                .child(label(format!("{rate}×"), 13.0, 700.0, Color::WHITE))
        };
        buttons = buttons.child(speed.key("speed").tv().on_press(|s: &mut State| {
            if let Some(p) = &mut s.play {
                p.toggle_menu(PlayerMenu::Speed);
            }
        }));
    }
    // Sources and Episodes popovers (VOD with a known title; episodes only for shows).
    if p.item.tmdb.is_some() && !p.is_live() {
        buttons = buttons.child(
            player_circle(&icons::LAYERS, "Sources", 44.0)
                .key("player-sources")
                .tv()
                .on_press(|s: &mut State| s.open_player_sources()),
        );
        if p.item.show {
            buttons = buttons.child(
                player_circle(&icons::LIBRARY, "Episodes", 44.0)
                    .key("player-episodes")
                    .tv()
                    .on_press(|s: &mut State| s.open_player_episodes()),
            );
        }
    }
    // The sleep timer: each press steps 15, 30, 60, 90 minutes, then off; set, it shows the minutes left.
    let sleep = match s.sleep {
        Some((at, _)) => row()
            .h(44.0)
            .px(14.0)
            .gap(6.0)
            .radius(22.0)
            .items_center()
            .fill(white(0.32))
            .border(1.0, white(0.3))
            .cursor(Cursor::Pointer)
            .help("Sleep timer")
            .child(icon(&icons::MOON, 18.0).color(Color::WHITE))
            .child(label(
                format!("{} min", ((at - s.clock) / 60.0).ceil().max(1.0) as i64),
                14.0,
                600.0,
                Color::WHITE,
            )),
        None => player_circle(&icons::MOON, "Sleep timer", 44.0),
    };
    buttons = buttons.child(sleep.key("sleep").tv().on_press(|s: &mut State| {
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
    buttons = buttons.child(
        player_circle(&icons::ASPECT, if p.fill { "Fit" } else { "Fill" }, 44.0)
            .tv()
            .on_press(|s: &mut State| {
                if let Some(p) = &mut s.play {
                    p.fill = !p.fill;
                    s.prefs.fill = p.fill;
                    s.prefs.save();
                }
            }),
    );
    #[cfg(not(target_os = "android"))]
    let buttons = buttons.child(
        player_circle(
            &icons::FULLSCREEN,
            if s.fullscreen {
                "Exit fullscreen (F)"
            } else {
                "Fullscreen (F)"
            },
            44.0,
        )
        .tv()
        .on_press(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.fullscreen = !s.fullscreen;
            tx.set_full_screen(s.fullscreen);
        }),
    );
    let bottom = col()
        .key("player-bottom")
        .transition(rune::Transition::opacity())
        .pin(Some(0.0), None, Some(0.0), Some(0.0))
        .h(h.min(260.0))
        .px(28.0)
        .pb(22.0)
        .gap(10.0)
        .justify_end()
        .gradient(black(0.0), black(0.75));
    let bottom = if p.is_live() {
        bottom
    } else {
        bottom.child(seek)
    };
    let bottom = bottom.child(buttons.w(bar_w));
    root = root.child(top).child(bottom);
    if windowed {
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
        let x = (28.0 + bar_w * f - 32.0).clamp(8.0, w - 72.0);
        let bottom_gap = 22.0 + 48.0 + 10.0 + 30.0;
        // The bar's 4 pt line sits mid-way up the 30 pt seek row, whose bottom is 22 + 48 + 10 above the window's.
        root = root.child(
            el().key("seek-dot")
                .pin(
                    Some(28.0 + bar_w * f - 7.0),
                    None,
                    None,
                    Some(22.0 + 48.0 + 10.0 + 15.0 - 7.0),
                )
                .size(14.0, 14.0)
                .radius(7.0)
                .fill(Color::WHITE)
                .shadow(1.0, 4.0, black(0.6)),
        );
        root = root.child(
            el().key("seek-tip")
                .pin(Some(x), None, None, Some(bottom_gap))
                .w(64.0)
                .h(28.0)
                .center()
                .radius(8.0)
                .fill(black(0.75))
                .border(1.0, white(0.18))
                .child(label(clock_text(f as f64 * dur), 13.0, 600.0, Color::WHITE)),
        );
    }
    #[cfg(engine)]
    if p.stats_open {
        if let Some(v) = &p.video {
            root = root.child(stats_panel(v.as_ref(), p, t, !windowed, w));
        }
    }
    #[cfg(engine)]
    if p.player_menu == Some(PlayerMenu::Speed) {
        if let Some(v) = &p.video {
            let now = v.speed();
            let mut menu = col()
                .key("speeds")
                .pin(None, None, Some(28.0), Some(120.0))
                .w(150.0)
                .py(6.0)
                .radius(18.0)
                .fill(c(0x323234).alpha(0.9))
                .border(1.0, white(0.18));
            for rate in [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0] {
                menu = menu.child(
                    row()
                        .key(format!("speed-{rate}"))
                        .w_full()
                        .items_center()
                        .px(18.0)
                        .py(9.0)
                        .cursor(Cursor::Pointer)
                        .hover_fill(white(0.1))
                        .tv()
                        .on_press(move |s: &mut State| {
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
                                16.0,
                                600.0,
                                Color::WHITE,
                            )
                            .w(26.0),
                        )
                        .child(label(
                            if rate == 1.0 {
                                "Normal".to_string()
                            } else {
                                format!("{rate}×")
                            },
                            14.0,
                            500.0,
                            Color::WHITE,
                        )),
                );
            }
            root = root.child(menu);
        }
    }
    #[cfg(engine)]
    if p.player_menu == Some(PlayerMenu::Tracks) {
        if let Some(v) = &p.video {
            root = root.child(tracks_panel(v.as_ref(), h));
        }
    }
    root
}

/// Back ten seconds, play or pause, forward ten seconds: large, in the middle of the picture (play alone on live TV).
#[cfg(target_os = "android")]
fn centre_transport(p: &Play, playing: bool) -> El {
    let skip = |image: &'static rune::Icon, help: &str, key: &str, delta: f64| glass_circle(image, help, 64.0).key(key.to_string())
        .tv().on_press(move |s: &mut State| { if let Some(p) = &s.play { s.seek_to(p.time() + delta); } });
    let play = glass(el().key("pause").size(88.0, 88.0).radius(44.0).center(), 16.0, 0.55).gradient(white(0.2), black(0.2))
        .border_gradient(1.0, white(0.45), white(0.15)).cursor(Cursor::Pointer).help(if playing { "Pause" } else { "Play" })
        .tv_first().on_press(|s: &mut State| if let Some(p) = &mut s.play { p.toggle(); p.shown_until = s.clock + 3.0; })
        .child(icon(if playing { &icons::PAUSE } else { &icons::PLAY }, 40.0).color(Color::WHITE));
    let mut r = row().gap(48.0).items_center();
    if p.is_live() { r = r.child(play); } else {
        r = r.child(skip(&icons::REWIND, "Back 10 s", "rewind", -10.0)).child(play).child(skip(&icons::FORWARD, "Forward 10 s", "forward", 10.0));
    }
    col().key("transport").transition(rune::Transition::opacity()).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().child(r)
}

/// Stream info, laid out as the Android player's: a header with how healthily it plays, the stream's own bitrate
/// with its last minute drawn, then what is playing.
#[cfg(engine)]
fn stats_panel(v: &dyn crate::backend::Backend, p: &Play, t: f64, fullscreen: bool, w: f32) -> El {
    let st = &p.stream;
    let ahead = (st.last.read_to - t).max(0.0);
    let (health, color) = if p.loading() {
        ("Buffering", c(0xFFB74D))
    } else if st.recent_drops > 5 {
        ("Dropping frames", c(0xFFB74D))
    } else if st.last.read_to > 0.0 && ahead < 2.0 {
        ("Low buffer", c(0xFFB74D))
    } else {
        ("Smooth", c(0x66BB6A))
    };
    let mbps = |b: f32| format!("{:.1}", b / 1e6);
    let header = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(label("Stream info", 17.0, 700.0, Color::WHITE).grow(1.0))
        .child(el().size(8.0, 8.0).radius(4.0).fill(color))
        .child(label(health, 13.0, 500.0, color));
    // The last minute as paired bars (stream bitrate white, download blue), scaled to the higher peak.
    let peak = st
        .history
        .iter()
        .copied()
        .fold(1.0f32, f32::max)
        .max(st.down_hist.iter().copied().fold(0.0f32, f32::max))
        * 1.15;
    let mut graph = row().w_full().h(48.0).gap(1.0).items_end();
    for i in 0..60 {
        let mut slot = row().grow(1.0).gap(1.0).items_end();
        let (mut any, mut bh, mut dh) = (false, 0.0f32, 0.0f32);
        if let Some(b) = st.history.get(i) {
            bh = (*b / peak * 48.0).max(1.0);
            any = true;
        }
        if let Some(d) = st.down_hist.get(i) {
            dh = (*d / peak * 48.0).max(1.0);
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
    let mut disk_graph = row().w_full().h(18.0).gap(1.0).items_end();
    for i in 0..60 {
        match st.disk_hist.get(i) {
            Some(d) => {
                disk_graph = disk_graph.child(
                    el().grow(1.0)
                        .h((*d / disk_peak * 18.0).max(1.0))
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
    let fmt_ahead = |s: f64| {
        if s >= 60.0 {
            format!("{}:{:02}", (s / 60.0) as i64, (s % 60.0) as i64)
        } else {
            format!("{s:.0} s")
        }
    };
    let disk_ahead = st.last.disk_ahead.max(0.0);
    let down_label = if st.last.network_bytes.is_some() {
        "Download"
    } else {
        "Read rate"
    };
    let left = col()
        .w(280.0)
        .gap(6.0)
        .child(
            row()
                .w_full()
                .gap(20.0)
                .child(
                    col()
                        .gap(2.0)
                        .child(label("Bitrate", 13.0, 500.0, white(0.55)))
                        .child(label(
                            if st.bitrate > 0.0 {
                                format!("{} Mb/s", mbps(st.bitrate))
                            } else {
                                "Measuring…".into()
                            },
                            24.0,
                            700.0,
                            Color::WHITE,
                        )),
                )
                .child(
                    col()
                        .gap(2.0)
                        .child(label(down_label, 13.0, 500.0, white(0.55)))
                        .child(label(
                            if st.download > 0.0 || st.last.network_bytes.is_some() {
                                format!("{} Mb/s", mbps(st.download))
                            } else {
                                "—".into()
                            },
                            24.0,
                            700.0,
                            c(0x7FB3FF),
                        )),
                ),
        )
        .child(graph)
        .child(disk_graph)
        .child(label(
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
            12.0,
            500.0,
            white(0.55),
        ).wrap())
        .child(label(
            match st.last.ram_bytes {
                Some(bytes) => format!("RAM buffer  {} · {:.0} / 192 MiB", fmt_ahead(ahead), bytes as f64 / 1048576.0),
                None => format!("RAM buffer  {}", fmt_ahead(ahead)),
            },
            13.0, 600.0, Color::WHITE,
        ).wrap())
        .child(label(
            format!("Disk ahead  {} · total {} (est.)", fmt_ahead(disk_ahead), fmt_ahead(ahead + disk_ahead)),
            13.0, 600.0, Color::WHITE,
        ).wrap())
        .child(label(
            if st.last.cache_size > 0 {
                format!("Disk cache  {:.2} GiB · file {:.2} GiB",
                    st.last.cached_bytes as f64 / (1u64 << 30) as f64,
                    st.last.cache_size as f64 / (1u64 << 30) as f64)
            } else {
                "No disk cache".into()
            },
            12.0, 500.0, white(0.55),
        ).wrap());
    let mut rows = v.facts(st.last.fps);
    if st.last.shown > 0 {
        rows.push((
            "Dropped frames",
            format!("{} of {}", st.last.dropped, st.last.shown + st.last.dropped),
        ));
    }
    let rate = v.speed();
    if rate != 1.0 {
        rows.push(("Speed", format!("{rate}×")));
    }
    let mut right = col().grow(1.0).gap(5.0).min_w(0.0);
    for (k, val) in rows {
        right = right.child(
            row()
                .w_full()
                .gap(10.0)
                .child(label(k, 13.0, 500.0, white(0.55)).grow(1.0))
                .child(label(val, 13.0, 500.0, Color::WHITE).truncate().min_w(0.0)),
        );
    }
    // Narrow windows (and 150% interface size) stack the facts under the rates instead of
    // squeezing both columns past reading.
    let width = (w - 56.0).clamp(320.0, 660.0);
    let body = if width >= 620.0 {
        row().w_full().gap(24.0).child(left).child(right)
    } else {
        col().w_full().gap(10.0).child(left).child(right)
    };
    col()
        .key("stats")
        .pin(
            None,
            Some(80.0 + if fullscreen { 0.0 } else { 34.0 }),
            Some(28.0),
            None,
        )
        .w(width)
        .px(20.0)
        .py(16.0)
        .gap(10.0)
        .radius(18.0)
        .fill(c(0x323234).alpha(0.9))
        .border(1.0, white(0.18))
        .child(header)
        .child(body)
}

#[cfg(engine)]
fn tracks_panel(v: &dyn crate::backend::Backend, h: f32) -> El {
    let tracks = v.tracks();

    let mut panel = row().key("tracks").pin(None, None, Some(28.0), Some(120.0))
        .radius(18.0).fill(c(0x323234).alpha(0.9)).border(1.0, white(0.18));
    for (kind, heading) in [(1, "Audio"), (2, "Subtitles")] {
        let selected = if kind == 1 { v.audio_track() } else { v.subtitle_track() };
        let choose = move |index| move |s: &mut State| {
            if let Some(p) = &mut s.play {
                if let Some(v) = &p.video {
                    if kind == 1 { v.select_audio(index); } else { v.select_subtitle(index); }
                }
                p.player_menu = None;
                p.shown_until = s.clock + 3.0;
            }
        };
        let mut list = col().key(heading).w_full().max_h((h - 250.0).clamp(80.0, 320.0))
            .scroll(ScrollSpec { stick_bottom: false });
        if kind == 2 {
            list = list.child(row().key("subtitle-off").w_full().items_center().px(18.0).py(10.0)
                .cursor(Cursor::Pointer).hover_fill(white(0.1)).tv().on_press(choose(-1))
                .child(label(if selected < 0 { "✓" } else { "" }, 16.0, 600.0, Color::WHITE).w(26.0))
                .child(label("Off", 14.0, 500.0, Color::WHITE)));
        } else if selected < 0 {
            list = list.child(label("No audio", 14.0, 400.0, white(0.6)).px(18.0).py(10.0));
        }
        for track in tracks.iter().filter(|t| t.kind == kind) {
            let index = track.index;
            let enabled = kind == 1 || track.text_subtitle;
            let mut words = col().w(198.0)
                .child(label(track.label.clone(), 14.0, 500.0, white(if enabled { 1.0 } else { 0.45 })).wrap().max_lines(2));
            if !enabled {
                words = words.child(label("(image subtitles aren't supported)", 12.0, 400.0, white(0.55)).wrap());
            }
            let mut option = row().key(format!("track-{index}")).w_full().items_center().px(18.0).py(10.0)
                .child(label(if index == selected { "✓" } else { "" }, 16.0, 600.0, Color::WHITE).w(26.0))
                .child(words);
            if enabled {
                option = option.cursor(Cursor::Pointer).hover_fill(white(0.1)).tv().on_press(choose(index));
            }
            list = list.child(option);
        }
        panel = panel.child(col().w(260.0).py(10.0)
            .child(label(heading, 12.0, 600.0, white(0.6)).px(18.0).py(6.0)).child(list));
    }
    panel
}

// ---- settings -------------------------------------------------------------------------------------------------

/// Settings, laid out as Rune's settings example: titled sections of rows, a label (and a line under it) on the left,
/// the control on the right.
/// The jaskTV Server page: the connected core's status (embedded here, or the hand-entered server),
/// the API keys it holds, its playlists, and a door to its web panel. Keys are entered here too —
/// same fields as in Settings, since one core holds them whichever page saves.
fn server_page(s: &State, w: f32) -> El {
    let (pad, width) = (
        page_start() + 48.0,
        (w - page_start() - 96.0).clamp(260.0, 760.0),
    );
    #[cfg(target_os = "android")]
    let (pad, width) = if compact() {
        (16.0, w - 32.0)
    } else {
        (pad, width)
    };
    let health = s.server_health.as_ref();
    let (_disc_name, disc_detail) = server_labels(&s.server);
    let name = health.and_then(|h| h["name"].as_str()).map(str::to_string).unwrap_or_else(|| "jaskTV Server".to_string());
    let detail = match health {
        None => "Not checked yet — Refresh asks the server.".to_string(),
        Some(h) if h["unreachable"].as_bool() == Some(true) => format!("Unreachable at {}. Check the address in Settings → Your server.", net::base()),
        Some(h) => {
            let version = h["version"].as_str().unwrap_or("?");
            let account = match h["account"].as_str() {
                Some("signed_in") => "signed in",
                Some("signing_in") => "signing in",
                _ => "standalone",
            };
            format!("Version {version} · {account} · {disc_detail}")
        }
    };
    let playlists_desc = match &s.playlists {
        Some(list) if !list.is_empty() => format!("{}: {}", list.len(), list.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")),
        Some(_) => "No playlists yet — add one in Settings.".to_string(),
        None => "Loading…".to_string(),
    };
    let mut keys = vec![
        setting("TMDB API key", Some("Free from themoviedb.org → Settings → API. Without a key, libraries stay blank."), el()),
        el().w_full().px(18.0).pb(8.0).child(
            row().w_full().gap(10.0).items_center()
                .child(text_field(&s.tmdb_key_edit, "tmdb-key", "Paste your TMDB key", |s| &mut s.tmdb_key_edit))
                .child(button("save-tmdb-server", "Save", |s, _tx| s.save_tmdb_key())),
        ),
    ];
    if let Some(h) = &s.tmdb_hint {
        keys.push(el().w_full().px(18.0).pb(10.0).child(label(format!("Core holds a key ({h})"), 12.5, 400.0, c(DIM))));
    }
    keys.push(setting("OMDB API key", Some("Free from omdbapi.com. IMDb, Rotten Tomatoes and Metacritic scores on title pages; without a key the server skips them. Leave blank and Save to clear either key."), el()));
    keys.push(
        el().w_full().px(18.0).pb(8.0).child(
            row().w_full().gap(10.0).items_center()
                .child(text_field(&s.omdb_key_edit, "omdb-key", "Paste your OMDB key", |s| &mut s.omdb_key_edit))
                .child(button("save-omdb-server", "Save", |s, _tx| s.save_omdb_key())),
        ),
    );
    if let Some(h) = &s.omdb_hint {
        keys.push(el().w_full().px(18.0).pb(10.0).child(label(format!("Core holds a key ({h})"), 12.5, 400.0, c(DIM))));
    }
    let page = col().key("server").pl(pad).pt(page_header() + 16.0).pb(64.0).gap(28.0).w(pad + width);
    #[cfg(target_os = "android")]
    let page = page.child(label("Server", 30.0, 700.0, c(INK)));
    page.child(section("Status", vec![
            setting(&name, Some(&detail), button("refresh-server-page", "Refresh", |s, _tx| s.load_server_health())),
            setting("Playlists", Some(&playlists_desc), button("server-manage-playlists", "Manage", |s, tx| s.select(Dest::Settings, tx))),
            setting("Web panel", Some("This server's own control panel in the browser: downloads, services, updates."),
                button("open-panel-server", "Open", |_, tx| { let _ = tx.open_url(&net::url("/")); })),
        ]))
        .child(section("API keys", keys))
}


fn settings_page(s: &State, w: f32) -> El {
    let p = &s.prefs;
    let (pad, width) = (
        page_start() + 48.0,
        (w - page_start() - 96.0).clamp(260.0, 760.0),
    );
    #[cfg(target_os = "android")]
    let (pad, width) = if compact() {
        (16.0, w - 32.0)
    } else {
        (pad, width)
    };
    let (server_name, server_detail) = server_labels(&s.server);
    let matching = s
        .matching
        .as_ref()
        .map(|m| format!("{}\n{}", m.film_summary, m.show_summary));
    let size_now = format!("Automatic ({:.0}%)", s.fit_zoom * 100.0);
    let engine = if cfg!(windows) {
        "FFmpeg 8.1, decoding on the GPU (D3D11), straight from the file"
    } else if cfg!(target_os = "android") {
        "mpv, decoding with MediaCodec on the GPU, straight from the file"
    } else {
        "The server's stream, played by the browser"
    };
    col().key("settings").pl(pad).pt(header() + 16.0).pb(64.0).gap(28.0).w(pad + width)
        .child(label("Settings", 30.0, 700.0, c(INK)))
        .child(section("Appearance", vec![
            setting("Interface size", Some(if p.size == 0 { size_now.as_str() } else { "Everything at this scale" }),
                segmented("size", &["Auto", "100%", "115%", "130%", "150%"], match p.size { 100 => 1, 115 => 2, 130 => 3, 150 => 4, _ => 0 },
                    |s, i, tx| s.set_prefs(|p| p.size = [0, 100, 115, 130, 150][i], tx))),
            setting("Glass", Some("How much of the page shows through the sidebar, menus and buttons"),
                segmented("glass", &["Clear", "Frosted", "Solid"], p.glass as usize, |s, i, tx| s.set_prefs(|p| p.glass = i as u8, tx))),
            setting("Background", Some("The colour behind the pages, taken from the art on screen"),
                segmented("background", &["Moving", "Still", "Off"], p.background as usize, |s, i, tx| s.set_prefs(|p| p.background = i as u8, tx))),
            setting("Reduce motion", Some("Pages and panels change without sliding"),
                toggle("reduce-motion", p.reduce_motion, |s, tx| s.set_prefs(|p| p.reduce_motion = !p.reduce_motion, tx))),
        ]))
        .child(section("Account", account_rows(s)))
        .child(section("Playlists", playlist_rows(s)))
        .child(section("Server", vec![
            setting(server_name, Some(&server_detail), button("refresh-server", "Refresh", |s, _| { if s.server_due.is_finite() { s.check_servers(); } })),
            setting("TMDB matching", matching.as_deref(), button("refresh-matching", "Refresh", |s, _| s.load_matching())),
            setting("Core", Some(&net::base()), button("open-dashboard", "Open dashboard", |_, tx| { let _ = tx.open_url(&net::url("/")); })),
        ]))
        .child(section("Playback", vec![
            setting("Preferred source resolution", Some("Match display chooses the best available version at or below your screen resolution"),
                segmented("source-height", &["Display", "Highest", "720p", "1080p", "1440p", "4K"],
                    [0, 1, 720, 1080, 1440, 2160].iter().position(|h| *h == p.source_height).unwrap_or(0),
                    |s, i, tx| s.set_source_height([0, 1, 720, 1080, 1440, 2160][i], tx))),
            #[cfg(engine)]
            setting("Play next episode automatically", None,
                toggle("autoplay", p.autoplay, |s, tx| s.set_prefs(|p| p.autoplay = !p.autoplay, tx))),
            #[cfg(target_os = "android")]
            setting("Match frame rate", Some("On a TV, switch the screen's refresh rate to suit what's playing"),
                toggle("match-fps", p.match_frame_rate, |s, tx| s.set_prefs(|p| p.match_frame_rate = !p.match_frame_rate, tx))),
            #[cfg(engine)]
            setting("Audio language", None,
                segmented("audio-language", &["File's default", "English", "Original"], p.audio_language as usize,
                    |s, i, tx| s.set_prefs(|p| p.audio_language = i as u8, tx))),
            #[cfg(engine)]
            setting("Subtitles", None,
                segmented("subtitles", &["Off", "English", "When the audio isn't English"], p.subtitles as usize,
                    |s, i, tx| s.set_prefs(|p| p.subtitles = i as u8, tx))),
            setting("Player", Some(engine), el()),
            setting("Keys", Some("Space or K play and pause · ← → 10 s · ↑ ↓ volume · M mute · F full screen · Esc back"), el()),
        ]))
        .child(section("Parental controls", parental_rows(s)))
        .child(section("About", vec![
            setting("jaskTV for Windows and the web", Some(concat!("Version ", env!("CARGO_PKG_VERSION"), " · built with Rune")), el()),
        ]))
}

/// Settings > Account: whether syncing is on, the TMDB key libraries need, and a hand-entered server.
fn account_rows(s: &State) -> Vec<El> {
    let mut rows = Vec::new();
    if s.in_account() {
        rows.push(setting(
            "Account",
            Some("Signed in — playlists, settings and watch state sync to your other devices."),
            button("sign-out", "Sign out", |s, _tx| s.sign_out()),
        ));
    } else {
        rows.push(setting("Account", Some("Not signed in. Signing in is optional — everything here works without it, and syncs once you do."), button("open-sign-in", "Sign in", |s, _tx| s.open_sign_in())));
    }
    if let Some(n) = &s.account_note {
        rows.push(
            el().w_full()
                .px(18.0)
                .pb(10.0)
                .child(label(n.clone(), 12.5, 400.0, c(DIM)).wrap()),
        );
    }
    rows.push(setting(
        "TMDB API key",
        Some("Free from themoviedb.org → Settings → API. Without a key, libraries stay blank."),
        el(),
    ));
    rows.push(
        el().w_full().px(18.0).pb(8.0).child(
            row()
                .w_full()
                .gap(10.0)
                .items_center()
                .child(text_field(
                    &s.tmdb_key_edit,
                    "tmdb-key",
                    "Paste your TMDB key",
                    |s| &mut s.tmdb_key_edit,
                ))
                .child(button("save-tmdb", "Save", |s, _tx| s.save_tmdb_key())),
        ),
    );
    if let Some(h) = &s.tmdb_hint {
        rows.push(el().w_full().px(18.0).pb(10.0).child(label(
            format!("Core holds a key ({h})"),
            12.5,
            400.0,
            c(DIM),
        )));
    }
    rows.push(setting("OMDB API key", Some("Free from omdbapi.com. IMDb, Rotten Tomatoes and Metacritic scores on title pages; without a key the server skips them. Leave blank and Save to clear either key."), el()));
    rows.push(
        el().w_full().px(18.0).pb(8.0).child(
            row()
                .w_full()
                .gap(10.0)
                .items_center()
                .child(text_field(
                    &s.omdb_key_edit,
                    "omdb-key",
                    "Paste your OMDB key",
                    |s| &mut s.omdb_key_edit,
                ))
                .child(button("save-omdb", "Save", |s, _tx| s.save_omdb_key())),
        ),
    );
    if let Some(h) = &s.omdb_hint {
        rows.push(el().w_full().px(18.0).pb(10.0).child(label(
            format!("Core holds a key ({h})"),
            12.5,
            400.0,
            c(DIM),
        )));
    }
    rows.push(setting("Your server", Some("Point this app at a jaskTV server by address instead of the built-in core. Blank: the built-in core."), el()));
    rows.push(
        el().w_full().px(18.0).pb(8.0).child(
            col()
                .w_full()
                .gap(8.0)
                .child(text_field(
                    &s.server_addr_edit,
                    "server-addr",
                    "https://192.168.1.20:7000",
                    |s| &mut s.server_addr_edit,
                ))
                .child(text_field(
                    &s.server_secret_edit,
                    "server-secret",
                    "Access secret (if it has one)",
                    |s| &mut s.server_secret_edit,
                )),
        ),
    );
    rows.push(
        el().w_full().px(18.0).pb(12.0).child(
            row()
                .gap(10.0)
                .child(button("set-server", "Use this server", |s, _tx| {
                    s.set_manual_server(
                        s.server_addr_edit.text.clone(),
                        s.server_secret_edit.text.clone(),
                    )
                }))
                .child(button("clear-server", "Use built-in core", |s, _tx| {
                    s.set_manual_server(String::new(), String::new())
                })),
        ),
    );
    rows
}

/// Settings > Playlists: what core holds, and the add form (the welcome's playlist path lands here).
fn playlist_rows(s: &State) -> Vec<El> {
    let mut rows = vec![setting("Playlists", Some("Xtream, M3U and Stalker playlists. They sync to your account when you sign in; until then they live on this device's server."), el())];
    match &s.playlists {
        None => rows.push(el().w_full().px(18.0).py(8.0).child(label(
            "Loading…",
            13.0,
            400.0,
            c(DIM),
        ))),
        Some(list) if list.is_empty() => rows.push(el().w_full().px(18.0).py(8.0).child(label(
            "No playlists yet — add one below.",
            13.0,
            400.0,
            c(DIM),
        ))),
        Some(list) => {
            for p in list {
                rows.push(playlist_row(p));
            }
        }
    }
    if let Some(n) = &s.playlist_note {
        rows.push(
            el().w_full()
                .px(18.0)
                .pt(6.0)
                .child(label(n.clone(), 12.5, 400.0, c(DIM)).wrap()),
        );
    }
    if s.adding_playlist {
        rows.extend(add_playlist_form(s));
    } else {
        rows.push(el().w_full().px(18.0).py(12.0).child(button(
            "add-playlist-open",
            "Add a playlist",
            |s, _tx| s.adding_playlist = true,
        )));
    }
    rows
}

fn playlist_row(p: &crate::PlaylistRow) -> El {
    let kind = match p.kind.as_str() {
        "XTREAM" => "Xtream",
        "M3U" => "M3U playlist",
        "STALKER" => "Stalker",
        other => other,
    };
    let host = p
        .url
        .split("://")
        .nth(1)
        .and_then(|r| r.split('/').next())
        .unwrap_or(&p.url);
    let detail = if !p.username.is_empty() {
        format!("{}@{host}", p.username)
    } else if !p.mac_address.is_empty() {
        p.mac_address.clone()
    } else {
        host.to_string()
    };
    let name = if p.name.is_empty() {
        detail.clone()
    } else {
        p.name.clone()
    };
    let (uid, on) = (p.uid.clone(), p.enabled);
    let uid_toggle = uid.clone();
    el().w_full().px(18.0).py(10.0).child(
        row()
            .w_full()
            .gap(12.0)
            .items_center()
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(label(name, 14.0, 600.0, white(1.0)).truncate())
                    .child(label(format!("{kind} · {detail}"), 12.5, 400.0, c(DIM)).truncate()),
            )
            .child(
                el().key(format!("pl-toggle-{uid}"))
                    .w(44.0)
                    .h(24.0)
                    .radius(12.0)
                    .cursor(Cursor::Pointer)
                    .tv()
                    .fill(if on { white(0.9) } else { white(0.14) })
                    .border(1.0, white(0.12))
                    .on_press(move |s: &mut State, _tx: &mut Tx| {
                        s.set_playlist_enabled(uid_toggle.clone(), !on)
                    })
                    .child(
                        el().size(20.0, 20.0)
                            .radius(10.0)
                            .absolute(if on { 21.0 } else { 3.0 }, 3.0)
                            .fill(if on { c(0x111111) } else { white(1.0) }),
                    ),
            )
            .child(
                el().key(format!("pl-remove-{uid}"))
                    .h(32.0)
                    .px(12.0)
                    .radius(16.0)
                    .center()
                    .cursor(Cursor::Pointer)
                    .tv()
                    .on_press(move |s: &mut State, _tx: &mut Tx| s.remove_playlist(uid.clone()))
                    .child(label("Remove", 13.0, 600.0, c(DIM))),
            ),
    )
}

fn add_playlist_form(s: &State) -> Vec<El> {
    let url_hint = match s.pl_kind { 1 => "https://example.com/list.m3u", 2 => "http://portal.example:8080", _ => "http://provider.example:8000" };
    let mut fields = col().w_full().gap(8.0)
        .child(text_field(&s.pl_name, "pl-name", "Name (optional)", |s| &mut s.pl_name))
        .child(text_field(&s.pl_url, "pl-url", url_hint, |s| &mut s.pl_url));
    fields = match s.pl_kind {
        2 => fields.child(text_field(&s.pl_mac, "pl-mac", "MAC address (AA:BB:CC:DD:EE:FF)", |s| &mut s.pl_mac)),
        1 => fields,
        _ => fields.child(text_field(&s.pl_user, "pl-user", "Xtream username", |s| &mut s.pl_user))
            .child(text_field(&s.pl_pass, "pl-pass", "Xtream password", |s| &mut s.pl_pass)),
    };
    vec![
        setting("Kind", None, segmented("pl-kind", &["Xtream", "M3U", "Stalker"], s.pl_kind as usize, |s, i, tx| { s.pl_kind = i as u8; s.stir(tx); })),
        el().w_full().px(18.0).pt(4.0).child(fields),
        el().w_full().px(18.0).py(12.0).child(row().gap(10.0)
            .child(button("add-playlist", "Add playlist", |s, _tx| s.add_playlist()))
            .child(button("cancel-playlist", "Cancel", |s, _tx| s.adding_playlist = false))),
    ]
}

fn section(title: &str, rows: Vec<El>) -> El {
    let n = rows.len();
    let mut card = glass(col().w_full().radius(18.0), 32.0, 0.38).border_gradient(1.0, white(0.22), white(0.07));
    for (i, r) in rows.into_iter().enumerate() {
        card = card.child(r);
        if i + 1 < n { card = card.child(el().mx(18.0).h(1.0).fill(white(0.07))); }
    }
    col().w_full().gap(10.0).child(label(title.to_uppercase(), 11.0, 600.0, white(0.45)).pl(4.0)).child(card)
}

fn setting(title: &str, sub: Option<&str>, control: El) -> El {
    let mut words =
        col()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .gap(3.0)
            .child(label(title, 14.0, 600.0, c(INK)));
    if let Some(sub) = sub {
        words = words.child(label(sub, 12.0, 400.0, white(0.55)).wrap());
    }
    row()
        .w_full()
        .min_h(60.0)
        .px(18.0)
        .py(12.0)
        .gap(20.0)
        .items_center()
        .child(words)
        .child(control)
}

fn segmented(
    key: &'static str,
    options: &'static [&'static str],
    on: usize,
    pick: fn(&mut State, usize, &mut Tx),
) -> El {
    // Shrinkable and wrapping: at 150% interface size (or on a phone) a long option list wraps
    // onto a second line inside its setting row instead of spilling past the window edge.
    row()
        .key(format!("seg-{key}"))
        .flex_wrap()
        .shrink()
        .padding(3.0)
        .gap(2.0)
        .radius(16.0)
        .fill(white(0.08))
        .border(1.0, white(0.08))
        .children(options.iter().enumerate().map(move |(i, o)| {
            let sel = i == on;
            el().key(format!("seg-{key}-{i}"))
                .h(26.0)
                .px(12.0)
                .radius(13.0)
                .center()
                .cursor(Cursor::Pointer)
                .fill(if sel { white(0.92) } else { white(0.0) })
                .hover_fill(if sel { white(0.92) } else { white(0.1) })
                .tv()
                .on_press(move |s: &mut State, tx: &mut Tx| pick(s, i, tx))
                .child(label(
                    *o,
                    12.5,
                    600.0,
                    if sel { c(0x111111) } else { c(0xD8D8D8) },
                ))
        }))
}

fn toggle(key: &'static str, on: bool, flip: fn(&mut State, &mut Tx)) -> El {
    el().key(format!("toggle-{key}")).w(44.0).h(26.0).radius(13.0).cursor(Cursor::Pointer)
        .fill(if on { white(0.9) } else { white(0.14) }).border(1.0, white(0.12))
        .tv().on_press(move |s: &mut State, tx: &mut Tx| flip(s, tx))
        .child(el().size(20.0, 20.0).radius(10.0).absolute(if on { 21.0 } else { 3.0 }, 3.0).fill(if on { c(0x111111) } else { white(0.85) }))
}

fn button(key: &'static str, text_: &str, press: fn(&mut State, &mut Tx)) -> El {
    el().key(key).h(32.0).px(14.0).radius(16.0).center().cursor(Cursor::Pointer).fill(white(0.12)).hover_fill(white(0.2)).border(1.0, white(0.12))
        .tv().on_press(move |s: &mut State, tx: &mut Tx| press(s, tx))
        .child(label(text_, 13.0, 600.0, Color::WHITE))
}

/// One text field, as the sign-in page's fields are drawn: a fixed-height centred row carrying the
/// chrome, with the input growing inside it. (Styling the bare input, or a plain box, collapsed to
/// its intrinsic width — an empty input measures ~0 — so the placeholder spilled over neighbours.)
fn text_field(edit: &rune::TextEdit, key: &'static str, hint: &str, pick: fn(&mut State) -> &mut rune::TextEdit) -> El {
    row().grow(1.0).shrink().min_w(0.0).h(44.0).radius(12.0).px(14.0).items_center()
        .fill(white(0.06)).border(1.0, white(0.12)).cursor(Cursor::Text)
        .child(text_input(edit, TextStyle::new(14.0, 400.0)).key(key).label(hint)
            .placeholder(hint, c(0x8A8A8A)).color(white(1.0)).grow(1.0).shrink().min_w(0.0).on_edit(pick))
}

/// The one-time first-open choice. Every path sets Prefs::welcomed, so this never comes back;
/// the same choices stay reachable in Settings.
fn welcome_page(s: &State, w: f32, _h: f32) -> El {
    let choice = |key: &'static str, title: &'static str, why: &'static str, press: fn(&mut State, &mut Tx)| {
        el().key(key).w_full().h(64.0).px(18.0).radius(14.0).fill(white(0.08)).border(1.0, white(0.14))
            .cursor(Cursor::Pointer).tv().on_press(move |s: &mut State, tx: &mut Tx| press(s, tx))
            .child(col().w_full().gap(2.0)
                .child(label(title, 16.0, 600.0, white(1.0)))
                .child(label(why, 12.5, 400.0, c(DIM))))
    };
    col().key("welcome").w_full().h_full().items_center().justify_center().fill(c(CANVAS))
        .child(col().w(w.min(440.0)).px(24.0).gap(12.0)
            .child(label("Welcome to jaskTV", 28.0, 600.0, white(1.0)))
            .child(label("Watch from your own playlists and files. Signing in is optional — it only turns syncing on, so your playlists, settings and watch state follow you to your other devices.", 13.5, 400.0, c(DIM)))
            .child(choice("welcome-signin", "Sign in", "Sync everything to your other devices", |s, _tx| s.open_sign_in()))
            .child(choice("welcome-playlist", "Add a playlist", "Xtream, M3U or Stalker — nothing to sign up for", |s, tx| { s.mark_welcomed(); s.adding_playlist = true; s.select(Dest::Settings, tx); }))
            .child(choice("welcome-server", "Use a server near you", "A jaskTV server on this network, by address", |s, tx| { s.mark_welcomed(); s.select(Dest::Settings, tx); }))
            .child(choice("welcome-skip", "Not now", "Browse whatever is here; set up later in Settings", |s, tx| { s.mark_welcomed(); s.stir(tx); }))
            .child(label("You'll also need a free TMDB API key (themoviedb.org → Settings → API) — without it, libraries stay blank. Add it in Settings > Account any time.", 12.0, 400.0, c(DIM))))
}

// ---- Sign in ---------------------------------------------------------------------------------------------------

/// Signing this app's core in to the account: from the phone (as a TV signs in), or with email and password.
fn sign_in_page(s: &State, w: f32, h: f32) -> El {
    let a = s.account.clone().unwrap_or_default();
    let phone = match &a.pairing {
        Some(p) => {
            let n = p.qr.len().max(1) as f32;
            let m = (232.0 / n).floor().max(2.0);
            // Each row's dark runs as one block each, on white with a quiet margin.
            let qr = p.qr.iter().enumerate().fold(col().px(4.0 * m).py(4.0 * m).fill(Color::WHITE).radius(12.0), |q, (y, line)| {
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
            });
            col().gap(16.0).items_center()
                .child(label("With your phone", 18.0, 700.0, Color::WHITE))
                .child(label("jaskTV → Settings → Account → Sign in a TV, then scan this code", 13.0, 400.0, c(DIM)))
                .child(qr)
                .child(label(format!("or enter  {} {}", &p.code[..4.min(p.code.len())], &p.code[4.min(p.code.len())..]), 16.0, 600.0, Color::WHITE))
                .child(label(format!("Your phone should show {}", p.fingerprint), 12.0, 400.0, c(DIM)))
        }
        None => col().child(label("Getting a code for your phone…", 14.0, 400.0, c(DIM))),
    };
    // A phone or tablet signs in with email first and needs no code to scan; the QR is for a TV.
    let fw = 300.0f32.min(w - 48.0).max(200.0);
    let field = |edit: &rune::TextEdit, key: &'static str, hint: &str, pick: fn(&mut State) -> &mut rune::TextEdit| {
        row().w(fw).h(44.0).radius(22.0).px(18.0).items_center().fill(white(0.07)).border(1.0, white(0.12)).cursor(Cursor::Text)
            .child(text_input(edit, TextStyle::new(14.0, 400.0)).key(key).label(hint).placeholder(hint, c(0x8A8A8A))
                .color(c(0xF5F5F5)).grow(1.0).shrink().on_edit(pick))
    };
    let mut form = col().gap(12.0).items_center()
        .child(label("With email and password", 18.0, 700.0, Color::WHITE))
        .child(field(&s.email, "sign-email", "Email", |s| &mut s.email))
        .child(field(&s.password, "sign-password", "Password", |s| &mut s.password))
        .child(el().key("sign-in").w(fw).h(44.0).radius(22.0).center().cursor(Cursor::Pointer)
            .fill(white(0.22)).hover_fill(white(0.32)).border(1.0, white(0.18))
            .tv().on_press(|s: &mut State| if !s.signing_in { s.sign_in() })
            .child(label(if s.signing_in { "Signing in…" } else { "Sign in" }, 14.0, 600.0, Color::WHITE)));
    if let Some(n) = &s.sign_in_note { form = form.child(label(n.clone(), 13.0, 400.0, c(0xFF9A8A)).wrap().max_w(fw)); }
    if !on_tv() && cfg!(target_os = "android") {
        let body = col().w(w).min_h(h).items_center().justify_center().gap(28.0).py(32.0).px(24.0)
            .child(label("Sign in to jaskTV", 26.0, 800.0, Color::WHITE))
            .child(form);
        return el().w_full().h_full().fill(c(CANVAS))
            .child(col().key("sign-scroll").w_full().h_full().scroll(ScrollSpec { stick_bottom: false }).child(body));
    }
    el().w_full().h_full().fill(c(CANVAS))
        .child(el().key("drag").pin(Some(0.0), Some(0.0), Some(140.0), None).h(header()).window_drag())
        .child(col().w(w).h(h).center().gap(36.0)
            .child(label("Sign in to jaskTV", 28.0, 800.0, Color::WHITE))
            .child(row().gap(64.0).items_center().child(phone).child(el().w(1.0).h(280.0).fill(white(0.12))).child(form)))
}
