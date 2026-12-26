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
        let inset = page_start() + if desktop_layout() { 28.0 } else { content_inset() };
        let right = if tv { right_pad() } else if desktop_layout() { 28.0 } else { inset };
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
        (n as usize, (w - (n - 1.0) * gap) / n - 0.01)
    }
}

/// A Live TV page: one column that scrolls, clear of the bars.
pub(super) fn scroll_page(p: Page, gap: f32) -> El {
    // On a TV, whatever the remote reaches stops short of the bar and the bottom edge, with its heading in view.
    col().key("page").w_full().h_full().scroll(ScrollSpec { stick_bottom: false }).scroll_margin(if p.tv() { 40.0 } else { live_page_top() + 8.0 })
        .on_scroll_offset_state(|s: &mut State, pos, tx| { tx.live_only(); s.live.page_y = pos.offset[1]; report_desktop_header_scroll(s, pos.offset[1]); })
        .pl(p.inset).pt(live_page_top() + 8.0).pb(48.0 + foot()).gap(gap)
}

/// A focus stop for the keyboard or the remote, as `Tv::tv`, with only the app's white ring: many here are white when
/// chosen, and `tv`'s wash would take that away from under their black words.
pub(super) trait Stop { fn stop(self) -> Self; }
impl Stop for El {
    fn stop(self) -> El { self.focusable(true).press_on_return() }
}

/// On a TV, a row the remote stays in at both ends: without this, Right on its last stop leaves the page for the bar.
pub(super) fn ends(e: El, first: String, last: String) -> El {
    if !on_tv() { return e; }
    e.directional_focus().on_key(move |_: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
        if ev.mods.ctrl || ev.mods.cmd || ev.mods.alt || ev.mods.shift || ev.mods.logo { return false; }
        let Some(f) = tx.focused() else { return false; };
        (matches!(ev.key, rune::Key::Left) && f == first) || (matches!(ev.key, rune::Key::Right) && f == last)
    })
}

/// Sport, TV and Guide, as one switch (separate pills on a TV, where focus moves between them).
pub(super) fn switch(s: &State, p: Page) -> El {
    let tabs = [("Sport", View::Sport), ("TV", View::Tv), ("Guide", View::Guide)];
    let on = |v: &View| s.live.tab() == *v;
    if p.tv() {
        return row().gap(7.0).items_center().children(tabs.into_iter().enumerate().map(|(i, (name, v))| {
            let sel = on(&v);
            el().key(format!("live-tab-{i}")).h(24.0).px(13.0).radius(12.0).center().fill(if sel { c(PAPER) } else { white(0.06) }).border(1.0, white(if sel { 0.0 } else { 0.2 }))
                .press_fill(if sel { Color::WHITE } else { white(0.24) }).cursor(Cursor::Pointer).child(label(name, 11.5, 600.0, if sel { Color::BLACK } else { c(INK) }))
                .stop().on_press(move |s: &mut State, tx: &mut Tx| s.live_view(v.clone(), tx))
        }));
    }
    let phone = p.phone();
    let mut bar = row().h(if phone { 46.0 } else { 40.0 }).radius(23.0).padding(4.0).items_center().fill(white(0.08)).border(1.0, white(0.1));
    if phone { bar = bar.w(p.width); }
    for (i, (name, v)) in tabs.into_iter().enumerate() {
        let sel = on(&v);
        let mut tab = el().key(format!("live-tab-{i}")).h_full().px(15.0).radius(20.0).center().fill(if sel { c(PAPER) } else { white(0.0) }).hover_fill(if sel { c(PAPER) } else { white(0.08) }).press_fill(if sel { c(PAPER) } else { white(0.16) })
            .cursor(Cursor::Pointer).child(label(name, 14.0, 600.0, if sel { Color::BLACK } else { white(0.72) }));
        if phone { tab = tab.grow(1.0); }
        bar = bar.child(tab.stop().on_press(move |s: &mut State, tx: &mut Tx| s.live_view(v.clone(), tx)));
    }
    bar
}

/// A filter chip: white when it's the one chosen.
pub(super) fn pick(key: String, name: &str, on: bool) -> El {
    let small = on_tv();
    el().key(key).h(if small { 24.0 } else { 38.0 }).px(if small { 12.0 } else { 15.0 }).radius(19.0).center().cursor(Cursor::Pointer)
        .fill(if on { Color::WHITE } else { white(0.1) }).hover_fill(if on { Color::WHITE } else { white(0.18) }).press_fill(if on { white(0.82) } else { white(0.26) })
        .child(label(name, if small { 11.5 } else { 14.0 }, 600.0, if on { Color::BLACK } else { c(INK) }))
}

/// A row of chips: one line that swipes on a phone, wrapping where there's room.
pub(super) fn chips(p: Page, key: &str, list: Vec<El>) -> El {
    // Edge to edge, with the page's inset at each end of the row: chips swiped away leave at the screen's edge.
    if p.phone() { row().key(key.to_string()).w(p.width + 2.0 * p.inset).ml(-p.inset).scroll_x().gap(8.0).px(p.inset).children(list) }
    else { row().key(key.to_string()).gap(10.0).flex_wrap().shrink().children(list) }
}

/// A page with nothing to show yet, or that couldn't load: why, in the middle.
pub(super) fn blank(p: Page, words: &str) -> El {
    col().w(p.width).h(if p.tv() { 300.0 } else { 360.0 }).center().child(label(words, if p.tv() { 14.0 } else { 16.0 }, 400.0, c(DIM)).wrap().align(Align::Center).max_w(p.width))
}

pub(super) fn heading(title: &str, sub: Option<String>) -> El {
    let size = if on_tv() { 14.0 } else { 19.0 };
    let mut r = row().gap(12.0).items_center().child(label(title, size, 700.0, c(INK)));
    if let Some(sub) = sub { r = r.child(label(sub, if on_tv() { 11.0 } else { 14.0 }, 400.0, c(DIM)).truncate().shrink()); }
    r
}

pub(super) fn subheading(title: &str) -> El { let tv = on_tv(); label(title, if tv { 11.0 } else { 13.0 }, 500.0, white(0.6)).pt(if tv { 4.0 } else { 8.0 }) }

/// What opens the rest of a list, beside its heading.
pub(super) fn see_all(key: String, n: usize) -> El {
    let tv = on_tv();
    el().key(format!("{key}-all")).h(if tv { 20.0 } else { 30.0 }).px(if tv { 6.0 } else { 8.0 }).radius(15.0).center().hover_fill(white(0.1)).press_fill(white(0.2)).cursor(Cursor::Pointer)
        .child(label(format!("See all {n}"), if tv { 11.0 } else { 14.0 }, 400.0, c(DIM)))
}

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
pub(super) fn panel(p: Page) -> El { let tv = p.tv(); col().key("live-panel").w(p.panel).padding(if tv { 16.0 } else { 24.0 }).gap(if tv { 7.0 } else { 10.0 }).radius(if tv { 14.0 } else { 18.0 }).fill(c(TILE_FILL).alpha(0.96)) }

/// One thing to press in a panel or list: what plays, a line about it, and a note at the right.
pub(super) struct Line { pub key: String, pub title: String, pub sub: String, pub note: Option<String>, pub first: bool, pub play: bool }

pub(super) fn line(l: Line) -> El {
    let (ink, dim) = if l.first { (Color::BLACK, black(0.62)) } else { (c(INK), c(DIM)) };
    // Smaller on a TV, as all its words are.
    let tv = on_tv();
    let mut words = col().grow(1.0).shrink().gap(if tv { 2.0 } else { 3.0 }).child(label(l.title, if tv { 13.0 } else { 15.0 }, 600.0, ink).wrap().max_lines(2));
    if !l.sub.is_empty() { words = words.child(label(l.sub, if tv { 11.0 } else { 13.0 }, 400.0, dim).wrap().max_lines(2)); }
    let mut r = row().key(l.key).w_full().min_h(if tv { 44.0 } else { 58.0 }).py(if tv { 6.0 } else { 9.0 }).px(if tv { 12.0 } else { 16.0 }).gap(if tv { 11.0 } else { 14.0 }).radius(if tv { 9.0 } else { 11.0 }).items_center()
        .fill(if l.first { c(PAPER) } else { c(ROW_FILL) }).hover_fill(if l.first { Color::WHITE } else { c(0x303030) }).press_fill(if l.first { c(0xD9D6D1) } else { c(0x3A3A3A) }).cursor(Cursor::Pointer);
    if l.play { r = r.child(icon(&icons::PLAY, if tv { 13.0 } else { 16.0 }).color(ink)); }
    r = r.child(words);
    if let Some(n) = l.note { r = r.child(label(n, if tv { 11.0 } else { 13.0 }, 600.0, dim)); }
    r
}

/// A row with a switch at its end.
pub(super) fn toggle_line(key: &str, title: String, sub: &str, on: bool) -> El {
    let tv = on_tv();
    // The knob is as tall as the switch less three points each side.
    let (w, h) = if tv { (36.0, 21.0) } else { (48.0, 28.0) };
    let knob = h - 6.0;
    row().key(key.to_string()).w_full().h(if tv { 46.0 } else { 60.0 }).px(if tv { 12.0 } else { 16.0 }).gap(14.0).radius(if tv { 9.0 } else { 11.0 }).items_center().fill(c(ROW_FILL)).hover_fill(c(0x303030)).press_fill(c(0x3A3A3A)).cursor(Cursor::Pointer)
        .child(col().grow(1.0).shrink().gap(if tv { 2.0 } else { 3.0 }).child(label(title, if tv { 13.0 } else { 15.0 }, 600.0, c(INK)).truncate()).child(label(sub, if tv { 11.0 } else { 13.0 }, 400.0, c(DIM)).truncate()))
        .child(el().w(w).h(h).radius(h / 2.0).fill(if on { c(PAPER) } else { c(0x3E3E3E) })
            .child(el().size(knob, knob).radius(knob / 2.0).absolute(if on { w - knob - 3.0 } else { 3.0 }, 3.0).fill(if on { c(0x141414) } else { c(0xA8A4A0) })))
}

/// A selectable tile's look: lifted, with a white ring, when chosen.
pub(super) fn ring(e: El, on: bool) -> El {
    if on { e.fill(c(ON_FILL)).press_fill(c(0x363636)).border(2.0, c(PAPER)) } else { e.fill(c(TILE_FILL)).hover_fill(c(0x202020)).press_fill(c(0x2B2B2B)) }
}

pub(super) fn tick() -> El { let d = if on_tv() { 16.0 } else { 20.0 }; el().size(d, d).radius(d / 2.0).center().fill(c(PAPER)).child(icon(&icons::CHECK, d * 0.7).color(Color::BLACK)) }

/// How far a card grows under the pointer or the remote, as the app's other cards do: further on a TV, where it's what
/// says which one you're on. Its rows of cards run edge to edge, with room above and below, so neither the growth nor
/// the ring is cut off.
fn growth() -> f32 { if on_tv() { 1.06 } else { 1.03 } }

/// On a TV, puts the remote on `key` once its page is up: a page that opens over the card it came from takes the card,
/// and the remote's place with it.
pub(super) fn land(tx: &mut Tx, key: String) { if on_tv() { tx.focus_when_shown(key, true); } }

fn lifted(e: El) -> El { if on_tv() { e.focus_ring(2.0, 3.0, Color::WHITE) } else { e } }

/// A card that grows whole.
pub(super) fn grow(e: El) -> El { lifted(e.hover_scale(growth()).press_scale(0.98).hover_motion(Spring::new(0.28, 0.0), Spring::new(0.22, 0.0))) }

/// A picture that grows, and takes the ring, for the card around it (`grows`), whose words stay put. The ring goes on a
/// box around the picture, which clips to its own corners.
pub(super) fn grow_face(e: El, radius: f32) -> El { lifted(el().radius(radius).group_scale(growth()).child(e)) }
pub(super) fn grows(e: El) -> El { e.press_scale(0.98).hover_group().hover_motion(Spring::new(0.28, 0.0), Spring::new(0.22, 0.0)) }

/// What a TV's big picture is about: a game, or a channel's programme (its key and start).
#[derive(Clone, PartialEq)]
pub(super) enum Shown { Game(String), Programme(String, i64) }

/// How long the remote rests on a card before the big picture turns to it. Building the page again takes longer than a
/// frame on a TV, so along a row it happens once, at the end, and the cards glide.
const RESTS: f64 = 0.2;

/// On a TV, the big picture follows the remote's focus (`shown`), and each row of cards remembers the one last used on
/// it, as the app's other shelves do (`Tv::tv_follow`).
pub(super) fn follow(e: El, line: &str, me: &str, shown: Option<Shown>) -> El {
    let (line, me) = (line.to_string(), me.to_string());
    e.on_focus_change(move |s: &mut State, on: bool, tx: &mut Tx| {
        if !on { tx.live_only(); return; }
        let skip = consume_skip_memory(&mut s.skip_row_memory_once, &me);
        let entry = row_entry_redirect(skip, s.last_card_row.as_deref(), &line, tx.focus_visible());
        s.last_card_row = Some(line.clone());
        if entry {
            if let Some(remembered) = s.row_focus.get(&line).filter(|k| **k != me).cloned() {
                tx.focus_when_shown_in(line.clone(), remembered, true);
                tx.live_only();
                return;
            }
        }
        s.row_focus.insert(line.clone(), me.clone());
        s.live.turning = shown.clone().map(|x| (s.clock + RESTS, x));
        if shown.is_some() { tx.wake_after(Duration::from_secs_f64(RESTS + 0.01)); }
        tx.live_only();
    })
}

/// A round button, dark over a picture and lighter on the page.
pub(super) fn back_button(over: bool) -> El {
    let (fill, hover, press) = if over { (black(0.5), black(0.7), black(0.8)) } else { (white(0.1), white(0.18), white(0.26)) };
    el().key("live-back").size(44.0, 44.0).radius(22.0).center().fill(fill).hover_fill(hover).press_fill(press).cursor(Cursor::Pointer).help("Back")
        .child(icon(&icons::BACK, 20.0).color(Color::WHITE)).stop().on_press(|s: &mut State, tx: &mut Tx| { s.live_back(tx); })
}

pub(super) fn colour(hex: Option<&str>) -> Option<Color> { hex.and_then(|h| u32::from_str_radix(h, 16).ok()).map(c) }

/// Two teams' colours side by side, a bright one held back so white words and its own badge still show on it.
pub(super) fn clash(e: El, ev: &Event, sport: Option<&SportInfo>) -> El {
    let base = sport.and_then(|s| u32::from_str_radix(&s.colour, 16).ok()).unwrap_or(0x2A2A2A);
    let of = |i: usize| {
        let light = |rgb: u32| { let part = |by: u32| ((rgb >> by) & 0xFF) as f32 / 255.0; 0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0) };
        // Yellows and pale greys turn to mud once they're dark enough: the sport's own colour does better there.
        match ev.sides.get(i).and_then(|x| u32::from_str_radix(x.colour.as_deref()?, 16).ok()).filter(|x| light(*x) < 0.6) {
            Some(rgb) => c(rgb).alpha((0.85 - (light(rgb) - 0.2) * 0.9).clamp(0.4, 0.85)),
            None => c(base).alpha(if i == 0 { 0.85 } else { 0.5 }),
        }
    };
    e.fill(c(0x141414)).linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, of(0)), (1.0, of(1))])
}
