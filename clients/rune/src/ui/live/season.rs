//! The Sport tab's Season: one sport's year (its rounds and who won them, or its parts, playoffs and tables), and every
//! followed sport's side by side. It's the leagues' own news, the same whatever the playlist has; a round or a series
//! pressed goes to its days, where the ways to watch it are.
use super::sport::{phone_spans, remote_line, remote_row, WEEKS};
use super::*;

/// Seasons back from the one on now or next.
const BACK: std::ops::RangeInclusive<i64> = 0..=5;
/// In `Guide::more` when results were asked for while scores are hidden.
const SHOWN: &str = "season-results";
const GOLD: u32 = 0xF0B429;
/// The widest one sport's season is laid out.
const WIDEST: f32 = 1560.0;

/// Something to do with one sport's calendar.
struct Entry<'a> { sport: &'a str, title: String, from: i64, to: i64, over: bool, round: Option<&'a Round> }

impl Guide {
    fn season(&self, sport: &str, back: i64) -> Option<&Season> { self.seasons.get(&(sport.to_string(), back))?.1.as_ref() }
    fn season_sports(&self) -> impl Iterator<Item = &SportInfo> { self.sport.followed.iter().filter_map(move |k| self.sport_info(k)).filter(|i| i.season) }
    /// The seasons the page shows: a sport's and, for its champions, the one before; or for a year, the two that are in it.
    fn seasons_shown(&self) -> Vec<(String, i64)> {
        let back = self.season_back;
        match &self.only {
            Some(k) => [back, back + 1].iter().filter(|_| self.sport_info(k).is_some_and(|i| i.season)).map(|b| (k.clone(), *b)).collect(),
            None => self.season_sports().flat_map(|i| [back - 1, back].map(|b| (i.key.clone(), b))).filter(|x| x.1 >= 0).collect(),
        }
    }
    /// What's in some of the seasons held between two days, in order.
    fn entries(&self, from: i64, to: i64) -> Vec<Entry<'_>> {
        let mut out = Vec::new();
        for info in self.season_sports() {
            for back in [self.season_back, self.season_back - 1] {
                let Some(x) = self.season(&info.key, back) else { continue };
                out.extend(x.rounds.iter().map(|r| Entry { sport: &info.key, title: r.title.clone(), from: day_of(r.start), to: day_of(r.end), over: r.over, round: Some(r) }));
                // A league's first games are its season's start; the rest of its parts go by their names.
                out.extend(x.parts.iter().map(|p| Entry { sport: &info.key, title: format!("{} {}", info.label, if p.name == "Playoffs" { "playoffs start" } else if p.name == "Play-In" { "Play-In starts" } else { "season starts" }), from: day_of(p.start), to: day_of(p.start), over: p.start < self.now, round: None }));
            }
        }
        out.retain(|e| e.to >= from && e.from < to);
        out.sort_by_key(|e| e.from);
        out
    }
}

/// Goes to a day of a sport: its week, or on a phone its month, but for a race weekend, which has a page.
fn go_to(s: &mut State, sport: &str, day: i64, tx: &mut Tx) {
    let (today, p) = (s.live.today(), s.live_width());
    s.live.only = Some(sport.to_string());
    (s.live.chosen, s.live.over) = (None, None);
    if p.phone() && !s.live.is_meeting(sport) {
        let mut ahead = 0;
        while month_first(today, ahead) > day { ahead -= 1; }
        while month_first(today, ahead + 1) <= day { ahead += 1; }
        (s.live.span, s.live.month, s.live.month_day) = (Span::Month, ahead, Some(day));
        land(tx, format!("month-{day}"));
    } else {
        (s.live.span, s.live.week) = (Span::Week, (day - today).div_euclid(7));
        land(tx, "week-back".into());
    }
    tx.scroll_to_y("page", 0.0);
    tx.instant();
}
/// Whether [`go_to`] has that day to show.
fn can_go(s: &State, day: i64) -> bool { WEEKS.contains(&(day - s.live.today()).div_euclid(7)) }

/// A press that goes to a day of a sport, for what has one.
fn goes(s: &State, e: El, sport: &str, day: i64) -> El {
    if !can_go(s, day) { return if on_tv() { e.stop() } else { e }; }
    let sport = sport.to_string();
    e.cursor(Cursor::Pointer).stop().on_press(move |s: &mut State, tx: &mut Tx| go_to(s, &sport, day, tx))
}

/// Results are kept back while scores are hidden, until they're asked for.
fn hidden(s: &State) -> bool { s.prefs.hide_scores && !s.live.more.contains(SHOWN) }

fn range(from: i64, to: i64) -> String {
    if from == to { return date_short(from); }
    let (a, b) = (date_short(from), date_short(to));
    let month = |x: &str| x.split(' ').nth(1).map(str::to_string);
    if month(&a) == month(&b) { format!("{}–{b}", date_number(from)) } else { format!("{a} – {b}") }
}

pub(super) fn season_page(s: &State, p: Page) -> El {
    let g = &s.live;
    let page = col().w(p.width).gap(if p.phone() { 14.0 } else { 18.0 }).children(p.phone().then(|| phone_spans(s, p)));
    let Some(key) = &g.only else { return year_page(s, p, page) };
    // Across a big screen a table's names and numbers would be too far apart to read as one line.
    let p = p.within(WIDEST);
    let Some(info) = g.sport_info(key) else { return page };
    if !info.season { return page.child(blank(p, &format!("{} has no season to lay out. Month has its games.", info.label))); }
    let Some(x) = g.season(key, g.season_back) else {
        let failed = g.seasons.get(&(key.clone(), g.season_back)).is_some_and(|x| x.0 > 0.0);
        return page.child(head(s, p, &info.label, None)).child(blank(p, if failed { "Couldn’t load the season. Retrying…" } else { "Loading the season…" }));
    };
    let sub = match (x.rounds.first(), x.rounds.last()) {
        (Some(a), Some(b)) => Some(format!("{}, {}", plural(x.rounds.len(), if info.meeting { "race" } else { "event" }), range(day_of(a.start), day_of(b.end)))),
        _ => None,
    };
    let mut page = page.child(head(s, p, &format!("{} {}", info.label, x.label), sub));
    if hidden(s) && (!x.champions.is_empty() || !x.bracket.is_empty() || x.rounds.iter().any(|r| r.winner.is_some())) {
        remote_row(s, SHOWN.into(), vec![SHOWN.into()], None, None);
        page = page.child(row().child(pick(SHOWN.into(), "Show results", false).stop().on_press(|s: &mut State, tx: &mut Tx| { s.live.more.insert(SHOWN.into()); land(tx, "season-back".into()); tx.instant(); })));
    }
    if !x.rounds.is_empty() { return page.child(rounds_view(s, p, info, x)); }
    page = page.children((!x.parts.is_empty()).then(|| parts_bar(s, p, x)));
    if !hidden(s) {
        page = page.children((!x.champions.is_empty()).then(|| champions(s, p.width.min(560.0), x)));
        if !x.bracket.is_empty() { page = page.child(bracket(s, p, key, x)); } else if !x.series.is_empty() { page = page.child(series_list(s, p, key, &x.series)); }
    }
    // A season that's over gives itself away in its table.
    if hidden(s) && !x.champions.is_empty() { return page; }
    page.children((!x.tables.is_empty()).then(|| tables(s, p, &x.tables)))
}

/// What's shown, and the way to the season before and after.
fn head(s: &State, p: Page, title: &str, sub: Option<String>) -> El {
    let size = if p.phone() { 44.0 } else { 38.0 };
    let turn = |key: &'static str, by: i64, face: &'static rune::Icon, name: &'static str| {
        let can = BACK.contains(&(s.live.season_back + by));
        el().key(key).size(size, size).radius(size / 2.0).center().fill(white(0.1)).hover_fill(white(0.18)).press_fill(white(0.26)).opacity(if can { 1.0 } else { 0.35 }).cursor(Cursor::Pointer).label(name).child(icon(face, 17.0).color(Color::WHITE))
            .stop().on_press(move |s: &mut State, tx: &mut Tx| if can { s.live.season_back += by; tx.instant(); })
    };
    remote_row(s, "season-turn".into(), (s.live.season_back != 0).then(|| "to-today".into()).into_iter().chain(["season-back".into(), "season-on".into()]).collect(), Some("season-back".into()), None);
    let words = label(title, if p.phone() { 20.0 } else { 24.0 }, 700.0, c(INK)).truncate();
    let sub = sub.map(|t| label(t, 13.5, 400.0, c(DIM)).truncate());
    let words = if p.phone() { col().grow(1.0).shrink().gap(3.0).child(words).children(sub) } else { row().grow(1.0).shrink().gap(12.0).items_end().child(words.shrink()).children(sub.map(|t| t.pb(3.0).shrink())) };
    row().w(p.width).gap(8.0).items_center().child(words).children(to_today(s, size)).child(turn("season-back", 1, &icons::CHEVRON_LEFT, "The season before")).child(turn("season-on", -1, &icons::CHEVRON_RIGHT, "The season after"))
}

// ---- races and cards -----------------------------------------------------------------------------------------------------

/// The rounds in order, the next one ringed, and beside them the table or who won the season before.
fn rounds_view(s: &State, p: Page, info: &SportInfo, x: &Season) -> El {
    let g = &s.live;
    let before = g.season(&info.key, g.season_back + 1).filter(|b| x.tables.is_empty() && !b.champions.is_empty() && !hidden(s));
    let over = !x.champions.is_empty();
    let table = !x.tables.is_empty() && !(over && hidden(s));
    let side_w = if table || before.is_some() { if p.width >= 1000.0 { 300.0 } else { 230.0 } } else { 0.0 };
    let beside = side_w > 0.0 && p.width >= 760.0;
    let w = if beside { p.width - side_w - 28.0 } else { p.width };
    let across = ((w + 8.0) / 190.0).floor().clamp(2.0, 6.0) as usize;
    let each = ((w - 8.0 * (across - 1) as f32) / across as f32).floor();
    let next = x.rounds.iter().position(|r| !r.over);
    let pictured = !p.phone() && x.rounds.iter().any(|r| r.pictured());
    let mut grid = col().w(w).gap(8.0);
    for (l, line) in x.rounds.chunks(across).enumerate() {
        let key = |n: usize| format!("round-{}", l * across + n);
        remote_line(s, format!("rounds-{l}"), (0..line.len()).map(|n| (key(n), (n as f32 + 0.5) * (each + 8.0))).collect(), None);
        grid = grid.child(row().gap(8.0).items_stretch().children(line.iter().enumerate().map(|(n, r)| {
            let at = l * across + n;
            let (first, last) = (day_of(r.start), day_of(r.end));
            let is_next = next == Some(at);
            let on = is_next && first <= g.today();
            let won = r.winner.clone().filter(|_| !hidden(s));
            let soon = is_next.then_some(if on { "On now" } else { "Next" });
            if pictured {
                let mut b = photo_card(s, r, col().key(key(n)).w(each).h(140.0).px(13.0).py(11.0).radius(12.0))
                    .child(row().w_full().gap(8.0).child(label(range(first, last), 12.0, 500.0, white(0.8))).children(soon.map(|t| label(t, 12.0, 700.0, Color::WHITE))).child(el().grow(1.0)).children(info.meeting.then(|| label((at + 1).to_string(), 12.0, 500.0, white(0.8)))))
                    .child(card_foot(s, r, 15.0, 54.0, won));
                b = if is_next { b.border(1.5, c(PAPER)) } else if can_go(s, first) { b.border(1.5, white(0.0)).hover_border(white(0.45)) } else { b };
                return goes(s, b, &info.key, last);
            }
            let sub = won.or_else(|| r.note.clone()).or_else(|| soon.map(str::to_string));
            let mut b = col().key(key(n)).w(each).min_h(58.0).px(13.0).py(11.0).gap(4.0).radius(12.0).fill(c(if r.over { 0x141414 } else { 0x1C1C1C }))
                .child(row().w_full().child(label(range(first, last), 12.0, 400.0, c(DIM)).grow(1.0)).children(info.meeting.then(|| label((at + 1).to_string(), 12.0, 400.0, c(DIM)))))
                .child(label(r.title.clone(), 14.5, 650.0, c(INK)).truncate()).children(sub.map(|t| label(t, 12.5, 500.0, c(if r.over { 0xD9D5D0 } else { INK })).truncate()));
            if can_go(s, first) { b = b.hover_fill(c(0x282828)).press_fill(c(0x303030)); }
            b = if is_next { b.border(1.5, c(PAPER)) } else { b };
            goes(s, b, &info.key, last)
        })));
    }
    let mut side = col().w(if beside { side_w } else { p.width }).gap(18.0);
    if table { side = side.child(points(s, &x.tables, if beside { side_w } else { p.width })); }
    if let Some(b) = before { side = side.child(col().gap(10.0).child(label(format!("{} champions", b.label), 15.0, 700.0, c(INK))).child(champions(s, if beside { side_w } else { p.width }, b))); }
    if side_w == 0.0 { return grid; }
    if beside { row().w(p.width).gap(28.0).items_start().child(grid).child(side) }
    // Under one another, last season's champions come before this one's races, and a table after them.
    else if table { col().gap(20.0).child(grid).child(side) } else { col().gap(20.0).child(side).child(grid) }
}

/// A round's card: its photograph across it, where there is one.
fn photo_card(s: &State, r: &Round, b: El) -> El {
    let b = b.clip_rounded(12.0);
    if r.photo.is_some() { photo_behind(s, b, r.photo.as_deref()) } else { b.fill(c(if r.over { 0x141414 } else { 0x1C1C1C })) }
}

/// The rest of a card, at its foot: who fights or the circuit's shape, its name, and who won or where it is.
fn card_foot(s: &State, r: &Round, size: f32, art_h: f32, won: Option<String>) -> El {
    let sub = match won {
        Some(t) => Some(row().gap(5.0).items_center().child(icon(&icons::CUP, 13.0).color(c(GOLD))).child(label(t, 12.5, 600.0, c(INK)).truncate().shrink())),
        None => r.note.clone().or_else(|| r.venue.clone()).map(|t| row().child(label(t, 12.0, 400.0, white(0.72)).truncate().shrink())),
    };
    let words = col().grow(1.0).shrink().gap(3.0).child(label(r.title.clone(), size, 700.0, c(INK)).truncate()).children(sub);
    // The picture is over the names, which need the width.
    let art = r.faces.iter().map(|f| face(s, f, art_h)).chain(circuit(s, r, art_h));
    col().w_full().grow(1.0).child(el().grow(1.0)).child(row().w_full().justify_end().children(art)).child(words.grow(0.0).w_full())
}

/// A circuit's shape in white, drawn or as its series' own picture.
fn circuit(s: &State, r: &Round, size: f32) -> Option<El> {
    if let Some([large, small]) = &r.shape { return Some(icon(if size < 36.0 { small } else { large }, size).color(Color::WHITE)); }
    // The picture has a wide margin round the shape.
    let whole = (size * 1.5).round();
    let url = fitted(net::image(r.map.as_deref()?, "w300"), whole);
    let out = (whole - size) / 2.0;
    let b = el().size(size, size).clip_rounded(0.0);
    Some(match s.images.get(&s.handle, &url) { Some(img) => b.child(el().absolute(-out, -out).size(whole, whole).pixels_fit(img.pixels(), SurfaceFit::Fit)), None => b })
}

fn face(s: &State, src: &str, h: f32) -> El {
    let b = el().size((h * 1.36).round(), h);
    match s.images.get(&s.handle, &net::image(src, "w300")) { Some(img) => b.pixels_fit(img.pixels(), SurfaceFit::Fit), None => b }
}

/// The drivers' table or the teams', the first ten.
fn points(s: &State, all: &[Table], w: f32) -> El {
    let on = s.live.season_table.min(all.len() - 1);
    let names = all.iter().enumerate().map(|(n, t)| {
        lit(el().key(format!("season-table-{n}")).h(30.0).px(10.0).radius(15.0).center().cursor(Cursor::Pointer).fill(white(if n == on { 0.18 } else { 0.0 })).hover_fill(white(0.22)).press_fill(white(0.3)).child(lit_ink(label(t.name.clone(), 13.5, 600.0, c(if n == on { INK } else { DIM })))), n == on)
            .stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.season_table = n; tx.instant(); })
    });
    remote_row(s, "season-tables".into(), (0..all.len()).map(|n| format!("season-table-{n}")).collect(), None, None);
    col().w(w).child(row().gap(4.0).pb(8.0).children(names)).children(all[on].teams.iter().take(10).enumerate().map(|(n, (who, values))| {
        row().w(w).h(36.0).gap(12.0).items_center().child(el().pin(Some(0.0), Some(0.0), Some(0.0), None).h(1.0).fill(white(0.1)))
            .child(label((n + 1).to_string(), 13.0, 400.0, c(DIM)).w(18.0)).child(label(who.name.clone(), 14.0, 600.0, c(INK)).truncate().grow(1.0).shrink()).child(label(values.last().cloned().unwrap_or_default(), 14.0, 600.0, c(INK)))
    }))
}

fn champions(s: &State, w: f32, x: &Season) -> El {
    col().w(w).gap(10.0).children(x.champions.iter().map(|who| {
        row().w(w).px(16.0).py(14.0).gap(14.0).radius(12.0).items_center().fill(c(0x1C1C1C)).children(who.logo.is_some().then(|| image(s, who.logo.as_deref(), 48.0, 48.0)))
            .child(col().grow(1.0).shrink().gap(3.0).child(label(who.name.clone(), 17.0, 700.0, c(INK)).wrap()).children(who.note.clone().map(|t| label(t, 13.0, 400.0, c(DIM)).wrap()))).child(icon(&icons::CUP, 26.0).color(c(GOLD)))
    }))
}

// ---- leagues -------------------------------------------------------------------------------------------------------------

/// How far through its season a league is.
fn parts_bar(s: &State, p: Page, x: &Season) -> El {
    let now = s.live.now;
    let days = |a: &Part| ((a.end - a.start) as f32 / DAY as f32).max(1.0);
    let total: f32 = x.parts.iter().map(days).sum();
    let room = p.width - 3.0 * (x.parts.len() - 1) as f32;
    row().w(p.width).gap(3.0).items_start().children(x.parts.iter().map(|a| {
        let w = room * days(a) / total;
        let done = ((now - a.start) as f32 / (a.end - a.start) as f32).clamp(0.0, 1.0);
        // A few days' part has no room for its name.
        let named = w >= 78.0;
        col().w(w).gap(7.0).child(el().w(w).h(8.0).radius(4.0).clip_rounded(4.0).fill(white(0.18)).child(el().w(w * done).h(8.0).fill(c(PAPER))))
            .children(named.then(|| label(a.name.clone(), 13.0, 650.0, c(INK)).truncate())).children(named.then(|| label(range(day_of(a.start), day_of(a.end) - 1), 12.0, 400.0, c(DIM)).truncate()))
    }))
}

/// Two sides and how many games each won.
fn series_card(s: &State, sport: &str, x: &Series, key: String, w: f32) -> El {
    let b = col().key(key).w(w).px(10.0).py(8.0).gap(5.0).radius(10.0).fill(c(0x1C1C1C)).hover_fill(c(0x282828)).press_fill(c(0x303030))
        .child(label(x.round.clone(), 11.0, 500.0, c(DIM)).truncate())
        .children(x.sides.iter().enumerate().map(|(i, side)| {
            let out = x.won.is_some_and(|won| won != i);
            row().w_full().h(20.0).gap(7.0).items_center().child(crest(s, side, 20.0, 20.0).opacity(if out { 0.5 } else { 1.0 }))
                .child(label(side.short.clone(), 13.0, if out { 500.0 } else { 700.0 }, c(if out { DIM } else { INK })).truncate().grow(1.0).shrink()).child(label(side.score.clone().unwrap_or_default(), 13.0, if out { 500.0 } else { 700.0 }, c(if out { DIM } else { INK })))
        }));
    goes(s, b, sport, day_of(x.end))
}

/// The playoffs, each round's winners meeting in the one to its right. A phone has a round at a time, the final first.
fn bracket(s: &State, p: Page, sport: &str, x: &Season) -> El {
    if p.phone() {
        let all: Vec<Series> = x.bracket.iter().rev().flatten().flatten().cloned().collect();
        return series_list(s, p, sport, &all);
    }
    const CARD: f32 = 84.0;
    const GAP: f32 = 12.0;
    let (rounds, most) = (x.bracket.len(), x.bracket[0].len());
    let fit = |n: usize| ((p.width - GAP * (n - 1) as f32) / n as f32).floor().min(280.0);
    // With room for it, half the draw comes in from each side to the final in the middle; else it all runs to the right.
    let both = rounds > 1 && fit(2 * rounds - 1) >= 130.0;
    // Each column: its round, and which of the round's places it has.
    let columns: Vec<(usize, std::ops::Range<usize>)> = if both {
        let half = |r: usize| x.bracket[r].len() / 2;
        (0..rounds - 1).map(|r| (r, 0..half(r))).chain([(rounds - 1, 0..1)]).chain((0..rounds - 1).rev().map(|r| (r, half(r)..2 * half(r)))).collect()
    } else { (0..rounds).map(|r| (r, 0..x.bracket[r].len())).collect() };
    let lines = if both { most / 2 } else { most };
    let w = fit(columns.len());
    let key = |r: usize, n: usize| format!("series-{r}-{n}");
    for line in 0..lines {
        // Beside a first round's place: those of the other columns that start level with it.
        let stops = columns.iter().enumerate().filter_map(|(at, (r, places))| {
            let each = lines / places.len();
            let n = places.start + line / each;
            (line % each == 0 && x.bracket[*r][n].is_some()).then(|| (key(*r, n), (at as f32 + 0.5) * (w + GAP)))
        }).collect();
        remote_line(s, format!("series-line-{line}"), stops, None);
    }
    row().w(p.width).gap(GAP).items_start().children(columns.iter().map(|(r, places)| {
        let place = CARD * (lines / places.len()) as f32;
        col().w(w).children(places.clone().map(|n| el().w(w).h(place).center().children(x.bracket[*r][n].as_ref().map(|x| series_card(s, sport, x, key(*r, n), w)))))
    }))
}

fn series_list(s: &State, p: Page, sport: &str, all: &[Series]) -> El {
    let across = ((p.width + 8.0) / 230.0).floor().clamp(2.0, 5.0) as usize;
    let each = ((p.width - 8.0 * (across - 1) as f32) / across as f32).floor();
    col().w(p.width).gap(8.0).children(all.chunks(across).enumerate().map(|(l, line)| {
        let key = |n: usize| format!("series-{}", l * across + n);
        remote_line(s, format!("series-line-{l}"), (0..line.len()).map(|n| (key(n), (n as f32 + 0.5) * (each + 8.0))).collect(), None);
        row().gap(8.0).children(line.iter().enumerate().map(|(n, x)| series_card(s, sport, x, key(n), each)))
    }))
}

/// A league's tables, two beside each other where there's room. A remote goes down their lines, to see to the end.
fn tables(s: &State, p: Page, all: &[Table]) -> El {
    let across = if p.width >= 760.0 && all.len() > 1 { 2 } else { 1 };
    let w = ((p.width - 36.0 * (across - 1) as f32) / across as f32).floor();
    let col_w = if w < 400.0 { 38.0 } else { 52.0 };
    col().w(p.width).gap(24.0).children(all.chunks(across).enumerate().map(|(l, pair)| {
        for n in 0..pair.iter().map(|t| t.teams.len()).max().unwrap_or(0) {
            let stops = pair.iter().enumerate().filter(|(_, t)| n < t.teams.len()).map(|(i, _)| (format!("stand-{}-{n}", l * across + i), (i as f32 + 0.5) * (w + 36.0))).collect();
            remote_line(s, format!("stand-line-{l}-{n}"), stops, None);
        }
        row().gap(36.0).items_start().children(pair.iter().enumerate().map(|(i, t)| {
            let columns = |b: El, values: &[String], size: f32, ink: Color| b.children(values.iter().map(|v| row().w(col_w).justify_end().child(label(v.clone(), size, 500.0, ink))));
            col().w(w).child(columns(row().w(w).h(30.0).px(8.0).gap(10.0).items_center().child(label(t.name.clone(), 15.0, 700.0, c(INK)).truncate().grow(1.0).shrink()), &t.columns, 12.0, c(DIM)))
                .children(t.teams.iter().enumerate().map(|(n, (who, values))| {
                    let mine = s.live.sport.teams.contains(&who.id);
                    let r = row().key(format!("stand-{}-{n}", l * across + i)).w(w).h(32.0).px(8.0).gap(10.0).radius(6.0).items_center().fill(white(if mine { 0.12 } else { 0.0 }))
                        .child(label((n + 1).to_string(), 13.0, 400.0, c(DIM)).w(20.0)).child(crest(s, who, 20.0, 20.0)).child(label(who.short.clone(), 14.0, 600.0, c(INK)).truncate().grow(1.0).shrink());
                    let r = columns(r, values, 13.5, white(0.85));
                    if on_tv() { r.stop().focus_ring(2.0, 0.0, Color::WHITE) } else { r }
                }))
        }))
    }))
}

// ---- every sport ---------------------------------------------------------------------------------------------------------

/// Twelve months of every followed sport: each a line, with its races or its season across it. A phone has them as a list.
fn year_page(s: &State, p: Page, page: El) -> El {
    let g = &s.live;
    let first = month_first(g.today(), -12 * g.season_back);
    let last = month_first(first, 12);
    let name = match g.season_back { 0 => "The year ahead".to_string(), 1 => "The year before".into(), n => format!("{n} years before") };
    let page = page.child(head(s, p, &name, Some(format!("{} to {}", month_name(first).0, month_name(last - 1).0))));
    if g.season_sports().next().is_none() { return page.child(blank(p, "None of the sports you follow has a season to lay out. Month has their games.")); }
    let all = g.entries(first, last);
    if all.is_empty() {
        let loading = g.seasons_shown().iter().any(|k| g.seasons.get(k).is_none_or(|x| x.0 == 0.0));
        return page.child(blank(p, if loading { "Loading the seasons…" } else { "Nothing is out for these months yet." }));
    }
    if p.phone() { return page.child(year_list(s, p, &all)); }
    let soon: Vec<&Entry> = if g.season_back > 0 { vec![] } else { g.season_sports().filter_map(|i| all.iter().find(|e| e.sport == i.key && !e.over)).take(5).collect() };
    let page = page.children((!soon.is_empty()).then(|| {
        let each = ((p.width - 10.0 * 4.0) / 5.0).floor();
        let mut soon = soon;
        soon.sort_by_key(|e| e.from);
        let some_pictured = soon.iter().any(|e| e.round.is_some_and(|r| r.pictured()));
        remote_line(s, "season-soon".into(), soon.iter().enumerate().map(|(n, e)| (format!("soon-{}", e.sport), (n as f32 + 0.5) * (each + 10.0))).collect(), None);
        row().gap(10.0).children(soon.into_iter().map(|e| {
            if let Some(r) = e.round.filter(|r| r.pictured()) {
                let b = photo_card(s, r, col().key(format!("soon-{}", e.sport)).w(each).h(124.0).px(14.0).py(12.0).radius(12.0)).border(1.5, white(0.0)).hover_border(white(0.45))
                    .child(row().gap(8.0).items_center().child(image(s, g.sport_info(e.sport).and_then(|i| i.logo.as_deref()), 26.0, 16.0)).child(label(range(e.from, e.to), 12.5, 500.0, white(0.8)).truncate())).child(card_foot(s, r, 15.0, 46.0, None));
                return goes(s, b, e.sport, e.to);
            }
            let b = col().key(format!("soon-{}", e.sport)).w(each).min_h(if some_pictured { 124.0 } else { 0.0 }).justify_between().px(14.0).py(12.0).gap(5.0).radius(12.0).fill(c(0x1C1C1C)).hover_fill(c(0x282828)).press_fill(c(0x303030))
                .child(row().gap(8.0).items_center().child(image(s, g.sport_info(e.sport).and_then(|i| i.logo.as_deref()), 26.0, 16.0)).child(label(range(e.from, e.to), 12.5, 400.0, c(DIM)).truncate())).child(label(e.title.clone(), 14.5, 650.0, c(INK)).truncate());
            goes(s, b, e.sport, e.to)
        }))
    }));
    let lead = 100.0;
    let w = p.width - lead;
    let x_of = |day: i64| ((day - first) as f32 / (last - first) as f32 * w).clamp(0.0, w);
    let rule = || el().w_full().h(1.0).fill(white(0.12));
    let months = (0..12).map(|n| month_first(first, n)).map(|m| el().absolute(lead + x_of(m), 7.0).child(label(&month_name(m).0[..3], 13.0, 600.0, c(if m == month_first(g.today(), 0) { INK } else { DIM }))));
    let mut lanes = col().w(p.width).child(el().w(p.width).h(31.0).children(months)).child(rule());
    let mut high = 32.0;
    let mut over = None;
    for info in g.season_sports() {
        let key = info.key.clone();
        remote_row(s, format!("lane-{key}"), vec![format!("lane-{key}")], None, None);
        // A season of rounds that's over has its champion on a line of its own, under them.
        let crowned = !hidden(s) && [g.season_back, g.season_back - 1].iter().any(|b| g.season(&key, *b).is_some_and(|x| !x.rounds.is_empty() && !x.champions.is_empty() && x.rounds.iter().any(|r| (first..last).contains(&day_of(r.end)))));
        let lane_h = if crowned { 78.0 } else { 58.0 };
        let mut lane = el().w(w).h(lane_h);
        for back in [g.season_back, g.season_back - 1] {
            let Some(x) = g.season(&info.key, back) else { continue };
            for a in x.parts.iter().filter(|a| day_of(a.end) > first && day_of(a.start) < last) {
                let (from, to) = (x_of(day_of(a.start)), x_of(day_of(a.end)));
                let (over, big) = (a.end < g.now, a.name == "Playoffs");
                let (fill, ink) = if over { (white(0.09), c(DIM)) } else if big { (c(PAPER), Color::BLACK) } else { (white(0.2), c(INK)) };
                lane = lane.child(row().absolute(from, 17.0).w((to - from - 2.0).max(3.0)).h(22.0).px(if to - from > 60.0 { 8.0 } else { 0.0 }).radius(6.0).clip_rounded(6.0).items_center().fill(fill).children((to - from > 60.0).then(|| label(a.name.clone(), 11.5, 600.0, ink).truncate())));
            }
            let here: Vec<(usize, &Round, f32)> = x.rounds.iter().enumerate().filter(|(_, r)| (first..last).contains(&day_of(r.end))).map(|(n, r)| (n, r, x_of(day_of(r.end)))).collect();
            let near = |i: usize| [i.checked_sub(1), Some(i + 1)].into_iter().flatten().filter_map(|j| here.get(j)).map(|o| (o.2 - here[i].2).abs()).fold(f32::MAX, f32::min);
            // One size along a line: what fits a week apart. Two closer than that are dots.
            let size = (0..here.len()).map(near).filter(|d| *d >= CLOSE).fold(24.0, f32::min);
            for (i, (n, r, at)) in here.iter().enumerate() {
                let me = (key.clone(), back, *n);
                if g.over.as_ref() == Some(&me) { over = Some((*r, info, lead + at, high, lane_h)); }
                lane = lane.child(marker(s, &key, r, me, (near(i) >= CLOSE).then_some(size), x.rounds[..*n].iter().all(|r| r.over)).absolute((at - 15.0).min(w - 28.0), 5.0));
            }
            // Under the rounds, or beside the playoffs: who won.
            let won = x.champions.first().filter(|_| !hidden(s)).map(|w| w.name.clone());
            let at = if x.rounds.is_empty() { x.parts.last().filter(|a| won.is_some() && (first..=last).contains(&day_of(a.end))).map(|a| (x_of(day_of(a.end)) + 8.0, 20.0)) } else { here.first().map(|r| (r.2 - 4.0, 54.0)) };
            if let (Some((x, y)), Some(t)) = (at, won) {
                // The far end's words would run off it.
                lane = lane.child(row().absolute(x.min(w - 160.0), y).gap(5.0).items_center().child(icon(&icons::CUP, 14.0).color(c(GOLD))).child(label(t, 12.0, 600.0, c(0xD9D5D0))));
            }
        }
        let b = row().key(format!("lane-{key}")).w(p.width).items_center().radius(8.0).cursor(Cursor::Pointer).hover_fill(white(0.05)).press_fill(white(0.1)).label(format!("{}, its season", info.label))
            .child(el().w(lead).h(58.0).center().child(if info.logo.is_some() { image(s, info.logo.as_deref(), 40.0, 30.0) } else { label(info.label.clone(), 12.5, 600.0, c(INK)).truncate() })).child(lane);
        let b = if on_tv() { b.focus_ring(2.0, 0.0, Color::WHITE) } else { b };
        lanes = lanes.child(b.stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.only = Some(key.clone()); land(tx, "season-back".into()); tx.scroll_to_y("page", 0.0); tx.instant(); })).child(rule());
        high += lane_h + 1.0;
    }
    if g.season_back == 0 {
        let x = lead + x_of(g.today());
        lanes = lanes.child(el().absolute(x, 32.0).size(1.5, high - 32.0).fill(c(0xD0393F)).inert()).child(row().h(30.0).items_center().pl((x - 26.0).max(0.0)).child(el().h(22.0).px(9.0).radius(11.0).center().fill(c(0xD0393F)).child(label("Today", 11.5, 700.0, Color::WHITE))));
    }
    page.child(lanes.children(over.map(|(r, info, x, y, h)| peek(s, r, info, p.width, x, y, h))))
}

/// Rounds nearer each other than this on their line have no room for more than a dot.
const CLOSE: f32 = 16.0;

/// A round on its sport's line: its circuit or its card's number, or a dot where it has neither or no room (`size`), over
/// its day.
fn marker(s: &State, sport: &str, r: &Round, me: (String, i64, usize), size: Option<f32>, next: bool) -> El {
    let number = r.title.rsplit(' ').next().filter(|n| r.pictured() && n.len() > 1 && n.chars().all(|c| c.is_ascii_digit()));
    let next = next && !r.over;
    let face = size.and_then(|size| if let Some(n) = number { Some(label(n.to_string(), if size < 22.0 { 10.0 } else { 12.5 }, 700.0, c(INK))) } else { circuit(s, r, size) });
    let face = el().size(24.0, 26.0).center().child(face.unwrap_or_else(|| dot(INK, 8.0))).opacity(if r.over { 0.5 } else { 1.0 });
    let day = size.is_some().then(|| label(date_number(day_of(r.end)).to_string(), 11.0, if next { 700.0 } else { 500.0 }, c(if next { INK } else { DIM })));
    let mut b = col().key(format!("round-at-{}-{}-{}", me.0, me.1, me.2)).w(30.0).h(48.0).pt(3.0).gap(2.0).items_center().radius(8.0).child(face).children(day);
    if on_tv() { return b; }
    b = b.hover_fill(white(0.14)).press_fill(white(0.22)).on_hover_change(move |s: &mut State, on: bool, _: &mut Tx| {
        // The next one's "on" may come before this one's "off".
        if on { s.live.over = Some(me.clone()); } else if s.live.over.as_ref() == Some(&me) { s.live.over = None; }
    });
    goes(s, b, sport, day_of(r.end))
}

/// What a round is, by its place on the line while the pointer is over it.
fn peek(s: &State, r: &Round, info: &SportInfo, width: f32, x: f32, y: f32, lane_h: f32) -> El {
    const W: f32 = 270.0;
    let h = if r.pictured() { 168.0 } else { 84.0 };
    // Over its line, or under one with no room above it.
    let top = if y > h + 4.0 { y - h - 4.0 } else { y + lane_h + 4.0 };
    let won = r.winner.clone().filter(|_| !hidden(s));
    photo_card(s, r, col().absolute((x - W / 2.0).clamp(0.0, (width - W).max(0.0)), top).w(W).h(h).px(14.0).py(12.0).radius(12.0)).border(1.0, white(0.22)).inert()
        .child(row().gap(8.0).items_center().child(image(s, info.logo.as_deref(), 26.0, 16.0)).child(label(range(day_of(r.start), day_of(r.end)), 12.5, 500.0, white(0.85)))).child(card_foot(s, r, 17.0, 72.0, won))
}

/// The year as a phone has it: what's on, by month. A year gone by is read from its end.
fn year_list(s: &State, p: Page, all: &[Entry]) -> El {
    let g = &s.live;
    let past = g.season_back > 0;
    let mut list: Vec<&Entry> = all.iter().filter(|e| past || !e.over).collect();
    if past { list.reverse(); }
    let mut out = col().w(p.width);
    let mut month = 0;
    for e in list {
        let m = month_first(e.to, 0);
        if m != month { month = m; out = out.child(label(month_name(m).0, 16.0, 700.0, c(INK)).pt(16.0).pb(6.0)); }
        let b = row().key(format!("year-{}-{}", e.sport, e.from)).w(p.width).h(46.0).gap(12.0).items_center().press_fill(white(0.1)).child(el().pin(Some(0.0), Some(0.0), Some(0.0), None).h(1.0).fill(white(0.1)))
            .child(label(date_short(e.to), 13.0, 400.0, c(DIM)).w(52.0)).child(image(s, g.sport_info(e.sport).and_then(|i| i.logo.as_deref()), 26.0, 20.0)).child(label(e.title.clone(), 14.5, 600.0, c(INK)).truncate().shrink());
        out = out.child(goes(s, b, e.sport, e.to));
    }
    out
}

impl State {
    /// Asks for the seasons the page shows that aren't held, or not lately.
    pub(super) fn load_seasons(&mut self) {
        let clock = self.clock;
        for key in self.live.seasons_shown() {
            // 0: asked for, and not here yet.
            if self.live.seasons.get(&key).is_some_and(|(at, x)| *at == 0.0 || *at == f64::MAX || clock - at < if x.is_some() { 1800.0 } else { 20.0 }) { continue; }
            self.live.seasons.entry(key.clone()).or_default().0 = 0.0;
            net::get(&self.handle, &format!("/api/live/season?sport={}&back={}", key.0, key.1), move |s, r: Result<SeasonFeed, String>, tx| {
                let was = s.live.seasons.remove(&key).and_then(|x| x.1);
                // One with something missing is asked for again in a minute.
                let at = s.clock.max(0.001) - if r.as_ref().is_ok_and(|x| x.partial) { 1740.0 } else { 0.0 };
                s.live.seasons.insert(key, (at, r.ok().map(SeasonFeed::read).or(was)));
                tx.instant();
            });
        }
    }
}
