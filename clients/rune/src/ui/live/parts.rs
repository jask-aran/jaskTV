//! The pieces Live TV's pages share: the Sport / TV / Guide switch, chips, watch rows, logos and headings, sized for
//! the four kinds of screen it's drawn on.
use super::feed::*;
use super::*;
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

/// How a page is laid out: a TV's rows, a phone's single column, or a list with (Wide) a panel beside it.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Fit { Tv, Phone, Medium, Wide }

#[derive(Clone, Copy)]
pub(super) struct Page { pub fit: Fit, pub inset: f32, pub width: f32, pub panel: f32 }

impl Page {
    pub fn of(w: f32) -> Page {
        let tv = on_tv();
        let inset = page_start() + if tv || cfg!(target_os = "android") { 16.0 } else { 28.0 };
        let right = if tv { 48.0 } else if cfg!(target_os = "android") { 16.0 } else { 28.0 };
        let width = (w - inset - right).max(240.0);
        let fit = if tv { Fit::Tv } else if width < 640.0 { Fit::Phone } else if width < 960.0 { Fit::Medium } else { Fit::Wide };
        Page { fit, inset, width, panel: (width * 0.37).clamp(340.0, 500.0) }
    }
    pub fn tv(self) -> bool { self.fit == Fit::Tv }
    pub fn phone(self) -> bool { self.fit == Fit::Phone }
    pub fn wide(self) -> bool { self.fit == Fit::Wide }
    /// The width beside the panel, where there is one.
    pub fn main(self) -> f32 { if self.wide() { self.width - self.panel - 28.0 } else { self.width } }
    /// How many tiles at least `least` wide fit across `w`, and their width.
    pub fn columns(self, w: f32, least: f32, gap: f32) -> (usize, f32) {
        let n = ((w + gap) / (least + gap)).floor().max(1.0);
        (n as usize, ((w - (n - 1.0) * gap) / n - 0.5).floor())
    }
}

/// A Live TV page: one column that scrolls, clear of the bars.
pub(super) fn scroll_page(p: Page, gap: f32) -> El {
    col().key("page").w_full().h_full().scroll(ScrollSpec { stick_bottom: false }).pl(p.inset).pt(super::super::header() + 8.0).pb(48.0 + foot()).gap(gap)
}

/// Sport, TV and Guide, as one switch (separate pills on a TV, where focus moves between them).
pub(super) fn switch(s: &State, p: Page) -> El {
    let tabs = [("Sport", View::Sport), ("TV", View::Tv), ("Guide", View::Guide)];
    let on = |v: &View| s.live.tab() == *v;
    if p.tv() {
        return row().gap(7.0).items_center().children(tabs.into_iter().enumerate().map(|(i, (name, v))| {
            let sel = on(&v);
            el().key(format!("live-tab-{i}")).h(24.0).px(13.0).radius(12.0).center().fill(if sel { c(PAPER) } else { white(0.06) }).border(1.0, white(if sel { 0.0 } else { 0.2 }))
                .cursor(Cursor::Pointer).child(label(name, 11.5, 600.0, if sel { Color::BLACK } else { c(INK) }))
                .tv().on_press(move |s: &mut State, tx: &mut Tx| s.live_view(v.clone(), tx))
        }));
    }
    let phone = p.phone();
    let mut bar = row().h(if phone { 46.0 } else { 40.0 }).radius(23.0).padding(4.0).items_center().fill(white(0.08)).border(1.0, white(0.1));
    if phone { bar = bar.w(p.width); }
    for (i, (name, v)) in tabs.into_iter().enumerate() {
        let sel = on(&v);
        let mut tab = el().key(format!("live-tab-{i}")).h_full().px(15.0).radius(20.0).center().fill(if sel { c(PAPER) } else { white(0.0) }).hover_fill(if sel { c(PAPER) } else { white(0.08) })
            .cursor(Cursor::Pointer).child(label(name, 14.0, 600.0, if sel { Color::BLACK } else { white(0.72) }));
        if phone { tab = tab.grow(1.0); }
        bar = bar.child(tab.tv().on_press(move |s: &mut State, tx: &mut Tx| s.live_view(v.clone(), tx)));
    }
    bar
}

/// A filter chip: white when it's the one chosen.
pub(super) fn pick(key: String, name: &str, on: bool) -> El {
    let small = on_tv();
    el().key(key).h(if small { 24.0 } else { 38.0 }).px(if small { 12.0 } else { 15.0 }).radius(19.0).center().cursor(Cursor::Pointer)
        .fill(if on { Color::WHITE } else { white(0.1) }).hover_fill(if on { Color::WHITE } else { white(0.18) })
        .child(label(name, if small { 11.5 } else { 14.0 }, 600.0, if on { Color::BLACK } else { c(INK) }))
}

/// A row of chips: one line that swipes on a phone, wrapping where there's room.
pub(super) fn chips(p: Page, key: &str, list: Vec<El>) -> El {
    if p.phone() { row().key(key.to_string()).w(p.width + 16.0).scroll_x().gap(8.0).pr(16.0).children(list) }
    else { row().key(key.to_string()).gap(10.0).flex_wrap().shrink().children(list) }
}

pub(super) fn heading(title: &str, sub: Option<String>) -> El {
    let size = if on_tv() { 14.0 } else { 19.0 };
    let mut r = row().gap(12.0).items_center().child(label(title, size, 700.0, c(INK)));
    if let Some(sub) = sub { r = r.child(label(sub, if on_tv() { 11.0 } else { 14.0 }, 400.0, c(DIM)).truncate().shrink()); }
    r
}

pub(super) fn subheading(title: &str) -> El { label(title, 13.0, 500.0, white(0.6)).pt(8.0) }

/// A picture from core or a playlist, whole inside its box; empty until it arrives.
pub(super) fn image(s: &State, src: Option<&str>, w: f32, h: f32) -> El {
    let b = el().size(w, h);
    let Some(src) = src.filter(|x| !x.is_empty()) else { return b };
    match s.images.get(&s.handle, &net::image(src, "w300")) { Some(img) => b.pixels_fit(img.pixels(), SurfaceFit::Fit), None => b }
}

/// A side's badge; its short name where the source has none (fighters).
pub(super) fn crest(s: &State, side: &Club, w: f32, h: f32) -> El {
    if side.logo.is_some() { return image(s, side.logo.as_deref(), w, h); }
    let letters: String = side.short.chars().filter(|c| c.is_alphanumeric()).take(3).collect::<String>().to_uppercase();
    el().size(w, h).center().child(label(letters, h * 0.36, 700.0, white(0.75)))
}

pub(super) fn dot(rgb: u32, size: f32) -> El { el().size(size, size).radius(size / 2.0).fill(c(rgb)) }

pub(super) fn tag(name: &str, fill: u32, ink: Color) -> El {
    let small = on_tv();
    el().h(if small { 17.0 } else { 23.0 }).px(if small { 6.0 } else { 10.0 }).radius(12.0).center().fill(c(fill)).child(label(name, if small { 10.5 } else { 12.0 }, 700.0, ink))
}
pub(super) fn close_tag() -> El { tag("Close game", AMBER, Color::BLACK) }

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

pub(super) fn line(l: Line) -> El {
    let (ink, dim) = if l.first { (Color::BLACK, black(0.62)) } else { (c(INK), c(DIM)) };
    let mut words = col().grow(1.0).shrink().gap(3.0).child(label(l.title, 15.0, 600.0, ink).truncate());
    if !l.sub.is_empty() { words = words.child(label(l.sub, 13.0, 400.0, dim).wrap().max_lines(2)); }
    let mut r = row().key(l.key).w_full().min_h(58.0).py(9.0).px(16.0).gap(14.0).radius(11.0).items_center()
        .fill(if l.first { c(PAPER) } else { c(ROW_FILL) }).hover_fill(if l.first { Color::WHITE } else { c(0x303030) }).cursor(Cursor::Pointer);
    if l.play { r = r.child(icon(&icons::PLAY, 16.0).color(ink)); }
    r = r.child(words);
    if let Some(n) = l.note { r = r.child(label(n, 13.0, 600.0, dim)); }
    r
}

/// A row with a switch at its end.
pub(super) fn toggle_line(key: &str, title: String, sub: &str, on: bool) -> El {
    row().key(key.to_string()).w_full().h(60.0).px(14.0).radius(12.0).items_center().fill(c(TILE_FILL)).hover_fill(c(0x222222)).cursor(Cursor::Pointer)
        .child(col().grow(1.0).shrink().gap(3.0).child(label(title, 15.0, 600.0, c(INK)).truncate()).child(label(sub, 13.0, 400.0, c(DIM)).truncate()))
        .child(el().w(48.0).h(28.0).radius(14.0).fill(if on { c(PAPER) } else { c(0x353535) })
            .child(el().size(22.0, 22.0).radius(11.0).absolute(if on { 23.0 } else { 3.0 }, 3.0).fill(if on { c(0x141414) } else { c(0xA8A4A0) })))
}

/// A selectable tile's look: lifted, with a white ring, when chosen.
pub(super) fn ring(e: El, on: bool) -> El {
    if on { e.fill(c(ON_FILL)).border(2.0, c(PAPER)) } else { e.fill(c(TILE_FILL)).hover_fill(c(0x202020)) }
}

pub(super) fn tick() -> El { el().size(20.0, 20.0).radius(10.0).center().fill(c(PAPER)).child(icon(&icons::CHECK, 14.0).color(Color::BLACK)) }

/// How far a card grows under the pointer or the remote, as the app's other cards do: further on a TV, where it's what
/// says which one you're on. A row of cards runs from one
/// edge of the screen to the other, with room above and below, so neither the growth nor the ring is cut off.
fn growth() -> f32 { if on_tv() { 1.06 } else { 1.03 } }

fn lifted(e: El) -> El { if on_tv() { e.focus_ring(2.0, 3.0, Color::WHITE) } else { e } }

/// A card that grows whole.
pub(super) fn grow(e: El) -> El { lifted(e.hover_scale(growth()).hover_motion(Spring::new(0.28, 0.0), Spring::new(0.22, 0.0))) }

/// A picture that grows, and takes the ring, for the card around it (`grows`), whose words stay put. The ring goes on a
/// box around the picture, which clips to its own corners.
pub(super) fn grow_face(e: El, radius: f32) -> El { lifted(el().radius(radius).group_scale(growth()).child(e)) }
pub(super) fn grows(e: El) -> El { e.hover_group().hover_motion(Spring::new(0.28, 0.0), Spring::new(0.22, 0.0)) }

/// On a TV, what the big picture shows follows the remote's focus, and the focused row comes to the top of the list.
#[cfg(target_os = "android")]
pub(super) fn follow(e: El, line: &str, me: &str, f: impl Fn(&mut State) + 'static) -> El {
    let (line, me) = (line.to_string(), me.to_string());
    e.on_focus_change(move |s: &mut State, on: bool, tx: &mut Tx| {
        if on { f(s); }
        super::super::line_focus(s, on, tx, &line, &me, 0.0);
        // Placing the row takes over from the scroll that focus does by itself, so the card is brought in along it too.
        if on { tx.scroll_into_view_in(line.clone(), me.clone()); }
    })
}
#[cfg(not(target_os = "android"))]
pub(super) fn follow(e: El, _line: &str, _me: &str, _f: impl Fn(&mut State) + 'static) -> El { e }

/// A round button over a picture.
pub(super) fn back_button() -> El {
    el().key("live-back").size(44.0, 44.0).radius(22.0).center().fill(black(0.5)).hover_fill(black(0.7)).cursor(Cursor::Pointer).help("Back")
        .child(icon(&icons::BACK, 20.0).color(Color::WHITE)).tv().on_press(|s: &mut State, tx: &mut Tx| { s.live.back(); tx.instant(); })
}

pub(super) fn colour(hex: Option<&str>) -> Option<Color> { hex.and_then(|h| u32::from_str_radix(h, 16).ok()).map(c) }

/// Two teams' colours side by side, each kept dark enough for white words.
pub(super) fn clash(e: El, ev: &Event, sport: Option<&SportInfo>) -> El {
    let base = colour(sport.map(|s| s.colour.as_str())).unwrap_or(c(0x2A2A2A));
    let of = |i: usize| ev.sides.get(i).and_then(|x| colour(x.colour.as_deref())).unwrap_or(base);
    e.fill(c(0x141414)).linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, of(0).alpha(0.85)), (1.0, of(1).alpha(0.85))])
}
