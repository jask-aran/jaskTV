//! The screens. Sizes and colours follow the Compose desktop app (desktop/…/DesktopChrome.kt, JaskDesktop.kt and the
//! shared SharedMediaHome.kt), so the two read the same side by side.

use std::borrow::Cow;
use rune::{Align, Color, Cursor, Cx, El, ElementShader, GrowthSpec, Phase, ScrollSpec, ShaderSpec, Side, SurfaceFit, TextStyle, Tx, col, el, icon, row, text, text_input};

use crate::icons;
use crate::model::*;
use crate::net;
use crate::{Dest, Play, State};

const CANVAS: u32 = 0x0B0B0C;
const INK: u32 = 0xF4F1ED;
const DIM: u32 = 0xA9A49F;
const SIDEBAR_W: f32 = 236.0;
const GAP: f32 = 12.0;
const PAGE_START: f32 = GAP + SIDEBAR_W;
const HEADER: f32 = 40.0;

fn c(rgb: u32) -> Color { Color::srgb(rgb) }
fn white(a: f32) -> Color { Color::WHITE.alpha(a) }
fn black(a: f32) -> Color { Color::BLACK.alpha(a) }
fn label(s: impl Into<String>, size: f32, weight: f32, color: Color) -> El { text(s.into()).font(TextStyle::new(size, weight)).color(color) }

fn rating(r: Option<f64>) -> Option<String> { r.filter(|r| *r > 0.0).map(|r| format!("★ {r:.1}")) }
fn quality(q: i64) -> Option<&'static str> { match q { q if q >= 500 => Some("8K"), q if q >= 400 => Some("4K"), q if q >= 200 => Some("HD"), q if q >= 100 => Some("SD"), _ => None } }

/// An image filling its box (cropped to cover), or the box's own fill until it arrives.
fn art(s: &State, src: Option<&str>, size: &str, b: El) -> El {
    match src.filter(|x| !x.is_empty()).and_then(|x| s.images.get(&s.handle, &net::image(x, size))) {
        Some(img) => b.pixels_fit(img.pixels(), SurfaceFit::Fill),
        None => b,
    }
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    cx.zoom(s.zoom);
    let (w, h) = cx.window_size();
    cx.caption_color(Color::WHITE);
    if let Some(p) = &s.play { return player(s, p, w, h); }
    let page = if let Some(open) = s.open.last() { title_page(s, open, w, h) }
        else if s.results.is_some() || !s.searched.is_empty() { search_page(s, w) }
        else { match s.dest {
            Dest::Movies | Dest::Shows => home_page(s, if s.dest == Dest::Shows { 1 } else { 0 }, w, h),
            Dest::Library => library_page(s, w),
            Dest::Live => message("Live TV comes next on desktop."),
        } };
    let mut root = el().w_full().h_full().fill(c(CANVAS))
        .child(waves(s))
        .child(col().key("page").w_full().h_full().scroll(ScrollSpec { stick_bottom: false }).child(page))
        // The top strip moves the window (Windows' caption buttons sit over its right end).
        .child(el().key("drag").pin(Some(PAGE_START), Some(0.0), Some(140.0), None).h(HEADER).window_drag())
        .child(sidebar(s, h));
    if !s.open.is_empty() {
        root = root.child(glass_circle(&icons::BACK, "Back (Esc)", 46.0).key("back").absolute(PAGE_START + 20.0, 20.0)
            .on_press(|s: &mut State, tx: &mut Tx| s.back(tx)));
    }
    if let Some(m) = s.menu {
        // A press anywhere else closes the dropdown.
        root = root.child(el().key("menu-catch").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).on_press(|s: &mut State| s.menu = None))
            .child(menu(s, m));
    }
    root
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
    return rune_from_srgb(vec4<f32>(ink.rgb * (1.0 - 0.6 * smoothstep(0.25, 1.0, down)), 1.0));
}
"#;

/// `JASKTV_WAVES`: off, clock (Rune's frame clock) or live (a 30 Hz Live value, the default). For measuring.
pub fn waves_mode() -> &'static str {
    static MODE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    #[cfg(not(target_arch = "wasm32"))]
    let env = std::env::var("JASKTV_WAVES").ok();
    #[cfg(target_arch = "wasm32")]
    let env: Option<String> = None;
    MODE.get_or_init(|| env.unwrap_or_else(|| "live".into()))
}

thread_local! { static WAVES: ShaderSpec = ShaderSpec::new(WAVES_WGSL); }

/// The desktop app's moving background: dithered waves in four tones of the current art's colour.
fn waves(s: &State) -> El {
    let mode = waves_mode();
    if mode == "off" { return el().key("waves").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(Color::BLACK); }
    let shader = WAVES.with(|spec| ElementShader::new(spec));
    let shader = if mode == "clock" { shader.with_clock().uniform_f32(-1.0) } else { shader.live_f32(&s.waves_time) };
    let shader = shader.uniform_f32(0.0).uniform_f32(0.0).uniform_f32(0.0)
        .live_vec4(&s.inks[0]).live_vec4(&s.inks[1]).live_vec4(&s.inks[2]).live_vec4(&s.inks[3]);
    el().key("waves").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(Color::BLACK).shader(shader)
}

/// The open dropdown, under its button.
fn menu(s: &State, m: &'static str) -> El {
    let options: Vec<(String, bool)> = match m {
        "sort" => SORTS.iter().enumerate().map(|(i, l)| (l.to_string(), s.lib_sort == i as u8)).collect(),
        _ => std::iter::once(("All genres".to_string(), s.lib_genre.is_none()))
            .chain(genres(s).into_iter().map(|g| { let on = s.lib_genre.as_deref() == Some(&g); (g, on) })).collect(),
    };
    col().key(format!("menu-{m}")).anchored(format!("dd-{m}"), Side::Bottom, Align::Start, 6.0).w(220.0).padding(6.0).radius(14.0)
        .backdrop_blur(24.0).fill(c(0x1C1C1E).alpha(0.92)).border(1.0, white(0.14)).box_shadow(rune::Shadow::core_animation(0.0, 10.0, 15.0, black(0.45)))
        .children(options.into_iter().enumerate().map(move |(i, (l, on))| {
            row().key(format!("opt-{m}-{i}")).w_full().h(34.0).px(12.0).radius(9.0).items_center().cursor(Cursor::Pointer)
                .fill(if on { white(0.14) } else { white(0.0) }).hover_fill(white(0.1))
                .on_press(move |s: &mut State| {
                    if m == "sort" { s.lib_sort = i as u8; } else { s.lib_genre = if i == 0 { None } else { genres(s).get(i - 1).cloned() }; }
                    s.menu = None;
                })
                .child(label(l, 13.0, if on { 600.0 } else { 500.0 }, Color::WHITE))
        }))
}

const SORTS: [&str; 4] = ["Recently added", "A–Z", "Newest", "Top rated"];

/// The cards the genre and sort apply to: your server's films or shows on a home, else the library.
fn filterable(s: &State) -> Vec<Card> {
    match s.dest.home_index() {
        Some(i) if s.server_view[i] => s.homes[i].as_ref().map(|h| h.owned.iter().filter(|c| c.show == (i == 1)).cloned().collect()).unwrap_or_default(),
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
    if let Some(g) = &s.lib_genre { cards.retain(|c| c.genres.contains(g)); }
    match s.lib_sort {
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
        .on_press(move |s: &mut State| s.menu = if s.menu == Some(m) { None } else { Some(m) })
        .child(label(text_, 13.0, 600.0, Color::WHITE)).child(label("▾", 11.0, 600.0, white(0.8)))
}

fn message(m: &str) -> El {
    col().w_full().h(600.0).center().child(label(m, 16.0, 400.0, c(DIM)))
}

fn glass_circle(i: &'static rune::Icon, help: &str, size: f32) -> El {
    el().size(size, size).radius(size / 2.0).center().fill(c(0x2A2A2A).alpha(0.85)).gradient(white(0.14), black(0.28))
        .border_gradient(1.0, white(0.38), white(0.12)).hover_fill(c(0x3A3A3A).alpha(0.9)).cursor(Cursor::Pointer).help(help)
        .child(icon(i, size * 0.46).color(c(0xF2F2F2)))
}

// ---- sidebar --------------------------------------------------------------------------------------------------

fn sidebar(s: &State, h: f32) -> El {
    let mut bar = col().key("sidebar").pin(Some(GAP), Some(GAP), None, Some(GAP)).w(SIDEBAR_W)
        .radius(24.0).backdrop_blur(24.0).fill(c(0x18181A).alpha(0.42)).gradient(white(0.09), white(0.03))
        .border_gradient(1.0, white(0.38), white(0.12)).px(14.0).py(22.0)
        .child(label("jaskTV", 22.0, 800.0, c(0xF4F4F4)).pl(10.0).pb(22.0))
        .child(search_field(s))
        .child(el().h(18.0));
    for (i, d) in Dest::ALL.iter().copied().enumerate() {
        let selected = d == s.dest && s.searched.is_empty() && s.open.is_empty();
        let ic = match d { Dest::Movies => &icons::MOVIE, Dest::Shows => &icons::TV, Dest::Live => &icons::LIVE, Dest::Library => &icons::LIBRARY };
        bar = bar.child(row().key(format!("nav-{i}")).w_full().h(44.0).radius(14.0).px(12.0).gap(12.0).items_center()
            .fill(if selected { white(0.17) } else { white(0.0) }).hover_fill(if selected { white(0.17) } else { white(0.08) })
            .cursor(Cursor::Pointer).help(format!("Ctrl+{}", i + 1))
            .on_press(move |s: &mut State, tx: &mut Tx| s.select(d, tx))
            .child(icon(ic, 20.0).color(if selected { Color::WHITE } else { c(0xB0B0B0) }))
            .child(label(d.label(), 14.0, if selected { 600.0 } else { 500.0 }, if selected { Color::WHITE } else { c(0xC8C8C8) })))
            .child(el().h(4.0));
    }
    // Keep watching: as many as fit above the server row.
    if !s.watching.is_empty() {
        bar = bar.child(label("KEEP WATCHING", 11.0, 600.0, white(0.45)).pl(12.0).pt(22.0).pb(8.0));
        let used = 22.0 + 44.0 + 42.0 + 18.0 + 4.0 * 48.0 + 41.0 + 52.0 + 44.0 + 2.0 * GAP;
        let fits = (((h - used) / 62.0).floor().max(0.0)) as usize;
        for (i, w) in s.watching.iter().take(fits).enumerate() { bar = bar.child(keep_watching_row(s, w, i)).child(el().h(4.0)); }
    }
    bar.child(el().grow(1.0)).child(server_row(s))
}

fn search_field(s: &State) -> El {
    let field = text_input(&s.query, TextStyle::new(14.0, 400.0)).key("search").label("Search")
        .placeholder("Search", c(0xA8A8A8)).color(c(0xF5F5F5)).grow(1.0).shrink()
        .on_edit(|s: &mut State| &mut s.query);
    let mut r = row().w_full().h(42.0).radius(21.0).px(14.0).gap(9.0).items_center().fill(white(0.07)).hover_fill(white(0.1))
        .border(1.0, white(0.1)).cursor(Cursor::Text)
        .child(icon(&icons::SEARCH, 18.0).color(c(0xD8D8D8))).child(field);
    if !s.query.text.is_empty() {
        r = r.child(el().size(24.0, 24.0).radius(12.0).center().cursor(Cursor::Pointer).hover_fill(white(0.1)).help("Clear search")
            .on_press(|s: &mut State| s.query = rune::TextEdit::new("")).child(icon(&icons::CLOSE, 14.0).color(c(0xD0D0D0))));
    } else {
        r = r.child(label("Ctrl+F", 11.0, 400.0, c(0x8A8A8A)));
    }
    r
}

fn keep_watching_row(s: &State, w: &Watching, i: usize) -> El {
    let thumb = art(s, w.art.as_deref().or(w.card.poster.as_deref()), "w300", el().w(72.0).h(41.0).radius(7.0).clip_rounded(7.0).fill(c(0x26231F)))
        .child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(3.0).fill(black(0.45))
            .child(el().h_full().w(72.0 * (w.progress as f32).clamp(0.02, 1.0)).fill(Color::WHITE)));
    let detail = [w.detail.clone(), w.left.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let item = w.clone();
    row().key(format!("kw-{i}")).w_full().h(58.0).radius(12.0).px(8.0).gap(10.0).items_center().hover_fill(white(0.08)).cursor(Cursor::Pointer)
        .help(if w.play.is_some() { "Resume" } else { "Open" })
        .on_press(move |s: &mut State, tx: &mut Tx| match item.play.clone() {
            Some(p) => { let next = p.next.clone(); s.play(p, next); }
            None => s.open_card(item.card.clone(), tx),
        })
        .child(thumb)
        .child(col().grow(1.0).shrink().gap(2.0)
            .child(label(w.name.clone(), 13.0, 500.0, c(0xF2F2F2)).truncate())
            .child(label(detail, 11.0, 400.0, white(0.55)).truncate()))
}

fn server_row(s: &State) -> El {
    let (owned_films, owned_shows) = s.library.as_ref().map(|l| (l.owned.iter().filter(|c| !c.show).count(), l.owned.iter().filter(|c| c.show).count()))
        .unwrap_or((0, 0));
    let (dot, sub) = match s.server {
        None => (c(0x8A8A8A), "Looking…".to_string()),
        Some(false) => (c(0xE5806B), "Not running".to_string()),
        Some(true) => (c(0x7BD88F), format!("{owned_films} films · {owned_shows} shows")),
    };
    row().key("server").w_full().h(52.0).radius(14.0).px(8.0).gap(12.0).items_center().hover_fill(white(0.08)).cursor(Cursor::Pointer)
        .help("Open the server's dashboard")
        .on_press(|_: &mut State, tx: &mut Tx| { let _ = tx.open_url(&net::url("/")); })
        .child(el().size(34.0, 34.0)
            .child(el().size(34.0, 34.0).radius(10.0).center().fill(white(0.08)).child(icon(&icons::SERVER, 18.0).color(c(0xD0D0D0))))
            .child(el().absolute(26.0, 26.0).size(11.0, 11.0).radius(5.5).fill(c(0x151517)).center().child(el().size(7.0, 7.0).radius(3.5).fill(dot))))
        .child(col().grow(1.0).shrink().gap(2.0)
            .child(label("Your server", 13.0, 500.0, c(0xF0F0F0)))
            .child(label(sub, 11.0, 400.0, white(0.55)).truncate()))
}

// ---- cards ----------------------------------------------------------------------------------------------------

fn badge(t: impl Into<String>) -> El {
    el().px(6.0).py(4.0).radius(6.0).fill(black(0.72)).child(label(t, 11.0, 600.0, Color::WHITE).truncate())
}

/// A poster: rank top left, quality top right, year · rating at its foot, a check when it's on your server; the
/// title under it on two lines.
fn poster_card(s: &State, card: &Card, width: f32, key: String) -> El {
    let ph = width * 1.5;
    let mut poster = art(s, card.poster.as_deref(), "w342", el().w(width).h(ph).radius(8.0).clip_rounded(8.0).fill(c(0x26231F)));
    if let Some(rank) = card.rank { poster = poster.child(badge(rank.to_string()).absolute(5.0, 5.0)); }
    let top = [quality(card.quality).map(String::from), card.network.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    if !top.is_empty() { poster = poster.child(badge(top).pin(None, Some(5.0), Some(5.0), None)); }
    let foot = [card.year.map(|y| y.to_string()), card.status.clone(), rating(card.rating)].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    if !foot.is_empty() { poster = poster.child(badge(foot).pin(Some(6.0), None, None, Some(6.0))); }
    if card.owned || card.mine {
        poster = poster.child(el().pin(None, None, Some(6.0), Some(6.0)).size(20.0, 20.0).radius(10.0).fill(Color::WHITE).center().help("On your server")
            .child(label("✓", 12.0, 800.0, Color::BLACK)));
    }
    let open = card.clone();
    col().key(key).w(width).pt(7.0).cursor(Cursor::Pointer).hover_scale(1.04)
        .on_press(move |s: &mut State, tx: &mut Tx| s.open_card(open.clone(), tx))
        .child(poster.box_shadow(rune::Shadow::core_animation(0.0, 3.0, 5.0, black(0.4))))
        .child(label(card.title.clone(), 14.0, 500.0, c(INK)).wrap().max_lines(2).h(40.0).pt(5.0))
}

/// A 16:9 card: art, a dark foot, the title and network · status · rating.
fn wide_card(s: &State, card: &Card, width: f32, key: String, progress: Option<f64>) -> El {
    let h = width * 9.0 / 16.0;
    let sub = [card.network.clone(), card.status.clone(), card.year.filter(|_| card.network.is_none()).map(|y| y.to_string()), rating(card.rating)]
        .into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let mut img = art(s, card.backdrop.as_deref().or(card.poster.as_deref()), "w780", el().w(width).h(h).radius(10.0).clip_rounded(10.0).fill(c(0x26231F)))
        .child(el().pin(Some(0.0), Some(h * 0.45), Some(0.0), Some(0.0)).gradient(black(0.0), black(0.8)))
        .child(col().pin(Some(8.0), None, Some(8.0), Some(8.0)).gap(1.0)
            .child(label(card.title.clone(), 14.0, 600.0, c(INK)).truncate())
            .child(label(sub, 11.0, 500.0, c(DIM)).truncate()));
    if let Some(p) = progress {
        img = img.child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(3.0).fill(white(0.15))
            .child(el().h_full().w(width * (p as f32).clamp(0.0, 1.0)).fill(Color::WHITE)));
    }
    let open = card.clone();
    el().key(key).w(width).cursor(Cursor::Pointer).hover_scale(1.03)
        .on_press(move |s: &mut State, tx: &mut Tx| s.open_card(open.clone(), tx)).child(img)
}

fn section_title(t: &str) -> El { label(t, 20.0, 600.0, c(INK)) }

fn shelf_row(children: Vec<El>, key: String) -> El {
    row().key(key).w_full().scroll_x().scroll_x_wheel(false).gap(14.0).pl(PAGE_START + 16.0).pr(16.0).py(6.0).children(children)
}

/// Cards wrapped in rows across the page (the "All movies" grid, search, Library).
fn card_grid(s: &State, cards: &[Card], w: f32, key: &str) -> El {
    let usable = w - PAGE_START - 32.0;
    let cols = ((usable + 12.0) / (150.0 + 12.0)).floor().max(2.0);
    let width = (usable - (cols - 1.0) * 12.0) / cols;
    row().w_full().flex_wrap().gap(12.0).pl(PAGE_START + 16.0).pr(16.0)
        .children(cards.iter().enumerate().map(|(i, card)| poster_card(s, card, width, format!("{key}-{i}-{}", card.key))))
}

/// A long card grid that builds (and so fetches posters for) only the rows near the screen.
fn lazy_grid<F>(key: &str, count: usize, w: f32, card: F) -> El
where F: for<'a> Fn(&'a State, usize) -> Option<&'a Card> + 'static {
    let usable = w - PAGE_START - 32.0;
    let cols = ((usable + 12.0) / (150.0 + 12.0)).floor().max(2.0);
    let width = (usable - (cols - 1.0) * 12.0) / cols;
    let n = cols as usize;
    let (rows_key, cards_key) = (key.to_string(), key.to_string());
    col().key(key).w_full().growth(GrowthSpec::default()).virtual_rows(count.div_ceil(n), width * 1.5 + 52.0,
        move |_: &State, r| Cow::Owned(format!("{rows_key}-r{r}-{n}")),
        move |s: &State, r| {
            let mut line = row().w_full().gap(12.0).pl(PAGE_START + 16.0).pr(16.0).pb(12.0);
            for j in r * n..(r + 1) * n {
                if let Some(c) = card(s, j) { line = line.child(poster_card(s, c, width, format!("{cards_key}-{j}-{}", c.key))); }
            }
            line
        })
}

// ---- Movies / Shows home ---------------------------------------------------------------------------------------

fn home_page(s: &State, i: usize, w: f32, h: f32) -> El {
    let Some(home) = &s.homes[i] else {
        return if s.server == Some(false) { message("The jaskTV server isn't answering on this PC.") } else { message("Loading…") };
    };
    let owned = home.owned.iter().filter(|c| c.show == (i == 1)).count();
    if s.server_view[i] {
        let cards = sorted(s, filterable(s));
        return col().w_full().pt(HEADER + 8.0).pb(48.0).gap(16.0)
            .child(browse_chips(s, i, owned).pl(PAGE_START + 16.0))
            .child(card_grid(s, &cards, w, &format!("server{i}")));
    }
    let mut page = col().w_full().pb(48.0).gap(12.0);
    if !home.featured.is_empty() { page = page.child(hero(s, home, i, w, h)); } else { page = page.child(el().h(72.0)); }
    page = page.child(browse_chips(s, i, owned).pl(PAGE_START + 16.0).pb(4.0));
    for shelf in &home.shelves {
        page = page.child(section_title(&shelf.title).pl(PAGE_START + 16.0).pt(10.0));
        let cards: Vec<El> = shelf.items.iter().enumerate().map(|(n, card)| if shelf.style == "wide" {
            wide_card(s, card, 340.0, format!("{}-{n}", shelf.id), None)
        } else { poster_card(s, card, 158.0, format!("{}-{n}", shelf.id)) }).collect();
        page = page.child(shelf_row(cards, format!("shelf-{i}-{}", shelf.id)));
    }
    if !home.all.is_empty() {
        page = page.child(section_title(&home.all_title).pl(PAGE_START + 16.0).pt(12.0))
            .child(lazy_grid(&format!("all{i}"), home.all.len(), w, move |s, n| s.homes[i].as_ref().and_then(|h| h.all.get(n))));
    }
    page
}

/// All, or only what's on your server (with its sort and genre).
fn browse_chips(s: &State, i: usize, owned: usize) -> El {
    let server = s.server_view[i];
    let mut r = row().gap(8.0).items_center()
        .child(chip(format!("have-all-{i}"), "All", !server).on_press(move |s: &mut State, tx: &mut Tx| { s.server_view[i] = false; s.menu = None; tx.scroll_to_y("page", 0.0); }))
        .child(chip(format!("have-server-{i}"), &format!("On your server  {owned}"), server)
            .on_press(move |s: &mut State, tx: &mut Tx| { s.server_view[i] = true; s.menu = None; tx.scroll_to_y("page", 0.0); }));
    if server {
        r = r.child(dropdown(s, "sort", SORTS[s.lib_sort as usize % 4].to_string()))
            .child(dropdown(s, "genre", s.lib_genre.clone().unwrap_or_else(|| "All genres".into())));
    }
    r
}

/// The hero: the featured title's art across the top, its logo, facts and overview, Details on the right.
fn hero(s: &State, home: &Home, i: usize, w: f32, h: f32) -> El {
    let height = (h * 0.52).clamp(300.0, 480.0);
    let n = s.hero[i] % home.featured.len();
    let card = &home.featured[n];
    let backdrop = art(s, card.backdrop.as_deref().or(card.poster.as_deref()), "w1280", el().w_full().h_full()).key(format!("hero-art-{}", card.key))
        .transition(rune::Transition::opacity());
    let facts = [card.rank.map(|r| format!("#{r} this week")), card.year.map(|y| y.to_string()), card.network.clone(), card.status.clone(),
        rating(card.rating), quality(card.quality).map(String::from)].into_iter().flatten().collect::<Vec<_>>().join("  ·  ");
    let mut text_block = col().max_w(600.0).child(title_art(s, card.logo.as_deref(), &card.title, 440.0, 130.0)).child(el().h(10.0));
    if !facts.is_empty() { text_block = text_block.child(label(facts, 14.0, 500.0, c(0xC9C5C0)).truncate()); }
    if let Some(o) = &card.overview { text_block = text_block.child(label(o.clone(), 14.0, 400.0, c(0xDADADA)).wrap().max_lines(3).pt(12.0)); }
    let open = card.clone();
    let details = row().key("hero-details").h(52.0).px(26.0).gap(6.0).radius(26.0).items_center().cursor(Cursor::Pointer)
        .backdrop_blur(20.0).fill(white(0.16)).border_gradient(1.0, white(0.42), white(0.12)).hover_fill(white(0.24))
        .on_press(move |s: &mut State, tx: &mut Tx| s.open_card(open.clone(), tx))
        .child(icon(&icons::INFO, 22.0).color(Color::WHITE)).child(label("Details", 14.0, 600.0, Color::WHITE));
    let dots = row().gap(6.0).items_center().children((0..home.featured.len()).map(|d| {
        let sz = if d == n { 7.0 } else { 5.0 };
        el().key(format!("dot-{d}")).size(sz, sz).radius(sz / 2.0).fill(if d == n { Color::WHITE } else { white(0.4) })
            .cursor(Cursor::Pointer).on_press(move |s: &mut State| { s.hero[i] = d; s.hero_at = s.clock; })
    }));
    let _ = w;
    el().key(format!("hero-{i}")).w_full().h(height + 24.0)
        .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(backdrop)
            .mask_linear(std::f32::consts::PI, [(0.0, 1.0), (0.7, 1.0), (1.0, 0.0)]))
        .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, black(0.75)), (0.35, black(0.45)), (0.7, black(0.0))]))
        .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .linear_gradient(std::f32::consts::PI, [(0.0, black(0.35)), (0.2, black(0.0)), (1.0, black(0.0))]))
        .child(el().pin(Some(PAGE_START), Some(0.0), Some(0.0), Some(24.0)).on_press(move |s: &mut State, tx: &mut Tx| {
            let card = s.homes[i].as_ref().and_then(|h| h.featured.get(s.hero[i] % h.featured.len().max(1)).cloned());
            if let Some(c) = card { s.open_card(c, tx); }
        }))
        .child(row().pin(Some(PAGE_START + 44.0), None, Some(44.0), Some(24.0 + 36.0)).items_end().gap(32.0)
            .child(text_block.grow(1.0).shrink()).child(details))
        .child(dots.pin(Some(PAGE_START + 44.0), None, None, Some(24.0 + 14.0)))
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
    let mut page = col().w_full().pt(HEADER + 8.0).pb(40.0).gap(14.0).child(section_title(&format!("Results for “{q}”")).pl(PAGE_START + 16.0));
    match &s.results {
        None => page = page.child(label("Searching…", 14.0, 400.0, c(DIM)).pl(PAGE_START + 16.0)),
        Some(r) if r.is_empty() => page = page.child(label(format!("Nothing matches “{q}”"), 14.0, 400.0, c(DIM)).pl(PAGE_START + 16.0)),
        Some(r) => page = page.child(card_grid(s, r, w, "search")),
    }
    page
}

fn library_page(s: &State, w: f32) -> El {
    let Some(lib) = &s.library else { return message("Loading…") };
    let mut page = col().w_full().pt(HEADER + 8.0).pb(48.0).gap(14.0);
    if !s.watching.is_empty() {
        page = page.child(section_title("Continue watching").pl(PAGE_START + 16.0));
        let cards: Vec<El> = s.watching.iter().enumerate().map(|(n, wt)| {
            let mut card = wt.card.clone();
            card.title = [Some(wt.name.clone()), wt.detail.clone()].into_iter().flatten().collect::<Vec<_>>().join("  ·  ");
            card.backdrop = wt.art.clone().or(card.backdrop);
            let item = wt.clone();
            wide_card(s, &card, 300.0, format!("cw-{n}"), Some(wt.progress))
                .on_press(move |s: &mut State, tx: &mut Tx| match item.play.clone() {
                    Some(p) => { let next = p.next.clone(); s.play(p, next); }
                    None => s.open_card(item.card.clone(), tx),
                })
        }).collect();
        page = page.child(shelf_row(cards, "continue".into()));
    }
    page = page.child(row().gap(16.0).items_center().pl(PAGE_START + 16.0).pt(10.0).child(section_title("Your library"))
        .child(row().gap(8.0).items_center()
            .children(["All", "Movies", "TV shows"].iter().enumerate().map(|(i, l)|
                chip(format!("type-{i}"), l, s.lib_type == i as u8).on_press(move |s: &mut State| { s.lib_type = i as u8; s.lib_genre = None; })))
            .child(dropdown(s, "genre", s.lib_genre.clone().unwrap_or_else(|| "All genres".into())))
            .child(dropdown(s, "sort", SORTS[s.lib_sort as usize % 4].to_string()))));
    if lib.owned.is_empty() {
        return page.child(label("No jaskTV server with a library on this PC. Add folders on the server dashboard (http://localhost:7000/admin/library).",
            14.0, 400.0, c(DIM)).pl(PAGE_START + 16.0));
    }
    let mine = sorted(s, filterable(s));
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
    let height = (h * 0.62).clamp(360.0, 560.0);
    let backdrop = card.backdrop.as_deref().or(d.and_then(|d| d.backdrop.as_deref())).or(card.poster.as_deref());
    let logo = d.and_then(|d| d.logo.as_deref()).or(card.logo.as_deref());
    let mut facts: Vec<El> = Vec::new();
    if let Some(a) = d.and_then(|d| d.age_rating.clone()) { facts.push(el().px(7.0).py(2.0).radius(5.0).border(1.0, white(0.6)).child(label(a, 12.0, 600.0, Color::WHITE))); }
    let runtime = d.and_then(|d| d.runtime).map(|m| if card.show { format!("{m}m episodes") } else if m >= 60 { format!("{}h {}m", m / 60, m % 60) } else { format!("{m}m") });
    let seasons = d.and_then(|d| d.seasons).filter(|_| card.show).map(|n| format!("{n} season{}", if n == 1 { "" } else { "s" }));
    let genres = d.map(|d| d.genres.clone()).filter(|g| !g.is_empty()).unwrap_or_else(|| card.genres.clone());
    for f in [card.year.or(d.and_then(|d| d.year)).map(|y| y.to_string()), runtime, seasons, (!genres.is_empty()).then(|| genres.iter().take(3).cloned().collect::<Vec<_>>().join(", ")),
        rating(d.and_then(|d| d.tmdb_score).or(card.rating)), quality(card.quality).map(String::from), d.and_then(|d| d.status.clone())].into_iter().flatten() {
        facts.push(label(f, 14.0, 500.0, white(0.85)));
    }
    let mut head = col().gap(14.0).max_w(680.0).child(title_art(s, logo, &card.title, 480.0, 150.0));
    if let Some(t) = d.and_then(|d| d.tagline.clone()) { head = head.child(label(t, 16.0, 500.0, white(0.75))); }
    head = head.child(row().gap(14.0).items_center().flex_wrap().children(facts));
    if let Some(o) = d.and_then(|d| d.overview.clone()).or(card.overview.clone()) { head = head.child(label(o, 15.0, 400.0, white(0.82)).wrap().max_lines(4).w(640.0)); }
    head = head.child(play_buttons(page, card));

    let mut body = col().w_full().pb(60.0).gap(14.0)
        .child(el().key("title-hero").w_full().h(height)
            .child(art(s, backdrop, "w1280", el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)))
                .mask_linear(std::f32::consts::PI, [(0.0, 1.0), (0.7, 1.0), (1.0, 0.0)]))
            .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, c(CANVAS).alpha(0.95)), (0.4, c(CANVAS).alpha(0.6)), (0.75, c(CANVAS).alpha(0.0))]))
            .child(head.pin(Some(PAGE_START + 44.0), None, None, Some(28.0))));
    if page.is_none() && card.tmdb.is_some() { body = body.child(label("Loading…", 14.0, 400.0, c(DIM)).pl(PAGE_START + 44.0)); }
    if let Some(p) = page {
        let eps = if !p.own.is_empty() && card.show { &p.own } else { &p.episodes };
        if card.show && !eps.is_empty() { body = body.child(episodes(s, eps, open.season, w)); }
        if card.show && eps.is_empty() && !open.guide.is_empty() { body = body.child(guide(s, open, d)); }
    }
    if let Some(d) = d {
        if !d.cast.is_empty() {
            body = body.child(section_title("Cast").pl(PAGE_START + 44.0).pt(10.0))
                .child(shelf_row(d.cast.iter().take(20).enumerate().map(|(n, p)| cast_card(s, p, n)).collect(), "cast".into()).pl(PAGE_START + 44.0));
        }
        if !d.collection.is_empty() {
            body = body.child(section_title(d.collection_name.as_deref().unwrap_or("Collection")).pl(PAGE_START + 44.0).pt(10.0))
                .child(shelf_row(d.collection.iter().enumerate().map(|(n, r)| ref_card(s, r, format!("col-{n}"))).collect(), "collection".into()).pl(PAGE_START + 44.0));
        }
        if !d.recommendations.is_empty() {
            body = body.child(section_title("More like this").pl(PAGE_START + 44.0).pt(10.0))
                .child(shelf_row(d.recommendations.iter().take(20).enumerate().map(|(n, r)| ref_card(s, r, format!("rec-{n}"))).collect(), "recs".into()).pl(PAGE_START + 44.0));
        }
        body = body.child(about(d));
    }
    body
}

/// Play (or Resume) the first thing there is: your own file, the best copy, or the episode you're on.
fn play_buttons(page: Option<&TitlePage>, card: &Card) -> El {
    let Some(p) = page else { return row() };
    let as_playing = |e: &Episode, subtitle: Option<String>| Playing { url: e.url.clone(), media_key: e.media_key.clone(),
        title: if card.show { format!("{} · {}", e.label, e.name.clone().unwrap_or_default()) } else { card.title.clone() }, subtitle,
        intro: e.intro, credits: e.credits, start: e.position.as_ref().map(|p| p.p), next: vec![] };
    let mut choice: Option<(String, Playing, Vec<Playing>)> = None;
    if card.show {
        let eps = if !p.own.is_empty() { &p.own } else { &p.episodes };
        // The episode you're part way through, or the one after the last you finished, else the first.
        let at = eps.iter().rposition(|e| e.position.as_ref().is_some_and(|x| x.p > 0)).unwrap_or(0);
        let at = match eps.get(at).and_then(|e| e.position.as_ref()) { Some(x) if x.d > 0 && x.p as f64 / x.d as f64 > 0.95 => (at + 1).min(eps.len().saturating_sub(1)), _ => at };
        if let Some(e) = eps.get(at) {
            let resume = e.position.as_ref().is_some_and(|x| x.p > 5_000);
            let next = eps[at + 1..].iter().map(|e| as_playing(e, Some(card.title.clone()))).collect();
            choice = Some((format!("{} {}", if resume { "Resume" } else { "Play" }, e.label), as_playing(e, Some(card.title.clone())), next));
        }
    } else if let Some(e) = p.own.first() {
        choice = Some((if e.position.as_ref().is_some_and(|x| x.p > 5_000) { "Resume".into() } else { "Play".into() }, as_playing(e, None), vec![]));
    } else if let Some(cp) = p.copies.first() {
        let e = Episode { url: cp.url.clone(), media_key: cp.media_key.clone(), position: cp.position.clone(), ..Default::default() };
        choice = Some((if cp.position.as_ref().is_some_and(|x| x.p > 5_000) { "Resume".into() } else { "Play".into() }, as_playing(&e, None), vec![]));
    }
    match choice {
        Some((t, item, next)) => row().gap(12.0).pt(4.0).child(pill(&t, &icons::PLAY, true).key("play")
            .on_press(move |s: &mut State| s.play(item.clone(), next.clone()))),
        None => row().pt(4.0).child(label("Not in your library or on your server", 14.0, 500.0, c(DIM))),
    }
}

fn episodes(s: &State, eps: &[Episode], _season: i64, w: f32) -> El {
    let title = s.open.last().map(|o| o.card.title.clone()).unwrap_or_default();
    let usable = w - PAGE_START - 88.0;
    let cols = ((usable + 16.0) / (300.0 + 16.0)).floor().max(1.0);
    let width = (usable - (cols - 1.0) * 16.0) / cols;
    let all: Vec<Playing> = eps.iter().map(|e| Playing { url: e.url.clone(), media_key: e.media_key.clone(), subtitle: Some(title.clone()),
        title: format!("{} · {}", e.label, e.name.clone().unwrap_or_default()), intro: e.intro, credits: e.credits, start: e.position.as_ref().map(|p| p.p), next: vec![] }).collect();
    let mut seasons: Vec<i64> = eps.iter().map(|e| e.season).collect();
    seasons.sort();
    seasons.dedup();
    let mut out = col().w_full().gap(14.0).pt(6.0);
    for season in seasons {
        out = out.child(section_title(&if season == 0 { "Specials".to_string() } else { format!("Season {season}") }).key(format!("season-{season}")).pl(PAGE_START + 44.0).pt(8.0));
        out = out.child(row().w_full().flex_wrap().gap(16.0).pl(PAGE_START + 44.0).pr(44.0).children(eps.iter().enumerate().filter(|(_, e)| e.season == season).map(|(at, e)| {
            let (item, next) = (all[at].clone(), all[at + 1..].to_vec());
            let progress = e.position.as_ref().filter(|p| p.d > 0).map(|p| if p.p as f64 / p.d as f64 > 0.95 { 1.0 } else { p.p as f32 / p.d as f32 });
            let mut still = art(s, e.still.as_deref(), "w300", el().w(width).h(width * 9.0 / 16.0).radius(12.0).clip_rounded(12.0).fill(c(0x26231F)));
            if let Some(p) = progress {
                still = still.child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(3.0).fill(black(0.5)).child(el().h_full().w(width * p.clamp(0.0, 1.0)).fill(Color::WHITE)));
            }
            let name = e.name.clone().filter(|n| !n.trim().to_lowercase().starts_with("episode"));
            col().key(format!("ep-{}", e.media_key)).w(width).gap(6.0).cursor(Cursor::Pointer).hover_scale(1.02)
                .on_press(move |s: &mut State| s.play(item.clone(), next.clone()))
                .child(still)
                .child(label(match name { Some(n) => format!("{}. {n}", e.episode), None => format!("Episode {}", e.episode) }, 14.0, 600.0, c(INK)).truncate())
                .child(label(e.overview.clone().unwrap_or_default(), 12.0, 400.0, c(DIM)).wrap().max_lines(2))
        })));
    }
    out
}

fn guide(s: &State, open: &crate::Open, d: Option<&Details>) -> El {
    let seasons = d.and_then(|d| d.seasons).unwrap_or(1).max(1);
    let chips = row().gap(8.0).pl(PAGE_START + 44.0).children((1..=seasons).map(|n| {
        let on = n == open.season;
        el().key(format!("gs-{n}")).h(34.0).px(14.0).radius(17.0).center().fill(if on { Color::WHITE } else { white(0.1) }).cursor(Cursor::Pointer)
            .on_press(move |s: &mut State| { let at = s.open.len() - 1; s.load_guide(at, n); })
            .child(label(format!("Season {n}"), 13.0, 600.0, if on { Color::BLACK } else { Color::WHITE }))
    }));
    let list = row().w_full().flex_wrap().gap(16.0).pl(PAGE_START + 44.0).pr(44.0).children(open.guide.iter().map(|e| {
        col().key(format!("g-{}-{}", e.season, e.episode)).w(300.0).gap(6.0)
            .child(art(s, e.still.as_deref(), "w300", el().w(300.0).h(169.0).radius(10.0).clip_rounded(10.0).fill(c(0x26231F))))
            .child(label(format!("E{} · {}", e.episode, e.name.clone().unwrap_or_default()), 14.0, 600.0, c(INK)).truncate())
            .child(label(e.overview.clone().unwrap_or_default(), 12.0, 400.0, c(DIM)).wrap().max_lines(2))
    }));
    col().w_full().gap(14.0).child(section_title("Episodes").pl(PAGE_START + 44.0)).child(chips).child(list)
}

fn cast_card(s: &State, p: &Person, n: usize) -> El {
    col().key(format!("cast-{n}")).w(110.0).gap(6.0).items_center()
        .child(art(s, p.photo.as_deref(), "w185", el().size(96.0, 96.0).radius(48.0).clip_rounded(48.0).fill(c(0x26231F))))
        .child(label(p.name.clone(), 13.0, 600.0, c(INK)).truncate().max_w(110.0))
        .child(label(p.role.clone().unwrap_or_default(), 11.0, 400.0, c(DIM)).truncate().max_w(110.0))
}

fn ref_card(s: &State, r: &TitleRef, key: String) -> El {
    let rr = r.clone();
    let meta = [r.year.map(|y| y.to_string()), rating(r.rating)].into_iter().flatten().collect::<Vec<_>>().join("  ·  ");
    col().key(key).w(150.0).gap(6.0).cursor(Cursor::Pointer).hover_scale(1.03)
        .on_press(move |s: &mut State, tx: &mut Tx| s.open_ref(&rr, tx))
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
    let mut col_ = col().gap(10.0).pl(PAGE_START + 44.0).pr(44.0).pt(10.0).child(section_title("About"));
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

fn clock_text(t: f64) -> String {
    let t = t.max(0.0) as i64;
    if t >= 3600 { format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60) } else { format!("{}:{:02}", t / 60, t % 60) }
}

fn player(s: &State, p: &Play, w: f32, h: f32) -> El {
    let (t, dur) = (p.time(), p.duration);
    let playing = p.playing();
    let shown = !playing || s.clock < p.shown_until || p.scrub.is_some();
    let mut root = el().key("player").w_full().h_full().fill(Color::BLACK)
        .on_pointer_move(|s: &mut State, _| { let c = s.clock; if let Some(p) = &mut s.play { p.shown_until = c + 3.0; } });
    if let Some(pl) = &p.player {
        root = root.child(el().key("video").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).video(pl, SurfaceFit::Fit)
            .on_press(|s: &mut State| { let c = s.clock; if let Some(p) = &mut s.play { p.toggle(); p.shown_until = c + 3.0; } }));
    }
    if let Some(e) = &p.error {
        root = root.child(col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().gap(10.0)
            .child(label(e.clone(), 15.0, 500.0, white(0.85)).wrap().max_w(640.0)));
    } else if p.player.as_ref().is_none_or(|pl| matches!(pl.state(), rune::PlayerState::Loading)) {
        root = root.child(col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().child(label("Opening…", 16.0, 500.0, white(0.8))));
    }
    // Skip intro / Skip credits / Next episode, where the server found them.
    let in_range = |r: Option<[f64; 2]>| r.filter(|r| t >= r[0] && t < r[1] - 1.0);
    let skip = if let Some(r) = in_range(p.item.intro) { Some(("Skip intro".to_string(), Some(r[1]))) }
        else if let Some(r) = in_range(p.item.credits) { Some((if p.queue.is_empty() { "Skip credits".to_string() } else { "Next episode".to_string() }, if p.queue.is_empty() { Some(r[1]) } else { None })) }
        else if !p.queue.is_empty() && dur > 0.0 && dur - t < 30.0 { Some(("Next episode".to_string(), None)) } else { None };
    if let Some((label_, to)) = skip {
        root = root.child(row().key("skip").pin(None, None, Some(48.0), Some(if shown { 130.0 } else { 48.0 })).h(46.0).px(22.0).radius(23.0).items_center().gap(8.0)
            .fill(white(0.92)).cursor(Cursor::Pointer).hover_fill(Color::WHITE)
            .on_press(move |s: &mut State| match to { Some(at) => s.seek_to(at), None => s.next() })
            .child(icon(&icons::NEXT, 16.0).color(Color::BLACK)).child(label(label_, 15.0, 600.0, Color::BLACK)));
    }
    if !shown { return root; }
    let at = p.scrub.unwrap_or(t);
    let fraction = if dur > 0.0 { (at / dur) as f32 } else { 0.0 };
    let bar_w = w - 96.0;
    let top = row().key("player-top").pin(Some(0.0), Some(0.0), Some(0.0), None).h(110.0).px(28.0).pt(24.0).gap(16.0)
        .gradient(black(0.7), black(0.0))
        .child(glass_circle(&icons::BACK, "Back (Esc)", 44.0).on_press(|s: &mut State| s.stop()))
        .child(col().gap(3.0).pt(2.0)
            .child(label(p.item.subtitle.clone().unwrap_or_else(|| p.item.title.clone()), 18.0, 700.0, Color::WHITE))
            .child(label(if p.item.subtitle.is_some() { p.item.title.clone() } else { String::new() }, 13.0, 400.0, white(0.75))))
        .child(el().grow(1.0).h(40.0).window_drag());
    let seek = el().key("seek").w(bar_w).h(24.0).center().cursor(Cursor::Pointer)
        .on_drag(move |s: &mut State, d: &mut rune::Drag, _: &mut Tx| {
            let c = s.clock;
            let Some(p) = &mut s.play else { return };
            p.shown_until = c + 3.0;
            if p.duration <= 0.0 || d.w <= 0.0 { return; }
            let at = (d.x / d.w).clamp(0.0, 1.0) as f64 * p.duration;
            if d.phase == Phase::Up { p.scrub = None; s.seek_to(at); } else { p.scrub = Some(at); }
        })
        .child(el().w(bar_w).h(4.0).radius(2.0).fill(white(0.25))
            .child(el().h_full().w(bar_w * fraction.clamp(0.0, 1.0)).radius(2.0).fill(Color::WHITE)));
    let buttons = row().gap(14.0).items_center()
        .child(glass_circle(if playing { &icons::PAUSE } else { &icons::PLAY }, if playing { "Pause (Space)" } else { "Play (Space)" }, 48.0)
            .on_press(|s: &mut State| if let Some(p) = &mut s.play { p.toggle(); }))
        .child(glass_circle(&icons::REWIND, "Back 10 s (←)", 40.0).on_press(|s: &mut State| { let t = s.play.as_ref().map(|p| p.time()).unwrap_or(0.0); s.seek_to(t - 10.0); }))
        .child(glass_circle(&icons::FORWARD, "Forward 10 s (→)", 40.0).on_press(|s: &mut State| { let t = s.play.as_ref().map(|p| p.time()).unwrap_or(0.0); s.seek_to(t + 10.0); }))
        .child(label(format!("{} / {}", clock_text(at), clock_text(dur)), 14.0, 500.0, white(0.9)).pl(6.0))
        .child(el().grow(1.0))
        .child(if p.queue.is_empty() { el() } else { glass_circle(&icons::NEXT, "Next episode", 40.0).on_press(|s: &mut State| s.next()) })
        .child(glass_circle(&icons::FULLSCREEN, "Full screen (F)", 40.0).on_press(|s: &mut State, tx: &mut Tx| { s.fullscreen = !s.fullscreen; tx.set_full_screen(s.fullscreen); }));
    let bottom = col().key("player-bottom").pin(Some(0.0), None, Some(0.0), Some(0.0)).h(130.0).px(48.0).pb(26.0).gap(12.0).justify_end()
        .gradient(black(0.0), black(0.75)).child(seek).child(buttons.w(bar_w));
    let _ = h;
    root.child(top).child(bottom)
}
