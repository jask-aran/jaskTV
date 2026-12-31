//! The pieces Live TV's pages share: the Sport / TV / Guide switch, chips, watch rows, logos and headings, sized for
//! the four kinds of screen it's drawn on.
use super::feed::*;
use super::*;
use crate::{t, tf};
use rune::Spring;

pub(super) const RED: u32 = 0xE5484D;
pub(super) const RED_TEXT: u32 = 0xFF8A8D;
pub(super) const RED_FILL: u32 = 0x2A1516;
pub(super) const GREEN: u32 = 0x5FD39A;
pub(super) const AMBER: u32 = 0xF0B429;
pub(super) const TILE_FILL: u32 = 0x171717;
pub(super) const ROW_FILL: u32 = 0x232323;
pub(super) const ON_FILL: u32 = 0x2B2B2B;
pub(super) const PAPER: u32 = 0xF3F1ED;

/// How a page is laid out: a phone's single column, or a list with (Wide) a panel beside it. A TV has the room of a
/// desktop window (`tv_metrics::LIVE_ZOOM`) and its pages.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Fit { Phone, Medium, Wide }

#[derive(Clone, Copy)]
pub(super) struct Page { pub fit: Fit, tv: bool, pub inset: f32, pub width: f32, pub panel: f32 }

impl Page {
    /// The same page, no wider than this.
    pub fn within(self, w: f32) -> Page { Page { width: self.width.min(w), ..self } }
    pub fn of(w: f32) -> Page {
        let tv = on_tv();
        let inset = page_start() + if desktop_layout() { 28.0 } else { content_inset() };
        let right = if tv { right_pad() } else if desktop_layout() { 28.0 } else { inset };
        let width = (w - inset - right).max(240.0);
        let fit = if width < 640.0 { Fit::Phone } else if width < 960.0 { Fit::Medium } else { Fit::Wide };
        Page { fit, tv, inset, width, panel: (width * 0.37).clamp(340.0, 500.0) }
    }
    /// It's gone about with a remote.
    pub fn tv(self) -> bool { self.tv }
    pub fn phone(self) -> bool { self.fit == Fit::Phone }
    pub fn wide(self) -> bool { self.fit == Fit::Wide }
    /// Lists have a panel beside them for the one chosen. Not on a TV: a remote would have to cross to it, so there OK opens
    /// a page of its own.
    pub fn beside(self) -> bool { self.wide() && !self.tv }
    /// The width beside the panel, where there is one.
    pub fn main(self) -> f32 { if self.beside() { self.width - self.panel - 28.0 } else { self.width } }
    /// How many tiles at least `least` wide fit across `w`, and their width.
    pub fn columns(self, w: f32, least: f32, gap: f32) -> (usize, f32) {
        let n = ((w + gap) / (least + gap)).floor().max(1.0);
        (n as usize, (w - (n - 1.0) * gap) / n - 0.01)
    }
}

/// A Live TV page: one column that scrolls, clear of the bars.
pub(super) fn scroll_page(p: Page, gap: f32) -> El {
    // On a TV, whatever the remote reaches stops short of the bar and the bottom edge, with its heading in view.
    col().key("page").w_full().h_full().scroll(ScrollSpec { stick_bottom: false }).scroll_margin(live_page_top() + if p.tv() { 16.0 } else { 8.0 })
        .on_scroll_offset_state(|s: &mut State, pos, tx| { tx.live_only(); s.live.page_y = pos.offset[1]; report_desktop_header_scroll(s, pos.offset[1]); })
        .pl(p.inset).pt(live_page_top() + 8.0).pb(48.0 + foot()).gap(gap)
}

/// Keeps what scrolls under a strip held at the top (the days, the times) from showing again above it, behind the bar. The first
/// thing on its page; `gap` is the page's own.
pub(super) fn cover(p: Page, gap: f32) -> El {
    let above = live_page_top();
    el().w(p.width).h(0.0).mb(-gap).sticky_top(above).child(el().absolute(-p.inset, -above).size(p.width + 2.0 * p.inset, above).fill(Color::BLACK))
}

/// A focus stop for the keyboard or the remote, as `Tv::tv`, with only the app's white ring: many here are white when
/// chosen, and `tv`'s wash would take that away from under their black words.
pub(super) trait Stop { fn stop(self) -> Self; }
impl Stop for El {
    fn stop(self) -> El {
        let e = self.focusable(true).press_on_return();
        if on_tv() { e.focus_ring(3.0, 1.5, Color::WHITE) } else { e }
    }
}

/// A button on a TV: white under the remote, its words black (`lit_ink`), and grey when it's the one chosen, as the tabs in
/// the bar are. So white is only ever where the remote is.
pub(super) fn lit(e: El, on: bool) -> El {
    if !on_tv() { return e; }
    let e = if on { e.fill(white(0.3)) } else { e };
    e.hover_group().focus_fill(c(0xF4F4F4))
}
pub(super) fn lit_ink(e: El) -> El { if on_tv() { e.group_color(c(0x141312)) } else { e } }
/// What stands on a chosen button: black on white, or on a TV's grey, white.
fn on_ink(on: bool) -> Color { if on && !on_tv() { Color::BLACK } else { c(INK) } }

/// On a TV, a row the remote stays in at both ends: without this, Right on its last stop leaves the page for the bar.
pub(super) fn ends(e: El, first: String, last: String) -> El {
    if !on_tv() { return e; }
    e.directional_focus().on_key(move |_: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
        if ev.mods.ctrl || ev.mods.cmd || ev.mods.alt || ev.mods.shift || ev.mods.logo { return false; }
        let Some(f) = tx.focused() else { return false; };
        // Up from the tabs' line is to this page's own place in the bar, not to whatever is above.
        if matches!(ev.key, rune::Key::Up) && first == "live-tab-0" {
            tx.focus_when_shown(format!("nav-{}", Dest::ALL.iter().position(|d| d.is_live_page()).unwrap_or(0)), true);
            return true;
        }
        (matches!(ev.key, rune::Key::Left) && f == first) || (matches!(ev.key, rune::Key::Right) && f == last)
    })
}

/// The tabs are in the app's own header there: beside the title on a desktop, in place of the wordmark on a phone.
pub(super) fn tabs_above() -> bool { desktop_layout() || compact() }
/// Whether that header has them now: on the three tabs and the list of every channel, not inside a game or a search.
pub(crate) fn header_tabs(s: &State) -> bool {
    tabs_above() && s.dest.is_live_page() && s.open.is_empty() && s.searched.is_empty() && matches!(s.live.view, View::Sport | View::Tv | View::Guide | View::Channels)
}

/// Sport, TV and Guide, as words. The one that's open is white with a line under it (a phone's has no line), and pressing
/// it goes back to the top. `px`: each one's padding.
pub(crate) fn tabs(s: &State, size: f32, px: f32, h: f32) -> El {
    row().key("live-tabs").items_center().children([(t!("Sport"), View::Sport), (t!("TV"), View::Tv), (t!("Guide"), View::Guide)].into_iter().enumerate().map(|(i, (name, v))| {
        let on = s.live.tab() == v;
        let words = label(name, size, 650.0, c(if on { INK } else { 0xB0ACA7 }));
        let e = el().key(format!("live-tab-{i}")).role("tab").label(name).checked(on).h(h).px(px).center().cursor(Cursor::Pointer).hover_group().child(if on_tv() { lit_ink(words) } else { words.group_color(c(INK)) })
            .children((on && !compact()).then(|| el().pin(Some(px), None, Some(px), Some(if on_tv() { 0.0 } else { 5.0 })).h(2.0).radius(1.0).fill(c(INK)).inert()));
        let e = if on_tv() { lit(e.radius(h / 2.0), false) } else { e.radius(10.0) };
        e.stop().on_choose(move |s: &mut State, tx: &mut Tx| s.live_view(v.clone(), tx))
    }))
}

/// The tabs in a page's own first line, where the header has no room for them: on a TV, whose bar has the app's pages, and
/// a tablet.
pub(super) fn switch(s: &State) -> Option<El> { (!tabs_above()).then(|| tabs(s, 16.0, 13.0, 36.0).ml(-13.0)) }

/// How high something to press is: `plain` for a pointer and a remote, and never less than a finger needs.
pub(super) fn tall(plain: f32) -> f32 { if compact() { plain.max(TOUCH) } else { plain } }

/// A filter chip: white when it's the one chosen.
pub(super) fn pick(key: String, name: &str, on: bool) -> El {
    let h = tall(38.0);
    lit(el().key(key).role("button").label(name).checked(on).h(h).px(15.0).radius(h / 2.0).center().cursor(Cursor::Pointer)
        .fill(if on { Color::WHITE } else { white(0.1) }).hover_fill(if on { Color::WHITE } else { white(0.18) }).press_fill(if on { white(0.82) } else { white(0.26) })
        .child(lit_ink(label(name.to_string(), 14.0, 600.0, on_ink(on)))), on)
}

/// [`pick`] with an arrow after its name, or alone.
pub(super) fn pick_with(key: String, name: &str, arrow: &'static rune::Icon) -> El {
    let h = tall(38.0);
    lit(row().key(key).role("button").label(name).h(h).px(if name.is_empty() { (h - 15.0) / 2.0 } else { 15.0 }).gap(8.0).radius(h / 2.0).items_center().justify_center().cursor(Cursor::Pointer)
        .fill(white(0.1)).hover_fill(white(0.18)).press_fill(white(0.26))
        .children((!name.is_empty()).then(|| lit_ink(label(name.to_string(), 14.0, 600.0, c(INK)).wrap().shrink())))
        .child(lit_ink(icon(arrow, 15.0).color(c(INK)))), false)
}

/// A quiet filter: nothing round it until it's the one chosen.
pub(super) fn quiet_pick(key: String, on: bool, h: f32, px: f32, inside: Vec<El>) -> El {
    lit(row().key(key).role("button").checked(on).h(h).min_w(h).px(px).gap(8.0).radius(h / 2.0).items_center().justify_center().cursor(Cursor::Pointer)
        .fill(if on { white(0.18) } else { white(0.0) }).hover_fill(if on { white(0.22) } else { white(0.12) }).press_fill(white(0.26)).children(inside), on)
}

/// A sport by its mark. One with nothing on this week is dim.
pub(super) fn pick_sport(s: &State, info: &SportInfo, on: bool, busy: bool, h: f32, mark: f32) -> El {
    let picture = info.logo.is_some().then(|| el().h(mark + 4.0).px(3.0).radius(7.0).center().child(image(s, info.logo.as_deref(), mark * 1.25, mark)).opacity(if busy || on { 1.0 } else { 0.85 }));
    // A sport without a mark is its name.
    let named = picture.is_none();
    let words = named.then(|| lit_ink(label(info.label.clone(), 14.0, 600.0, c(if busy || on { INK } else { DIM }))));
    quiet_pick(format!("sport-{}", info.key), on, h, if named { 11.0 } else { 5.0 }, picture.into_iter().chain(words).collect()).label(info.label.clone())
        .help(if on_tv() || compact() { String::new() } else if busy { info.label.clone() } else { tf!("live.sportNothingWeek", "sport" => &info.label) })
}

/// A row of chips: one line that swipes on a phone, wrapping where there's room.
pub(super) fn chips(p: Page, key: &str, list: Vec<El>) -> El {
    // Edge to edge, with the page's inset at each end of the row: chips swiped away leave at the screen's edge.
    if p.phone() { row().key(key.to_string()).w(p.width + 2.0 * p.inset).ml(-p.inset).scroll_x().gap(8.0).px(p.inset).children(list) }
    else { row().key(key.to_string()).gap(10.0).flex_wrap().shrink().children(list) }
}

/// A page with nothing to show yet, or that couldn't load: why, in the middle.
pub(super) fn blank(p: Page, words: &str) -> El {
    col().w(p.width).h(360.0).center().child(label(words, 16.0, 400.0, c(DIM)).wrap().align(Align::Center).max_w(p.width))
}

pub(super) fn heading(title: &str, sub: Option<String>) -> El {
    let size = 19.0;
    let mut r = row().gap(12.0).items_center().child(label(title.to_string(), size, 700.0, c(INK)).wrap().min_w(0.0));
    if let Some(sub) = sub { r = r.child(label(sub, 14.0, 400.0, c(DIM)).wrap().min_w(0.0).shrink()); }
    r
}

pub(super) fn subheading(title: &str) -> El { label(title, 13.0, 500.0, white(0.6)).pt(8.0) }

/// What opens the rest of a list, beside its heading.
pub(super) fn see_all(key: String, n: usize) -> El {
    let words = tf!("live.seeAll", "n" => n);
    lit(el().key(format!("{key}-all")).role("button").label(words.clone()).h(tall(30.0)).px(8.0).radius(15.0).center().hover_fill(white(0.1)).press_fill(white(0.2)).cursor(Cursor::Pointer)
        .child(lit_ink(label(words, 14.0, 400.0, c(DIM)).wrap().shrink())), false)
}

/// `url` for a picture drawn `size` points at its longest: a small one decoded to about that (`net::small`).
pub(super) fn fitted(url: String, size: f32) -> String {
    let px = size * if on_tv() { 1.7 } else if cfg!(target_os = "android") { 3.75 } else { 2.0 };
    match [64, 96, 128, 160, 224, LOGO_EDGE].into_iter().find(|e| px <= *e as f32) { Some(e) => net::small(&url, e), None => url }
}

/// A picture from core or a playlist, whole inside its box; empty until it arrives.
pub(crate) fn image(s: &State, src: Option<&str>, w: f32, h: f32) -> El {
    let b = el().size(w, h);
    let Some(src) = src.filter(|x| !x.is_empty()) else { return b };
    let url = fitted(net::image(src, "w300"), w.max(h));
    match s.images.get(&s.handle, &url) {
        // A sport's mark from elsewhere than ESPN may be made for white paper.
        Some(img) if src.starts_with("/img/web/") => logo(b, &url, &img),
        Some(img) => b.pixels_fit(img.pixels(), SurfaceFit::Fit),
        None => b,
    }
}

/// Whether `image` has the picture to draw yet, which is asked for here if not. One that is refused never has.
pub(crate) fn there(s: &State, src: &str, w: f32, h: f32) -> bool { !src.is_empty() && s.images.get(&s.handle, &fitted(net::image(src, "w300"), w.max(h))).is_some() }

/// How a logo shows on this app's dark pages.
#[derive(Clone)]
pub(super) enum LogoLook {
    /// As it is.
    Plain,
    /// Its black parts redrawn in white: it has nothing light of its own.
    White(rune::image::Pixels),
    /// Black with white inside it: it needs a pale plate.
    Pale,
}

/// Draws a logo, its black parts in white where they'd be lost. `url`: what its picture was asked for as.
pub(super) fn logo(b: El, url: &str, img: &rune::Image) -> El {
    match logo_look(url) { LogoLook::White(px) => b.pixels_fit(&px, SurfaceFit::Fit), _ => b.pixels_fit(img.pixels(), SurfaceFit::Fit) }
}

/// The largest a logo is decoded for a page, in pixels.
pub(crate) const LOGO_EDGE: u32 = 320;

/// The dark logos that have come (`read_logo`) and aren't drawn yet: their pixels with the black parts in white, or none for one
/// that needs a pale plate.
static READ: std::sync::Mutex<std::collections::BTreeMap<String, Option<(u32, u32, Vec<u8>)>>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Looks at a logo as it comes, on the thread that fetched it: once it is on the graphics card its pixels can't be read
/// any more, and before that they aren't decoded.
pub(crate) fn read_logo(url: &str, edge: u32, bytes: &[u8]) {
    // A photograph (JPEG) has nothing see-through, and core's own badges are made for dark pages.
    if bytes.starts_with(&[0xFF, 0xD8]) || (url.starts_with(&net::url("/img/")) && !url.starts_with(&net::url("/img/web/"))) { return; }
    let reader = || ::image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok();
    // A playlist's logo can be any size: not one that would take tens of megabytes to look at.
    if !reader().and_then(|r| r.into_dimensions().ok()).is_some_and(|(w, h)| w as u64 * h as u64 <= 4_000_000) { return; }
    let Some(img) = reader().and_then(|r| r.decode().ok()) else { return };
    let img = if img.width().max(img.height()) > edge { img.thumbnail(edge, edge) } else { img }.to_rgba8();
    let (w, h) = img.dimensions();
    let mut px = img.into_raw();
    let Some(white) = dark_logo(&px) else { return };
    if white { lighten(&mut px); }
    READ.lock().unwrap().insert(url.to_string(), white.then_some((w, h, px)));
}

/// Black and dark grey turn over to white, the greys at their edges with them; a dark colour (navy) becomes a light one of
/// the same hue. A colour that shows stays.
pub(super) fn lighten(px: &mut [u8]) {
    for p in px.chunks_exact_mut(4) {
        let (hi, lo) = (p[0].max(p[1]).max(p[2]), p[0].min(p[1]).min(p[2]));
        if hi - lo < 50 {
            if hi < 128 { for x in &mut p[..3] { *x = 255 - *x; } }
        } else if hi < 160 && luma(p) <= 60.0 {
            for x in &mut p[..3] { *x = (*x as f32 * 255.0 / hi as f32 * 0.75 + 64.0).min(255.0) as u8; }
        }
    }
}

fn luma(p: &[u8]) -> f32 { 0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32 }

/// How the logo asked for as `url` shows, once it has come.
pub(super) fn logo_look(url: &str) -> LogoLook {
    thread_local! { static KNOWN: std::cell::RefCell<std::collections::HashMap<String, LogoLook>> = Default::default(); }
    if let Some(read) = READ.lock().unwrap().remove(url) {
        let look = read.map_or(LogoLook::Pale, |(w, h, px)| LogoLook::White(rune::image::Pixels::from_rgba(w, h, px)));
        KNOWN.with(|k| k.borrow_mut().insert(url.to_string(), look));
    }
    KNOWN.with(|k| k.borrow().get(url).cloned()).unwrap_or(LogoLook::Plain)
}

/// Whether much of a logo is too dark for a dark page (none: it isn't), and whether white would do for those parts.
pub(super) fn dark_logo(px: &[u8]) -> Option<bool> {
    let (mut all, mut seen, mut dark, mut light) = (0, 0, 0, 0);
    for p in px.chunks_exact(4).step_by((px.len() / 4 / 4000).max(1)) {
        all += 1;
        if p[3] < 128 { continue; }
        seen += 1;
        let luma = luma(p);
        if luma <= 60.0 { dark += 1; }
        if luma >= 200.0 { light += 1; }
    }
    // One that fills its own box brings its background with it.
    if seen == 0 || seen * 20 >= all * 19 || dark * 10 <= seen * 3 { return None; }
    Some(light * 20 < seen)
}

/// A side's badge; its short name where the source has none (fighters).
pub(super) fn crest(s: &State, side: &Club, w: f32, h: f32) -> El {
    if side.logo.is_some() { return image(s, side.logo.as_deref(), w, h); }
    let letters: String = side.short.chars().filter(|c| c.is_alphanumeric()).take(3).collect::<String>().to_uppercase();
    el().size(w, h).center().child(label(letters, h * 0.36, 700.0, white(0.75)))
}

pub(super) fn dot(rgb: u32, size: f32) -> El { el().size(size, size).radius(size / 2.0).fill(c(rgb)) }

pub(super) fn tag(name: &str, fill: u32, ink: Color) -> El {
    el().h(23.0).px(10.0).radius(12.0).center().fill(c(fill)).child(label(name, 12.0, 700.0, ink))
}
pub(super) fn close_tag() -> El { tag(t!("Close game"), AMBER, Color::BLACK) }

pub(super) fn bar(f: f32, h: f32) -> El {
    let f = f.clamp(0.0, 1.0);
    let mut r = row().w_full().h(h).radius(h / 2.0).clip_rounded(h / 2.0).fill(white(0.28));
    if f > 0.0 { r = r.child(el().h_full().grow(f).fill(Color::WHITE)); }
    if f < 1.0 { r = r.child(el().h_full().grow(1.0 - f)); }
    r
}

pub(super) fn done_bar(now: i64, p: &(i64, i64, String)) -> f32 { (now - p.0) as f32 / (p.1 - p.0).max(1) as f32 }

/// The card on the right of a wide page.
pub(super) fn panel(p: Page) -> El { col().key("live-panel").w(p.panel).padding(24.0).gap(10.0).radius(18.0).fill(c(TILE_FILL).alpha(0.96)) }

/// One thing to press in a panel or list: what plays, a line about it, and a note at the right.
pub(super) struct Line { pub key: String, pub title: String, pub sub: String, pub note: Option<String>, pub first: bool, pub play: bool }

pub(super) fn line(l: Line) -> El { line_with(l, None) }

/// [`line`] led by a channel's logo.
pub(super) fn line_with(l: Line, lead: Option<El>) -> El {
    let (ink, dim) = if l.first { (Color::BLACK, black(0.62)) } else { (c(INK), c(DIM)) };
    // Smaller on a TV, as all its words are.
    let named = if l.sub.is_empty() { l.title.clone() } else { format!("{}, {}", l.title, l.sub) };
    let mut words = col().grow(1.0).shrink().gap(3.0).child(label(l.title, 15.0, 600.0, ink).wrap().max_lines(2));
    if !l.sub.is_empty() { words = words.child(label(l.sub, 13.0, 400.0, dim).wrap().max_lines(2)); }
    let mut r = row().key(l.key).role("button").label(named).w_full().min_h(58.0).py(9.0).px(16.0).gap(14.0).radius(11.0).items_center()
        .fill(if l.first { c(PAPER) } else { c(ROW_FILL) }).hover_fill(if l.first { Color::WHITE } else { c(0x303030) }).press_fill(if l.first { c(0xD9D6D1) } else { c(0x3A3A3A) }).cursor(Cursor::Pointer);
    let have = lead.is_some();
    if let Some(x) = lead { r = r.child(x); }
    else if l.play { r = r.child(icon(&icons::PLAY, 16.0).color(ink)); }
    r = r.child(words);
    // The same dot as in the week: you have it.
    if have { r = r.child(dot(if l.first { 0x1E8E5A } else { GREEN }, 8.0)); }
    if let Some(n) = l.note { r = r.child(label(n, 13.0, 600.0, dim)); }
    r
}

/// A selectable tile's look: lifted, with a white ring, when chosen.
pub(super) fn ring(e: El, on: bool) -> El {
    if on { e.fill(c(ON_FILL)).press_fill(c(0x363636)).border(2.0, c(PAPER)) } else { e.fill(c(TILE_FILL)).hover_fill(c(0x202020)).press_fill(c(0x2B2B2B)) }
}

pub(super) fn tick() -> El { let d = 20.0; el().size(d, d).radius(d / 2.0).center().fill(c(PAPER)).child(icon(&icons::CHECK, d * 0.7).color(Color::BLACK)) }

/// How far a card grows under the pointer or the remote, as the app's other cards do: further on a TV, where it's what
/// says which one you're on. Its rows of cards run edge to edge, with room above and below, so neither the growth nor
/// the ring is cut off.
fn growth() -> f32 { 1.03 }

/// On a TV, puts the remote on `key` once its page is up: a page that opens over the card it came from takes the card,
/// and the remote's place with it.
/// Back to the week, month or season that's on now, from one gone to; nothing while that's the one shown.
pub(super) fn to_today(s: &State, h: f32) -> Option<El> {
    let g = &s.live;
    if match g.span { Span::Week => g.week, Span::Month => g.month, Span::Season => g.season_back } == 0 { return None; }
    Some(el().key("to-today").role("button").label(t!("Today")).h(h).px(14.0).radius(h / 2.0).center().fill(white(0.08)).hover_fill(white(0.16)).press_fill(white(0.24)).cursor(Cursor::Pointer).child(label(t!("Today"), 13.5, 600.0, Color::WHITE)).stop()
        .on_press(|s: &mut State, tx: &mut Tx| {
            let g = &mut s.live;
            (g.week, g.month, g.season_back) = (0, 0, 0);
            (g.chosen, g.day, g.month_day, g.over) = (None, None, None, None);
            // The button goes with the press.
            land(tx, match g.span { Span::Week => "week-back", Span::Month => "month-back", Span::Season => "season-back" }.into());
            tx.scroll_to_y("page", 0.0);
            tx.instant();
        }))
}

pub(super) fn land(tx: &mut Tx, key: String) { if on_tv() { tx.focus_when_shown(key, true); } }

/// The rest of a list, asked for with a button that goes with the press: a remote goes on to `next`, the first of them.
pub(super) fn show_more(s: &mut State, tx: &mut Tx, list: &str, next: &str) {
    s.live.more.insert(list.to_string());
    land(tx, next.to_string());
    tx.instant();
}

fn lifted(e: El) -> El { if on_tv() { e.focus_ring(2.0, 3.0, Color::WHITE) } else { e } }

/// A card that grows whole.
pub(super) fn grow(e: El) -> El { lifted(e.hover_scale(growth()).press_scale(0.98).hover_motion(Spring::new(0.28, 0.0), Spring::new(0.22, 0.0))) }

/// A picture that grows, and takes the ring, for the card around it (`grows`), whose words stay put. The ring goes on a
/// box around the picture, which clips to its own corners.
pub(super) fn grow_face(e: El, radius: f32) -> El { lifted(el().radius(radius).group_scale(growth()).child(e)) }
pub(super) fn grows(e: El) -> El { e.press_scale(0.98).hover_group().hover_motion(Spring::new(0.28, 0.0), Spring::new(0.22, 0.0)) }

/// A round button, dark over a picture and lighter on the page.
pub(super) fn back_button(over: bool) -> El {
    let (fill, hover, press) = if over { (black(0.5), black(0.7), black(0.8)) } else { (white(0.1), white(0.18), white(0.26)) };
    let words = crate::ui::shortcuts::hint(t!("Back"), crate::ui::shortcuts::Do::Close);
    el().key("live-back").role("button").label(words.clone()).size(44.0, 44.0).radius(22.0).center().fill(fill).hover_fill(hover).press_fill(press).cursor(Cursor::Pointer).help(words)
        .child(icon(&icons::BACK, 20.0).color(Color::WHITE)).stop().on_press(|s: &mut State, tx: &mut Tx| { s.live_back(tx); })
}

pub(super) fn colour(hex: Option<&str>) -> Option<Color> { hex.and_then(|h| u32::from_str_radix(h, 16).ok()).map(c) }

/// What a game's card stands on: a picture of where it's played, dark enough for white words, else a plain dark card.
/// For an element that clips to its corners, before its other children.
pub(super) fn backing(s: &State, e: El, ev: &Event) -> El {
    if ev.photo.is_none() { return e.fill(c(0x212121)); }
    photo_behind(s, e, ev.photo.as_deref())
}

/// A photograph across a card, dark enough for words over it.
pub(super) fn photo_behind(s: &State, e: El, photo: Option<&str>) -> El {
    let whole = || el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    e.fill(c(0x1A1A1A)).child(art(s, photo, "w780", whole()))
        .child(whole().linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, black(0.74)), (1.0, black(0.46))]).inert())
}
