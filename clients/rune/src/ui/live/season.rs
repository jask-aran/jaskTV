//! The Sport tab's Season: one sport's year (its rounds and who won them, or its parts, playoffs and tables), and every
//! followed sport's side by side. It's the leagues' own news, the same whatever the playlist has; a round or a series
//! pressed goes to its days, where the ways to watch it are.
use super::sport::{phone_spans, remote_line, remote_row, WEEKS};
use super::*;
use crate::{t, tf};

/// Seasons back from the one on now or next.
const BACK: std::ops::RangeInclusive<i64> = 0..=5;
/// In `Guide::more` when results were asked for while scores are hidden.
const SHOWN: &str = "season-results";
const GOLD: u32 = 0xF0B429;
/// The widest one sport's season is laid out.
const WIDEST: f32 = 1560.0;

/// Something to do with one sport's calendar.
/// `at`: the season it's in, and which of its rounds it is, where it's one.
struct Entry<'a> { sport: &'a str, title: String, from: i64, to: i64, over: bool, round: Option<&'a Round>, at: (i64, Option<usize>) }

/// A round's page: which one (sport, seasons back, place in its season), and what it was opened from.
#[derive(Clone, Default)]
pub(super) struct Opened { pub at: (String, i64, usize), pub from: Span, pub only: Option<String>, pub key: String, pub y: f32 }

impl Guide {
    /// Whether what a sport's season has next is still being asked for.
    pub(super) fn season_unread(&self, sport: &str) -> bool { self.sport_info(sport).is_some_and(|i| i.season) && self.season(sport, 0).is_none() }
    /// The next of a sport's rounds, where its season is one of rounds and has been read.
    pub(super) fn next_round(&self, sport: &str) -> Option<(usize, &Round)> { self.season(sport, 0)?.rounds.iter().enumerate().find(|r| !r.1.over) }
    fn season(&self, sport: &str, back: i64) -> Option<&Season> { self.seasons.get(&(sport.to_string(), back))?.1.as_ref() }
    fn season_sports(&self) -> impl Iterator<Item = &SportInfo> { self.sport.followed.iter().filter_map(move |k| self.sport_info(k)).filter(|i| i.season) }
    /// The seasons the page shows: a sport's and the one before, which the way back opens on; or for a year, the two in it.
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
                out.extend(x.rounds.iter().enumerate().map(|(n, r)| Entry { at: (back, Some(n)), sport: &info.key, title: r.title.clone(), from: day_of(r.start), to: day_of(r.end), over: r.over, round: Some(r) }));
                // A league's first games are its season's start; the rest of its parts go by their names.
                out.extend(x.parts.iter().enumerate().map(|(n, p)| Entry { at: (back, None), sport: &info.key, title: match p.name.as_str() { "Playoffs" => tf!("live.playoffsStart", "sport" => &info.label), "Play-In" => tf!("live.playInStart", "sport" => &info.label), _ if n == 0 => tf!("live.seasonStart", "sport" => &info.label), stage => tf!("live.sportStage", "sport" => &info.label, "stage" => stage) }, from: day_of(p.start), to: day_of(p.start), over: p.start < self.now, round: None }));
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
    (s.live.chosen, s.live.over, s.live.round) = (None, None, None);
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

/// A press that opens a round's page, or a league's season where it's one of its stages.
fn opens(e: El, sport: &str, (back, n): (i64, Option<usize>), key: String) -> El {
    let sport = sport.to_string();
    e.cursor(Cursor::Pointer).stop().on_press(move |s: &mut State, tx: &mut Tx| match n {
        Some(n) => open_round(s, (sport.clone(), back, n), key.clone(), tx),
        None => {
            (s.live.only, s.live.season_back, s.live.span) = (Some(sport.clone()), back.max(0), Span::Season);
            land(tx, "season-back".into());
            tx.scroll_to_y("page", 0.0);
            tx.instant();
        }
    })
}

/// One of the year's: a round's page, the days a league's part starts on, or its season where those are too far off.
fn entry(s: &State, b: El, e: &Entry, key: String) -> El {
    if e.at.1.is_none() && can_go(s, e.to) { goes(s, b, e.sport, e.to) } else { opens(b, e.sport, e.at, key) }
}

fn open_round(s: &mut State, at: (String, i64, usize), key: String, tx: &mut Tx) {
    // This week's is where the ways to watch it are.
    let today = s.live.today();
    let days = s.live.season(&at.0, at.1).and_then(|x| x.rounds.get(at.2)).map(|r| (day_of(r.start), day_of(r.end)));
    if let Some((first, last)) = days.filter(|d| d.0 < today + 7 && d.1 >= today && s.live.busy(&at.0)) { return go_to(s, &at.0, first.max(today).min(last), tx); }
    let g = &mut s.live;
    let (from, only, key, y) = match &g.round { Some(o) => (o.from, o.only.clone(), o.key.clone(), o.y), None => (g.span, g.only.clone(), key, g.page_y) };
    g.over = None;
    g.round = Some(Opened { at, from, only, key, y });
    s.load_round();
    land(tx, "live-back".into());
    tx.scroll_to_instant("page", 0.0, 0.0);
    tx.instant();
}

/// Results are kept back while scores are hidden, until they're asked for.
fn hidden(s: &State) -> bool { s.prefs.hide_scores && !s.live.more.contains(SHOWN) }

fn range(from: i64, to: i64) -> String {
    if from == to { return date_short(from); }
    let (a, b) = (date_short(from), date_short(to));
    let month = |x: &str| x.split(' ').nth(1).map(str::to_string);
    if month(&a) == month(&b) { tf!("live.dateRangeSameMonth", "day" => date_number(from), "to" => b) } else { tf!("live.dateSpan", "from" => a, "to" => b) }
}

pub(super) fn season_page(s: &State, p: Page) -> El {
    let g = &s.live;
    let page = col().w(p.width).gap(if p.phone() { 14.0 } else { 18.0 }).children(p.phone().then(|| phone_spans(s, p)));
    let Some(key) = &g.only else { return year_page(s, p, page) };
    // Across a big screen a table's names and numbers would be too far apart to read as one line.
    let p = p.within(WIDEST);
    let Some(info) = g.sport_info(key) else { return page };
    if !info.season { return page.child(blank(p, &tf!("live.noSeason", "sport" => &info.label))); }
    let Some(x) = g.season(key, g.season_back) else {
        let failed = g.seasons.get(&(key.clone(), g.season_back)).is_some_and(|x| x.0 > 0.0);
        return page.child(head(s, p, &info.label, None)).child(blank(p, if failed { t!("Couldn’t load the season. Retrying…") } else { t!("Loading the season…") }));
    };
    let sub = match (x.rounds.first(), x.rounds.last()) {
        (Some(a), Some(b)) => Some(format!("{}, {}", plural(x.rounds.len(), if info.meeting { Count::Race } else { Count::Event }), range(day_of(a.start), day_of(b.end)))),
        _ => None,
    };
    // Beside "Today" there's no room for its days.
    let sub = if p.phone() && g.season_back != 0 { sub.and_then(|t| t.split_once(',').map(|t| t.0.to_string())) } else { sub };
    let mut page = page.child(if p.phone() { head(s, p, &info.label, Some([Some(x.label.clone()), sub].into_iter().flatten().collect::<Vec<_>>().join(", "))) } else { head(s, p, &format!("{} {}", info.label, x.label), sub) });
    if hidden(s) && (!x.champions.is_empty() || !x.bracket.is_empty() || x.rounds.iter().any(|r| r.winner.is_some())) {
        remote_row(s, SHOWN.into(), vec![SHOWN.into()], None, None);
        page = page.child(row().child(pick(SHOWN.into(), t!("Show results"), false).stop().on_press(|s: &mut State, tx: &mut Tx| { s.live.more.insert(SHOWN.into()); land(tx, "season-back".into()); tx.instant(); })));
    }
    let track = if p.phone() { None } else { track(s, p, info, x) };
    if !x.rounds.is_empty() {
        // One yet to begin has no table: what's shown is only ever this season's.
        let table = (!x.tables.is_empty() && !(hidden(s) && !x.champions.is_empty())).then(|| championship(s, p, x, if x.champions.is_empty() { t!("Standings") } else { t!("Final standings") }));
        let rounds = rounds_view(s, p, info, x);
        page = page.children(track);
        if !p.phone() { return page.children(table).child(rounds); }
        // A phone opens with the next one.
        let next = x.rounds.iter().enumerate().find(|r| !r.1.over).map(|(n, r)| next_round(s, p, info, r, (g.season_back, n)));
        let rounds = col().gap(12.0).child(label(if info.meeting { t!("Races") } else { t!("Events") }, 18.0, 700.0, c(INK))).child(rounds);
        return page.children(next).children(table).child(rounds);
    }
    page = page.children(track.or_else(|| (x.parts.len() > 1).then(|| parts_bar(s, p, x))));
    if !hidden(s) {
        page = page.children((!x.champions.is_empty()).then(|| champion(s, if p.wide() { p.width } else { p.width.min(620.0) }, x)));
        if !x.bracket.is_empty() { page = page.child(bracket(s, p, key, x)); } else if !x.series.is_empty() { page = page.child(series_list(s, p, key, &x.series)); }
    }
    // A season that's over gives itself away in its table.
    if hidden(s) && !x.champions.is_empty() { return page; }
    // One that's over is told by who stood out; one being played, by its table. A remote goes in the order they're made.
    let shown = |of: El, p: Page| of.children((!x.tables.is_empty()).then(|| tables(s, p, &x.tables)));
    let told = |of: El, p: Page| of.children(x.boards.iter().any(|b| !b.rows.is_empty()).then(|| boards(s, p, &x.boards)));
    // One table alone needs no more than half a big screen: its leaders go beside it.
    if x.tables.len() == 1 && p.beside() && p.width >= 1000.0 && !x.boards.is_empty() {
        let (left, right) = (p.within((p.width * 0.58).floor()), p.within((p.width * 0.42).floor() - 36.0));
        return page.child(row().w(p.width).gap(36.0).items_start().child(shown(col().w(left.width), left)).child(told(col().w(right.width), right)));
    }
    if x.champions.is_empty() { told(shown(page, p), p) } else { shown(told(page, p), p) }
}

/// What's shown, and the way to the season before and after.
fn head(s: &State, p: Page, title: &str, sub: Option<String>) -> El {
    let size = if p.phone() { 44.0 } else { 38.0 };
    let turn = |key: &'static str, by: i64, face: &'static rune::Icon, name: &'static str| {
        let can = BACK.contains(&(s.live.season_back + by));
        el().key(key).role("button").size(size, size).radius(size / 2.0).center().fill(white(0.1)).hover_fill(white(0.18)).press_fill(white(0.26)).opacity(if can { 1.0 } else { 0.35 }).cursor(Cursor::Pointer).label(name).child(icon(face, 17.0).color(Color::WHITE))
            .stop().on_choose(move |s: &mut State, tx: &mut Tx| if can { s.live.season_back += by; tx.instant(); })
    };
    remote_row(s, "season-turn".into(), (s.live.season_back != 0).then(|| "to-today".into()).into_iter().chain(["season-back".into(), "season-on".into()]).collect(), Some("season-back".into()), None);
    let words = label(title.to_string(), if p.phone() { 20.0 } else { 24.0 }, 700.0, c(INK)).wrap().min_w(0.0);
    let sub = sub.map(|t| label(t, 13.5, 400.0, c(DIM)).wrap().min_w(0.0));
    let words = if p.phone() { col().grow(1.0).shrink().gap(3.0).child(words).children(sub) } else { row().grow(1.0).shrink().gap(12.0).items_end().child(words.shrink()).children(sub.map(|t| t.pb(3.0).shrink())) };
    row().w(p.width).gap(8.0).items_center().child(words).children(to_today(s, size)).child(turn("season-back", 1, &icons::CHEVRON_LEFT, t!("The season before"))).child(turn("season-on", -1, &icons::CHEVRON_RIGHT, t!("The season after")))
}

// ---- races and cards -----------------------------------------------------------------------------------------------------

/// One round, whenever it is: a race's sessions, or how it finished and who won it before; a card's fights.
pub(super) fn round_page(s: &State, p: Page, o: &Opened) -> El {
    let g = &s.live;
    let (sport, back, n) = &o.at;
    let page = scroll_page(p, if p.phone() { 14.0 } else { 18.0 });
    let turn = |key: &'static str, to: Option<usize>, face, name: &'static str| {
        let at = to.map(|to| (sport.clone(), *back, to));
        el().key(key).role("button").size(44.0, 44.0).radius(22.0).center().fill(white(0.1)).hover_fill(white(0.18)).press_fill(white(0.26)).opacity(if at.is_some() { 1.0 } else { 0.35 }).cursor(Cursor::Pointer).label(name).child(icon(face, 17.0).color(Color::WHITE))
            .stop().on_press(move |s: &mut State, tx: &mut Tx| if let Some(at) = at.clone() { open_round(s, at, String::new(), tx); land(tx, key.into()); })
    };
    let (Some(info), Some(x)) = (g.sport_info(sport), g.season(sport, *back)) else { return page.child(row().child(back_button(false))).child(blank(p, t!("Loading…"))) };
    let Some(r) = x.rounds.get(*n) else { return page.child(row().child(back_button(false))).child(blank(p, t!("It isn’t in the calendar any more."))) };
    remote_row(s, "round-top".into(), vec!["live-back".into(), "round-before".into(), "round-after".into()], Some("live-back".into()), None);
    let top = row().w(p.width).gap(12.0).items_center().child(back_button(false)).child(label(format!("{} {}", info.label, x.label), 16.0, 650.0, c(INK)).truncate().grow(1.0).shrink())
        .children(info.meeting.then(|| label(tf!("live.roundOf", "n" => n + 1, "total" => x.rounds.len()), 13.5, 400.0, c(DIM))).filter(|_| !p.phone()))
        .child(turn("round-before", n.checked_sub(1), &icons::CHEVRON_LEFT, t!("The one before"))).child(turn("round-after", (n + 1 < x.rounds.len()).then_some(n + 1), &icons::CHEVRON_RIGHT, t!("The one after")));
    let p = p.within(WIDEST);
    let (first, last) = (day_of(r.start), day_of(r.end));
    let ahead = first - g.today();
    let soon = match ahead { _ if r.over => None, n if n <= 0 => Some(t!("On now").to_string()), 1 => Some(t!("Tomorrow").into()), n => Some(tf!("live.inDays", "n" => n)) };
    let kept = hidden(s);
    let won = r.winner.clone().filter(|_| !kept);
    // A card is one evening, and starts at an hour.
    let when = if info.meeting || r.over { range(first, last) } else { tf!("live.whenLong", "weekday" => weekday(first), "date" => date_long(first), "time" => clock(r.start)) };
    let (h, words, art) = if p.phone() { (220.0, 26.0, 84.0) } else { (270.0, 38.0, 120.0) };
    // Who won it last is in the list under it; where it is isn't. A card's own are its main fight's.
    let mut card = r.clone();
    if info.meeting { card.last_winner = None; }
    if let Some(b) = g.round_details.get(&o.at).and_then(|h| h.1.as_ref()?.bouts.first()).filter(|_| card.faces.is_empty()) { card.faces = b.sides.iter().filter_map(|f| f.photo.clone()).collect(); }
    let h = if card.pictured() { h } else { 140.0 };
    let hero = photo_card(s, &card, 18.0, col().key("round-hero").w(p.width).h(h).px(if p.phone() { 16.0 } else { 24.0 }).py(if p.phone() { 14.0 } else { 20.0 }).radius(18.0))
        .child(row().w_full().gap(10.0).items_center().child(image(s, info.logo.as_deref(), 34.0, 20.0)).children(soon.map(|t| tag(&t, 0xEFECE6, Color::BLACK))).child(label(when, 14.0, 600.0, white(0.92)).truncate()))
        .child(card_foot(s, &card, words, art, won, true));
    let mut page = page.child(top).child(hero);
    // Where last week's and last month's are, with whatever there is to watch of them.
    let week = (r.over && can_go(s, last)).then(|| { let (sport, day) = (sport.clone(), last); pick("round-week".into(), t!("Show that week"), false).stop().on_press(move |s: &mut State, tx: &mut Tx| go_to(s, &sport, day, tx)) });
    let show = (kept && r.over).then(|| pick(SHOWN.into(), t!("Show results"), false).stop().on_press(|s: &mut State, tx: &mut Tx| { s.live.more.insert(SHOWN.into()); land(tx, "live-back".into()); tx.instant(); }));
    if week.is_some() || show.is_some() {
        remote_row(s, "round-ways".into(), show.iter().map(|_| SHOWN.to_string()).chain(week.iter().map(|_| "round-week".to_string())).collect(), None, None);
        page = page.child(row().gap(10.0).children(show).children(week));
    }
    let held = g.round_details.get(&o.at);
    let Some(d) = held.and_then(|h| h.1.as_ref()) else {
        return page.child(blank(p, if held.is_some_and(|h| h.0 > 0.0) { t!("Couldn’t load the rest. Retrying…") } else { t!("Loading…") }).h(120.0));
    };
    let split = p.width >= 900.0;
    let (left, right) = if split { (((p.width - 40.0) * 0.6).floor(), ((p.width - 40.0) * 0.4).floor()) } else { (p.width, p.width) };
    let title = |text: &str| label(text.to_string(), 18.0, 700.0, c(INK));
    let list = |w: f32, name: &'static str, rows: Vec<El>| {
        for n in 0..rows.len() { remote_row(s, format!("{name}-{n}"), vec![format!("{name}-{n}")], None, None); }
        col().w(w).children(rows.into_iter().enumerate().map(|(n, b)| {
            let b = b.key(format!("{name}-{n}")).w(w).px(6.0).gap(12.0).items_center().radius(8.0).child(el().pin(None, Some(0.0), Some(0.0), Some(0.0)).h(1.0).fill(white(0.1)));
            if on_tv() { b.stop() } else { b }
        }))
    };
    let mut main: Vec<El> = Vec::new();
    if !d.bouts.is_empty() {
        main.push(title(t!("Fights")));
        main.push(list(p.width.min(980.0), "bout", d.bouts.iter().map(|b| bout(s, b, p.width.min(980.0) - 12.0, kept)).collect()));
        return page.child(col().w(p.width).gap(8.0).children(main));
    }
    if r.over && !kept && !d.order.is_empty() {
        main.push(title(t!("Result")));
        main.push(list(left, "place", d.order.iter().enumerate().map(|(n, f)| {
            row().h(48.0).child(label((n + 1).to_string(), 13.5, 500.0, c(DIM)).w(22.0))
                .child(col().grow(1.0).shrink().gap(2.0).child(label(f.name.clone(), 14.5, 650.0, c(INK)).truncate()).children(f.team.clone().map(|t| label(t, 12.0, 400.0, c(DIM)).truncate())))
                .children(f.note.clone().map(|t| label(t, 13.0, 400.0, c(0xD9D5D0)))).children(f.points.clone().filter(|t| t != "0").map(|t| label(tf!("live.pointsShort", "points" => t), 13.0, 650.0, c(INK))))
        }).collect()));
    }
    if !r.over && !d.sessions.is_empty() {
        main.push(title(t!("Sessions")));
        main.push(list(left, "session-at", d.sessions.iter().map(|x| {
            let day = day_of(x.start);
            row().h(50.0).child(label(tf!("live.dayDate", "day" => weekday_short(day), "date" => date_short(day)), 13.5, 400.0, c(DIM)).wrap().w(86.0)).child(label(x.name.clone(), 15.0, 650.0, c(INK)).wrap().min_w(0.0).grow(1.0).shrink())
                .child(label(clock(x.start), 14.5, 600.0, c(INK)))
        }).collect()));
    } else if !r.over && !d.partial {
        main.push(label(if info.meeting { t!("The race’s times aren’t out yet.") } else { t!("The fights aren’t out yet.") }, 14.5, 400.0, c(DIM)).wrap());
    }
    let mut side: Vec<El> = Vec::new();
    let facts: Vec<(&str, &String)> = [(t!("Pole position"), &r.pole), (t!("Fastest lap"), &r.fastest)].into_iter().filter_map(|(n, x)| Some((n, x.as_ref()?))).filter(|_| r.over && !kept).collect();
    if !facts.is_empty() {
        side.push(row().w(right).gap(24.0).children(facts.into_iter().map(|(n, who)| col().grow(1.0).flex_basis(0.0).gap(3.0).child(label(n, 12.5, 400.0, c(DIM))).child(label(who.clone(), 15.0, 650.0, c(INK)).wrap()))));
    }
    if !d.winners.is_empty() && !kept {
        side.push(title(t!("Won here before")));
        side.push(list(right, "past", d.winners.iter().map(|w| {
            row().h(44.0).child(label(w.year.clone(), 13.5, 400.0, c(DIM)).w(44.0)).child(label(w.name.clone(), 14.5, 650.0, c(INK)).truncate().grow(1.0).shrink()).children(w.team.clone().map(|t| label(t, 13.0, 400.0, c(DIM)).truncate()))
        }).collect()));
    }
    let column = |w: f32, all: Vec<El>| col().w(w).gap(8.0).children(all);
    if split { page.child(row().w(p.width).gap(40.0).items_start().child(column(left, main)).child(column(right, side))) } else { page.child(column(left, main)).child(column(right, side)) }
}

/// A fight: its two sides towards the middle, where its weight and how it ended are.
fn bout(s: &State, b: &Bout, w: f32, kept: bool) -> El {
    let small = w < 600.0;
    let middle = if small { 100.0 } else { 220.0 };
    let each = ((w - middle - 24.0) / 2.0).floor();
    let side = |n: usize| {
        let Some(f) = b.sides.get(n) else { return el().w(each) };
        let lost = !kept && b.won.is_some_and(|x| x != n);
        let words = col().grow(1.0).shrink().gap(2.0).child(label(f.name.clone(), if small { 13.0 } else { 15.0 }, if lost { 500.0 } else { 700.0 }, c(if lost { DIM } else { INK })).wrap().max_lines(2)).children(f.record.clone().map(|t| label(t, 12.0, 400.0, c(DIM))));
        let words = if n == 1 { words.items_end() } else { words };
        let photo = f.photo.as_deref().filter(|_| !small).map(|x| face(s, x, 46.0));
        let e = row().w(each).gap(10.0).items_center();
        if n == 0 { e.children(photo).child(words) } else { e.child(words).children(photo) }
    };
    let how = b.how.clone().filter(|_| !kept);
    row().min_h(64.0).py(8.0).child(side(0)).child(col().w(middle).gap(2.0).items_center().children(b.weight.clone().map(|t| label(t, 12.0, 400.0, c(DIM)).wrap()))
        .children(how.map(|t| label(t, 12.0, 600.0, c(0xD9D5D0)).wrap()))).child(side(1))
}

/// The rounds in order, the next one ringed.
fn rounds_view(s: &State, p: Page, info: &SportInfo, x: &Season) -> El {
    let g = &s.live;
    let w = p.width;
    let across = ((w + 8.0) / if w > 1100.0 { 220.0 } else { 190.0 }).floor().clamp(2.0, 6.0) as usize;
    let each = ((w - 8.0 * (across - 1) as f32) / across as f32).floor();
    let next = x.rounds.iter().position(|r| !r.over);
    let pictured = x.rounds.iter().any(|r| r.pictured());
    let small = p.phone();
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
            let soon = is_next.then_some(if on { t!("On now") } else { t!("Next") });
            if pictured {
                let mut b = photo_card(s, r, 12.0, col().key(key(n)).w(each).h(if small { 122.0 } else { 140.0 }).px(if small { 11.0 } else { 13.0 }).py(if small { 9.0 } else { 11.0 }).radius(12.0))
                    .child(row().w_full().gap(8.0).child(label(range(first, last), 12.0, 500.0, white(0.8))).children(soon.map(|t| label(t, 12.0, 700.0, Color::WHITE))).child(el().grow(1.0)).children(info.meeting.then(|| label((at + 1).to_string(), 12.0, 500.0, white(0.8)))))
                    .child(card_foot(s, r, if small { 14.5 } else { 15.0 }, if small { 42.0 } else { 54.0 }, won, each >= 200.0));
                b = if is_next { b.border(1.5, c(PAPER)) } else { b.border(1.5, white(0.0)).hover_border(white(0.45)) };
                return opens(b.role("button").label(r.title.clone()), &info.key, (g.season_back, Some(at)), key(n));
            }
            let sub = won.or_else(|| r.note.clone()).or_else(|| soon.map(str::to_string));
            let mut b = col().key(key(n)).w(each).min_h(58.0).px(13.0).py(11.0).gap(4.0).radius(12.0).fill(c(if r.over { 0x141414 } else { 0x1C1C1C }))
                .child(row().w_full().child(label(range(first, last), 12.0, 400.0, c(DIM)).grow(1.0)).children(info.meeting.then(|| label((at + 1).to_string(), 12.0, 400.0, c(DIM)))))
                .child(label(r.title.clone(), 14.5, 650.0, c(INK)).truncate()).children(sub.map(|t| label(t, 12.5, 500.0, c(if r.over { 0xD9D5D0 } else { INK })).truncate()));
            b = b.hover_fill(c(0x282828)).press_fill(c(0x303030));
            b = if is_next { b.border(1.5, c(PAPER)) } else { b };
            opens(b.role("button").label(r.title.clone()), &info.key, (g.season_back, Some(at)), key(n))
        })));
    }
    grid
}

/// A round's card: its photograph across it, where there is one. Only what's behind the words is cut to its corners: cut
/// itself, it would lose the ring a remote puts round it.
fn photo_card(s: &State, r: &Round, radius: f32, b: El) -> El {
    let ground = if r.over { 0x141414 } else { 0x1C1C1C };
    let b = b.radius(radius).fill(c(ground));
    if r.photo.is_some() { return b.child(photo_behind(s, behind(radius), r.photo.as_deref()).inert()); }
    // Whoever won it, or won it last, at its right; the words come over what's left of them.
    let Some(who) = r.portrait.as_deref() else { return b };
    let at = || el().pin(None, Some(0.0), Some(0.0), Some(0.0)).w(150.0);
    let b = b.child(behind(radius).child(art(s, Some(who), "w500", at())).child(at().linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, c(ground)), (1.0, c(ground).alpha(0.12))]))
        .child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(70.0).gradient(black(0.0), black(0.6))).child(el().pin(Some(0.0), Some(0.0), Some(0.0), None).h(44.0).gradient(black(0.5), black(0.0))).inert());
    match &r.credit { Some(t) => b.help(t.clone()), None => b }
}

/// What goes behind a card's words, cut to its corners.
fn behind(radius: f32) -> El { el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).clip_rounded(radius) }

/// "Antonelli" of "Andrea Kimi Antonelli", "Di Giannantonio" of "Fabio Di Giannantonio".
fn family(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    let mut from = words.len().saturating_sub(1);
    while from > 1 && words[from - 1].chars().count() <= 3 { from -= 1; }
    words[from..].join(" ")
}

/// The rest of a card, at its foot: who fights or the circuit's shape, its name, and who won or where it is.
fn card_foot(s: &State, r: &Round, size: f32, art_h: f32, won: Option<String>, wide: bool) -> El {
    let sub = match won {
        Some(t) => {
            // By family name, with the two who came after.
            let rest: Vec<String> = r.podium.iter().skip(1).filter(|_| wide).map(|n| family(n)).collect();
            let first = if rest.is_empty() && wide { t } else { family(&t) };
            Some(row().gap(5.0).items_center().child(icon(&icons::CUP, 13.0).color(c(GOLD))).child(if rest.is_empty() { label(first, 12.5, 600.0, c(INK)).truncate().shrink() } else { label(first, 12.5, 600.0, c(INK)) }).children((!rest.is_empty()).then(|| label(rest.join(", "), 12.0, 400.0, white(0.72)).truncate().shrink())))
        }
        None => r.note.clone().or_else(|| r.last_winner.as_ref().filter(|_| !hidden(s)).map(|n| tf!("live.lastWonBy", "name" => family(n)))).or_else(|| r.venue.clone()).map(|t| row().child(label(t, 12.0, 400.0, white(0.72)).wrap().min_w(0.0).shrink())),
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

/// A championship's lines, in the order their colours are given out: told apart on black, neighbours by the colour-blind too.
const HUES: [u32; 8] = [0x338CED, 0xE76624, 0x00A888, 0xD28E05, 0xE24D8B, 0x0AAC23, 0x9887EF, 0xEB6263];
/// In `Guide::more` when a table shows all of itself.
const WHOLE: &str = "season-table";
/// How many of a championship's table show before that.
const TOP: usize = 10;

/// A championship: the way it went, what stands out of it, and its table, the drivers' or the teams'.
fn championship(s: &State, p: Page, x: &Season, name: &str) -> El {
    let on = s.live.season_table.min(x.tables.len() - 1);
    let run = x.runs.get(on).filter(|r| r.rounds.len() > 1 && !r.lines.is_empty());
    let beside = p.width >= 1000.0 && (run.is_some() || !x.facts.is_empty() || !x.champions.is_empty());
    let mut hero = (!x.champions.is_empty()).then(|| champion(s, if beside { w_of(p, beside) } else { p.width }, x));
    let table_w = if beside { (p.width * 0.46).floor().min(600.0) } else { p.width };
    let w = w_of(p, beside);
    let mut told = col().w(w).gap(16.0);
    // With a champion to show, how they got there goes across the page under it all.
    let under = beside && hero.is_some();
    let chart = |s: &State| run.map(|r| if under || p.phone() { run_chart(s, r, p.width, if p.phone() { 230.0 } else { 300.0 }) } else { run_chart(s, r, w, 340.0) });
    if beside { told = told.children(hero.take()); }
    if !under { told = told.children(chart(s)); }
    if !x.facts.is_empty() {
        let across = ((w + 12.0) / 210.0).floor().clamp(2.0, 4.0) as usize;
        let each = ((w - 12.0 * (across - 1) as f32) / across as f32).floor();
        told = told.child(col().gap(14.0).children(x.facts.chunks(across).map(|line| row().gap(12.0).children(line.iter().map(|f| {
            col().w(each).gap(3.0).child(label(f.what.clone(), 12.5, 400.0, c(DIM)).truncate()).child(label(f.note.clone().unwrap_or_else(|| f.who.clone()), 17.0, 700.0, c(INK)).truncate())
                .children(f.note.is_some().then(|| label(f.who.clone(), 13.0, 500.0, c(0xD9D5D0)).truncate()))
        })))));
    }
    let table = points(s, x, on, table_w, if p.phone() { 6 } else if p.tv() { 8 } else { TOP });
    let title = label(name, 17.0, 700.0, c(INK));
    if beside {
        let top = col().w(p.width).gap(12.0).child(title).child(row().w(p.width).gap(36.0).items_start().child(told).child(table));
        return if under { top.children(chart(s).map(|b| col().pt(14.0).gap(12.0).child(label(t!("Points after each race"), 17.0, 700.0, c(INK))).child(b))) } else { top };
    }
    col().w(p.width).gap(if p.phone() { 14.0 } else { 12.0 }).children(hero).child(title).child(table).child(told)
}

/// How wide the side beside a championship's table is.
fn w_of(p: Page, beside: bool) -> f32 { if beside { p.width - (p.width * 0.46).floor().min(600.0) - 36.0 } else { p.width } }

/// The points of a championship's first eight after each round. The pointer over a round says who had what.
fn run_chart(s: &State, r: &Run, w: f32, h: f32) -> El {
    let lines: Vec<(&RunLine, u32)> = r.lines.iter().zip(HUES).collect();
    // Three letters need little room; a name, more.
    let right = if lines.iter().all(|l| l.0.short.as_ref().is_some_and(|n| n.chars().count() <= 3)) { 46.0 } else if w < 500.0 { 78.0 } else { 104.0 };
    let (left, top, foot) = (if w < 500.0 { 32.0 } else { 38.0 }, 8.0, 24.0);
    let (pw, ph) = (w - left - right, h - top - foot);
    let most = lines.iter().filter_map(|l| l.0.points.last()).fold(1.0, |a: f64, b| a.max(*b));
    // Four or five lines across, at round numbers.
    let step = [10.0, 20.0, 25.0, 50.0, 100.0, 200.0, 250.0, 500.0].into_iter().find(|n| most / n <= 5.0).unwrap_or(1000.0);
    let high = most * 1.03;
    let last = r.rounds.len() - 1;
    // The first round is a step in from nothing.
    let x_of = move |n: usize| left + pw * (n + 1) as f32 / (last + 1) as f32;
    let y_of = |v: f64| top + ph * (1.0 - (v / high) as f32);
    let ticks: Vec<f64> = (0..).map(|n| n as f64 * step).take_while(|v| *v <= high).collect();
    let at = s.live.run_at.filter(|n| *n <= last);
    let mut shape = rune::Shape::new();
    for v in &ticks { shape = shape.segment([left, y_of(*v)], [left + pw, y_of(*v)], 1.0, rune::LineCap::Butt, white(if *v == 0.0 { 0.24 } else { 0.1 })); }
    if let Some(n) = at { shape = shape.segment([x_of(n), top], [x_of(n), top + ph], 1.0, rune::LineCap::Butt, white(0.45)); }
    // The leader's goes over the others.
    for (l, hue) in lines.iter().rev() {
        let points: Vec<[f32; 2]> = std::iter::once([left, y_of(0.0)]).chain(l.points.iter().enumerate().map(|(n, v)| [x_of(n), y_of(*v)])).collect();
        shape = shape.stroke(points, 2.0, c(*hue));
    }
    let mut b = el().key("season-run").role("button").label(t!("Points after each race")).size(w, h).shape(shape)
        .children(ticks.iter().map(|v| row().absolute(0.0, y_of(*v) - 8.0).w(left - 8.0).justify_end().child(label(format!("{v:.0}"), 11.5, 400.0, c(DIM)))));
    // The rounds' names, as many as there's room for.
    let every = (36.0 * (last + 1) as f32 / pw).ceil().max(1.0) as usize;
    b = b.children((0..=last).filter(|n| n % every == 0).map(|n| el().absolute(x_of(n) - 20.0, top + ph + 7.0).w(40.0).center().child(label(r.rounds[n].clone(), 11.0, if at == Some(n) { 700.0 } else { 400.0 }, c(if at == Some(n) { INK } else { DIM })))));
    for (l, hue) in &lines { let n = at.unwrap_or(last); b = b.child(el().absolute(x_of(n) - 6.0, y_of(l.points[n]) - 6.0).size(12.0, 12.0).radius(6.0).center().fill(c(0x0C0C0C)).child(dot(*hue, 8.0)).inert()); }
    // Their names at the end, none over another.
    let mut names: Vec<(f32, &RunLine)> = lines.iter().map(|(l, _)| (y_of(*l.points.last().unwrap_or(&0.0)), *l)).collect();
    names.sort_by(|a, b| a.0.total_cmp(&b.0));
    for n in 1..names.len() { names[n].0 = names[n].0.max(names[n - 1].0 + 15.0); }
    let mut floor = top + ph;
    for n in names.iter_mut().rev() { n.0 = n.0.min(floor); floor = n.0 - 15.0; }
    b = b.children(names.iter().map(|(y, l)| el().absolute(left + pw + 12.0, y - 8.0).w(right - 12.0).child(label(l.short.clone().unwrap_or_else(|| l.name.clone()), 12.0, 600.0, c(0xD9D5D0)).truncate())));
    b = b.children(at.map(|n| {
        let mut then: Vec<&(&RunLine, u32)> = lines.iter().collect();
        then.sort_by(|a, b| b.0.points[n].total_cmp(&a.0.points[n]));
        const W: f32 = 212.0;
        let x = if x_of(n) + 14.0 + W < left + pw { x_of(n) + 14.0 } else { x_of(n) - 14.0 - W };
        col().absolute(x, top).w(W).px(12.0).py(10.0).gap(5.0).radius(10.0).fill(c(0x242424)).border(1.0, white(0.16)).inert().child(label(tf!("live.afterRound", "round" => n + 1, "title" => &r.rounds[n]), 12.0, 600.0, c(DIM)).wrap().min_w(0.0))
            .children(then.into_iter().map(|(l, hue)| row().w_full().gap(8.0).items_center().child(dot(*hue, 8.0)).child(label(l.name.clone(), 13.0, 500.0, c(INK)).truncate().grow(1.0).shrink()).child(label(format!("{}", l.points[n]), 13.0, 700.0, c(INK)))))
    }));
    if on_tv() {
        // A remote stands on it: Left and Right go along the rounds, from the last one.
        remote_row(s, "season-run".into(), vec!["season-run".into()], None, None);
        if let Some(r) = s.nav_rows.borrow_mut().last_mut() { r.own_sideways = true; }
        return b.radius(10.0).stop()
            .chain_on_focus_change(move |s: &mut State, on, _: &mut Tx| s.live.run_at = on.then_some(last))
            .on_key(move |s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
                let at = s.live.run_at.unwrap_or(last);
                s.live.run_at = Some(match ev.key { rune::Key::Left => at.saturating_sub(1), rune::Key::Right => (at + 1).min(last), _ => return false });
                tx.instant();
                true
            });
    }
    let nearest = move |x: f32| ((x - left) / pw * (last + 1) as f32 - 1.0).round().clamp(0.0, last as f32) as usize;
    // A finger points by tapping, and takes it away again on the same round.
    if phone_layout() {
        return b.on_press(move |s: &mut State, tx: &mut Tx| {
            let n = tx.press_point().map(|e| nearest(e.x));
            s.live.run_at = n.filter(|_| n != s.live.run_at);
            tx.instant();
        });
    }
    b.on_pointer_move_local(move |s: &mut State, e, _| {
        let n = nearest(e.x);
        if s.live.run_at != Some(n) { s.live.run_at = Some(n); }
    }).on_hover_change(|s: &mut State, on: bool, _: &mut Tx| if !on { s.live.run_at = None; })
}

/// The drivers' table or the teams', the first few until the rest are asked for.
fn points(s: &State, x: &Season, on: usize, w: f32, top: usize) -> El {
    let t = &x.tables[on];
    let names = x.tables.iter().enumerate().map(|(n, t)| {
        lit(el().key(format!("season-table-{n}")).role("button").label(t.name.clone()).h(tall(30.0)).px(12.0).radius(15.0).center().cursor(Cursor::Pointer).fill(white(if n == on { 0.18 } else { 0.0 })).hover_fill(white(0.22)).press_fill(white(0.3)).child(lit_ink(label(t.name.clone(), 13.5, 600.0, c(if n == on { INK } else { DIM })))), n == on)
            .stop().on_choose(move |s: &mut State, tx: &mut Tx| { s.live.season_table = n; s.live.run_at = None; tx.instant(); })
    });
    remote_row(s, "season-tables".into(), (0..x.tables.len()).map(|n| format!("season-table-{n}")).collect(), None, None);
    let whole = s.live.more.contains(WHOLE);
    let most = if whole { usize::MAX } else { top };
    let col_w = |name: &str| if name.len() > 5 { 64.0 } else { 46.0 };
    let faces = t.about.iter().take(TOP).any(|a| a.photo.is_some());
    let hue = |name: &str| x.runs.get(on).and_then(|r| r.lines.iter().zip(HUES).find(|l| l.0.name == name)).map(|l| l.1);
    let lined = x.runs.get(on).is_some_and(|r| r.rounds.len() > 1 && !r.lines.is_empty());
    // A phone has room for a name and two or three numbers.
    let narrow = w < 420.0;
    let shown: Vec<usize> = (0..t.columns.len()).filter(|n| !narrow || t.columns[*n] != "Poles" && (t.columns[*n] != "Podiums" || !faces)).collect();
    let lined = lined && !(narrow && faces);
    let head = row().w(w).h(34.0).items_center().child(row().gap(4.0).children(if x.tables.len() > 1 { names.collect() } else { Vec::new() })).child(el().grow(1.0))
        .children(shown.iter().map(|n| &t.columns[*n]).map(|k| row().w(col_w(k)).justify_end().child(label(if k == "PTS" { t!("Points").to_owned() } else { k.clone() }, 12.0, 500.0, c(DIM)))));
    let rows = t.teams.iter().take(most).enumerate().map(|(n, (who, values))| {
        let about = t.about.get(n);
        let words = col().grow(1.0).shrink().gap(1.0).child(label(who.name.clone(), 14.0, 600.0, c(INK)).truncate()).children(about.and_then(|a| a.note.clone()).map(|t| label(t, 12.0, 400.0, c(DIM)).truncate()));
        row().w(w).h(42.0).gap(10.0).items_center().child(el().pin(Some(0.0), Some(0.0), Some(0.0), None).h(1.0).fill(white(0.1)))
            .child(label((n + 1).to_string(), 13.0, 400.0, c(DIM)).w(20.0)).children(lined.then(|| hue(&who.name).map_or_else(|| el().size(8.0, 8.0), |h| dot(h, 8.0))))
            .children(faces.then(|| match about.and_then(|a| a.photo.as_deref()) { Some(f) => face(s, f, 32.0), None => el().size(44.0, 32.0) })).child(words)
            .child(row().children(shown.iter().filter_map(|n| values.get(*n).zip(t.columns.get(*n))).map(|(v, k)| row().w(col_w(k)).justify_end().child(label(v.clone(), 14.0, if k == "PTS" { 700.0 } else { 500.0 }, if k == "PTS" { c(INK) } else { white(0.8) })))))
    });
    let mut b = col().w(w).child(head).children(rows);
    if t.teams.len() > top {
        remote_row(s, WHOLE.into(), vec![WHOLE.into()], None, None);
        b = b.child(row().pt(10.0).child(pick(WHOLE.into(), &if whole { tf!("live.firstN", "n" => top) } else { tf!("live.allN", "n" => t.teams.len()) }, false).stop().on_press(|s: &mut State, tx: &mut Tx| { if !s.live.more.remove(WHOLE) { s.live.more.insert(WHOLE.into()); } tx.instant(); })));
    }
    b
}

/// Cards side by side that go on past the page's edge.
fn shelf(p: Page, key: String, cards: Vec<El>) -> El {
    row().key(key).w(p.width + 2.0 * p.inset).ml(-p.inset).my(-5.0).py(5.0).scroll_x().scroll_margin(p.inset).gap(10.0).px(p.inset).children(cards)
}

/// A league's awards, each with who won it; and who led it at what, the first with their picture.
fn boards(s: &State, p: Page, all: &[Board]) -> El {
    let picture = |h: &Honour, size: f32| match (&h.photo, &h.logo) {
        (Some(f), _) => face(s, f, size),
        (None, logo) => el().size((size * 1.36).round(), size).center().child(image(s, logo.as_deref(), size * 0.8, size * 0.8)),
    };
    let (awards, leaders): (Vec<&Board>, Vec<&Board>) = all.iter().partition(|b| b.rows.iter().any(|h| h.what.is_some()));
    let grid = |least: f32, most: f32| { let n = ((p.width + 10.0) / least).floor().clamp(1.0, most) as usize; (n, ((p.width - 10.0 * (n - 1) as f32) / n as f32).floor()) };
    let mut out = col().w(p.width).gap(24.0);
    for (n, b) in awards.iter().enumerate() {
        let title = label(b.name.clone(), 17.0, 700.0, c(INK));
        if p.phone() || p.tv() {
            // Side by side, off the edge: a dozen under one another is a long way down.
            let key = |i: usize| format!("award-{n}-{i}");
            remote_row(s, format!("awards-{n}"), (0..b.rows.len()).map(key).collect(), None, None);
            out = out.child(col().gap(10.0).child(title).child(shelf(p, format!("awards-{n}"), b.rows.iter().enumerate().map(|(i, h)| {
                let b = col().key(key(i)).w(152.0).h(188.0).px(13.0).pt(12.0).gap(3.0).radius(14.0).fill(c(0x1C1C1C)).child(behind(14.0).child(el().absolute(12.0, 94.0).child(picture(h, 94.0))).inert())
                    .child(label(h.what.clone().unwrap_or_default(), 12.0, 500.0, c(DIM)).wrap().max_lines(2)).child(label(h.name.clone(), 15.0, 700.0, c(INK)).wrap().max_lines(2)).children(h.note.clone().map(|t| label(t, 12.0, 400.0, c(DIM)).truncate()));
                if on_tv() { b.stop() } else { b }
            }).collect())));
            continue;
        }
        let (across, w) = grid(265.0, 4.0);
        out = out.child(col().gap(10.0).child(title).children(b.rows.chunks(across).map(|line| row().gap(10.0).children(line.iter().map(|h| {
            row().w(w).h(76.0).pl(10.0).pr(14.0).gap(12.0).radius(12.0).clip_rounded(12.0).items_center().fill(c(0x1C1C1C)).child(picture(h, 58.0))
                .child(col().grow(1.0).shrink().gap(2.0).child(label(h.what.clone().unwrap_or_default(), 12.5, 400.0, c(DIM)).truncate()).child(label(h.name.clone(), 15.0, 700.0, c(INK)).truncate()).children(h.note.clone().map(|t| label(t, 12.5, 400.0, c(DIM)).truncate())))
        })))));
    }
    if !leaders.is_empty() {
        // As many on one line as the next, where they come out so.
        let most = grid(230.0, 6.0).0.min(leaders.len());
        let across = (most.div_ceil(2)..=most).rev().find(|n| leaders.len() % n == 0).unwrap_or(most);
        let w = if p.phone() { 236.0 } else { ((p.width - 10.0 * (across - 1) as f32) / across as f32).floor().min(420.0) };
        let card = |n: usize, b: &Board| {
            let first = b.rows.first().map(|h| row().w_full().gap(10.0).items_center().child(picture(h, 54.0)).child(col().grow(1.0).shrink().gap(1.0).child(label(h.value.clone().unwrap_or_default(), 22.0, 700.0, c(INK))).child(label(h.name.clone(), 13.5, 600.0, c(INK)).truncate()).children(h.note.clone().map(|t| label(t, 12.0, 400.0, c(DIM)).truncate()))));
            let b = col().key(format!("leader-{n}")).w(w).px(14.0).py(12.0).gap(9.0).radius(14.0).fill(c(0x1C1C1C)).child(label(b.name.clone(), 13.0, 600.0, c(DIM)).truncate()).children(first)
                .children(b.rows.iter().skip(1).map(|h| row().w_full().gap(8.0).items_center().child(label(h.name.clone(), 13.0, 500.0, c(0xD9D5D0)).truncate().grow(1.0).shrink()).child(label(h.value.clone().unwrap_or_default(), 13.0, 600.0, c(0xD9D5D0)))));
            if on_tv() { b.stop() } else { b }
        };
        let cards = if p.phone() { vec![shelf(p, "leaders".into(), leaders.iter().enumerate().map(|(n, b)| card(n, b)).collect())] } else {
            leaders.chunks(across).enumerate().map(|(l, line)| {
                remote_line(s, format!("leaders-{l}"), (0..line.len()).map(|n| (format!("leader-{}", l * across + n), (n as f32 + 0.5) * (w + 10.0))).collect(), None);
                row().gap(10.0).items_stretch().children(line.iter().enumerate().map(|(n, b)| card(l * across + n, b)))
            }).collect()
        };
        out = out.child(col().gap(10.0).child(label(t!("Leaders"), 17.0, 700.0, c(INK))).children(cards));
    }
    out
}

/// Who won it, large, with their picture or their badge.
fn champion(s: &State, w: f32, x: &Season) -> El {
    let Some(who) = x.champions.first() else { return el() };
    remote_row(s, "season-champion".into(), vec!["season-champion".into()], None, None);
    let ground = c(0x1B1A18);
    let h = 164.0;
    let mut b = row().key("season-champion").w(w).h(h).px(20.0).radius(16.0).items_center().fill(ground).label(tf!("live.championOf", "name" => &who.name, "season" => &x.label));
    // Gold behind them, going out towards the words.
    let side = (w * 0.5).min(300.0);
    let glow = el().pin(None, Some(0.0), Some(0.0), Some(0.0)).w(side).linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, c(GOLD).alpha(0.0)), (1.0, c(GOLD).alpha(0.24))]).inert();
    let mut words_w = w - 40.0;
    if let Some(photo) = who.photo.as_deref() {
        if who.cut {
            let face_h = h - 12.0;
            let face_w = (face_h * 1.36).round();
            b = b.child(behind(16.0).child(glow).child(el().absolute(w - face_w + 6.0, h - face_h).child(face(s, photo, face_h))).inert());
            words_w = w - face_w * 0.86 - 24.0;
        } else {
            let at = || el().pin(None, Some(0.0), Some(0.0), Some(0.0)).w(150.0);
            b = b.child(behind(16.0).child(art(s, Some(photo), "w500", at())).child(at().linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, ground), (0.7, ground.alpha(0.0))])).inert());
            words_w = w - 166.0;
        }
    } else if who.logo.is_some() {
        b = b.child(behind(16.0).child(glow).child(el().absolute(w - 144.0, (h - 112.0) / 2.0).child(image(s, who.logo.as_deref(), 112.0, 112.0))).inert());
        words_w = w - 160.0;
    }
    if let Some(t) = &who.credit { b = b.help(t.clone()); }
    let teams = x.champions.get(1).map(|t| tf!("live.teamsChampion", "name" => &t.name));
    let b = b.child(col().w(words_w.max(130.0)).gap(5.0)
        .child(row().gap(7.0).items_center().child(icon(&icons::CUP, 17.0).color(c(GOLD))).child(label(tf!("live.championSeason", "season" => &x.label), 13.0, 600.0, c(GOLD)).wrap().min_w(0.0)))
        .child(label(who.name.clone(), if w < 420.0 { 21.0 } else { 25.0 }, 750.0, c(INK)).wrap().max_lines(2)).children(who.note.clone().map(|t| label(t, 13.5, 500.0, c(0xD9D5D0)).wrap().max_lines(2)))
        .children(teams.map(|t| label(t, 12.5, 400.0, c(DIM)).wrap().max_lines(2))));
    if on_tv() { b.stop() } else { b }
}

/// The next of a sport's rounds, across a phone: when, where, and who won it last.
pub(super) fn next_round(s: &State, p: Page, info: &SportInfo, r: &Round, (back, n): (i64, usize)) -> El {
    let g = &s.live;
    let (first, last) = (day_of(r.start), day_of(r.end));
    let when = match first - g.today() { n if n <= 0 => t!("On now").to_string(), 1 => t!("Tomorrow").into(), n => tf!("live.inDays", "n" => n) };
    let b = photo_card(s, r, 16.0, col().key("season-next").role("button").label(r.title.clone()).w(p.width).h(196.0).px(16.0).py(14.0).radius(16.0)).cursor(Cursor::Pointer)
        .child(row().w_full().gap(8.0).items_center().child(tag(&when, 0xEFECE6, Color::BLACK)).child(label(range(first, last), 13.0, 600.0, white(0.9))))
        .child(card_foot(s, r, 24.0, 76.0, None, true));
    opens(b, &info.key, (back, Some(n)), "season-next".into())
}

// ---- leagues -------------------------------------------------------------------------------------------------------------

/// How far through its season a league is.
fn parts_bar(s: &State, p: Page, x: &Season) -> El {
    let now = s.live.now;
    let days = |a: &Part| ((a.end - a.start) as f32 / DAY as f32).max(1.0);
    let total: f32 = x.parts.iter().map(days).sum();
    let room = p.width - 3.0 * (x.parts.len() - 1) as f32;
    // With no room for a name under each, the one it's in has a line of its own.
    let crowded = x.parts.len() > 3 && p.phone();
    let on = x.parts.iter().find(|a| a.end > now).or(x.parts.last()).filter(|_| crowded);
    let bar = row().w(p.width).gap(3.0).items_start().children(x.parts.iter().map(|a| {
        let w = room * days(a) / total;
        let done = ((now - a.start) as f32 / (a.end - a.start) as f32).clamp(0.0, 1.0);
        // A few days' part has no room for its name.
        let named = w >= 78.0 && !crowded;
        col().w(w).gap(7.0).child(el().w(w).h(8.0).radius(4.0).clip_rounded(4.0).fill(white(0.18)).child(el().w(w * done).h(8.0).fill(c(PAPER))))
            .children(named.then(|| label(a.name.clone(), 13.0, 650.0, c(INK)).truncate())).children(named.then(|| label(range(day_of(a.start), day_of(a.end) - 1), 12.0, 400.0, c(DIM)).truncate()))
    }));
    col().w(p.width).gap(8.0).child(bar).children(on.map(|a| row().gap(8.0).items_end().child(label(a.name.clone(), 14.0, 650.0, c(INK))).child(label(range(day_of(a.start), day_of(a.end) - 1), 12.5, 400.0, c(DIM)))))
}

/// Two sides and how many games each won.
fn series_card(s: &State, sport: &str, x: &Series, key: String, w: f32) -> El {
    let b = col().key(key).role("button").label(x.round.clone()).w(w).px(10.0).py(8.0).gap(5.0).radius(10.0).fill(c(0x1C1C1C)).hover_fill(c(0x282828)).press_fill(c(0x303030))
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
        // The final across, and each round before it under that.
        let mut at = 0;
        return col().w(p.width).gap(14.0).children(x.bracket.iter().rev().map(|round| {
            let round: Vec<&Series> = round.iter().flatten().collect();
            let across = round.len().min(2).max(1);
            let each = ((p.width - 8.0 * (across - 1) as f32) / across as f32).floor();
            col().gap(8.0).children(round.chunks(across).map(|line| row().gap(8.0).children(line.iter().map(|x| { at += 1; series_card(s, sport, x, format!("series-{}", at - 1), each) }))).collect::<Vec<_>>())
        }).collect::<Vec<_>>());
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

/// The colour of a place in a table that's worth something.
fn place_colour(a: &RowNote) -> Option<u32> { a.note.as_ref().and(a.colour.as_ref()).and_then(|k| u32::from_str_radix(k, 16).ok()) }

/// What the colours beside a table's places say.
fn places(t: &Table) -> Option<El> {
    let mut seen: Vec<(u32, &str)> = Vec::new();
    for a in &t.about { if let (Some(k), Some(note)) = (place_colour(a), a.note.as_deref()) { if !seen.contains(&(k, note)) { seen.push((k, note)); } } }
    (!seen.is_empty()).then(|| row().wrap().gap(16.0).px(8.0).pt(12.0).children(seen.into_iter().map(|(k, note)| row().gap(7.0).items_center().child(el().size(3.0, 14.0).radius(1.5).fill(c(k))).child(label(note.to_string(), 12.0, 400.0, c(DIM))))))
}

/// A league's tables, two beside each other where there's room. A remote goes down their lines, to see to the end.
fn tables(s: &State, p: Page, all: &[Table]) -> El {
    let across = if p.width >= 760.0 && all.len() > 1 { 2 } else { 1 };
    let w = ((p.width - 36.0 * (across - 1) as f32) / across as f32).floor();
    let col_w = if w < 400.0 { 38.0 } else if w < 620.0 { 50.0 } else { 60.0 };
    // The ones to go first where a name would have no room.
    let kept = |t: &Table| {
        // Football goes by its points, and the rest by what's won and lost.
        let football = t.columns.iter().any(|k| k == "P") && t.columns.iter().any(|k| k == "D");
        let spare: &[&str] = if football { &["FOR", "AGST", "L", "D", "W"] } else { &["FOR", "AGST", "L10", "AWAY", "HOME", "STRK", "P", "PCT"] };
        let mut left: Vec<usize> = (0..t.columns.len()).collect();
        for k in spare { if w - 86.0 - left.len() as f32 * col_w < if w < 400.0 { 100.0 } else { 150.0 } { left.retain(|n| t.columns[*n] != *k); } }
        left
    };
    col().w(p.width).gap(24.0).children(all.chunks(across).enumerate().map(|(l, pair)| {
        for n in 0..pair.iter().map(|t| t.teams.len()).max().unwrap_or(0) {
            let stops = pair.iter().enumerate().filter(|(_, t)| n < t.teams.len()).map(|(i, _)| (format!("stand-{}-{n}", l * across + i), (i as f32 + 0.5) * (w + 36.0))).collect();
            remote_line(s, format!("stand-line-{l}-{n}"), stops, None);
        }
        row().gap(36.0).items_start().children(pair.iter().enumerate().map(|(i, t)| {
            let shown = kept(t);
            // "2026-27 English Premier League" says again what the page is called.
            let name = if t.name.starts_with(|c: char| c.is_ascii_digit()) || all.len() == 1 && t.name.len() > 16 { t!("Table") } else { &t.name };
            let columns = |b: El, values: &[String], size: f32, ink: Color| b.child(row().children(shown.iter().filter_map(|n| values.get(*n)).map(|v| row().w(col_w).justify_end().child(label(v.clone(), size, 500.0, ink)))));
            col().w(w).child(columns(row().w(w).h(30.0).px(8.0).gap(10.0).items_center().child(label(name, 15.0, 700.0, c(INK)).truncate().grow(1.0).shrink()), &t.columns, 12.0, c(DIM)))
                .children(t.teams.iter().enumerate().map(|(n, (who, values))| {
                    let mine = s.live.sport.teams.contains(&who.id);
                    let r = row().key(format!("stand-{}-{n}", l * across + i)).w(w).h(32.0).px(8.0).gap(10.0).radius(6.0).items_center().fill(white(if mine { 0.12 } else { 0.0 }))
                        .children(t.about.get(n).and_then(place_colour).map(|k| el().absolute(0.0, 6.0).size(3.0, 20.0).radius(1.5).fill(c(k))))
                        .child(label((n + 1).to_string(), 13.0, 400.0, c(DIM)).w(20.0)).child(crest(s, who, 20.0, 20.0)).child(label(who.short.clone(), 14.0, 600.0, c(INK)).truncate().grow(1.0).shrink());
                    let r = columns(r, values, 13.5, white(0.85));
                    if on_tv() { r.stop().focus_ring(2.0, 0.0, Color::WHITE) } else { r }
                }))
                .children(places(t))
        }))
    }))
}

// ---- every sport ---------------------------------------------------------------------------------------------------------

/// Twelve months of every followed sport: each a line, with its races or its season across it. A phone has them as a list.
fn year_page(s: &State, p: Page, page: El) -> El {
    let g = &s.live;
    let first = month_first(g.today(), -12 * g.season_back);
    let last = month_first(first, 12);
    let name = match g.season_back { 0 => t!("The year ahead").to_string(), 1 => t!("The year before").into(), n => tf!("live.yearsBefore", "n" => n) };
    let page = page.child(head(s, p, &name, Some(tf!("live.monthRange", "from" => month_name(first).0, "to" => month_name(last - 1).0))));
    if g.season_sports().next().is_none() { return page.child(blank(p, t!("None of the sports you follow has a season to lay out. Month has their games."))); }
    let all = g.entries(first, last);
    if all.is_empty() {
        let loading = g.seasons_shown().iter().any(|k| g.seasons.get(k).is_none_or(|x| x.0 == 0.0));
        return page.child(blank(p, if loading { t!("Loading the seasons…") } else { t!("Nothing is out for these months yet.") }));
    }
    let soon: Vec<&Entry> = if g.season_back > 0 { vec![] } else { g.season_sports().filter_map(|i| all.iter().find(|e| e.sport == i.key && !e.over)).take(5).collect() };
    let page = page.children((!soon.is_empty()).then(|| {
        let each = if p.phone() { 208.0 } else { ((p.width - 10.0 * 4.0) / 5.0).floor() };
        let mut soon = soon;
        soon.sort_by_key(|e| e.from);
        remote_line(s, "season-soon".into(), soon.iter().enumerate().map(|(n, e)| (format!("soon-{}", e.sport), (n as f32 + 0.5) * (each + 10.0))).collect(), None);
        let cards = soon.into_iter().map(|e| {
            let logo = g.sport_info(e.sport).and_then(|i| i.logo.as_deref());
            let b = col().key(format!("soon-{}", e.sport)).role("button").label(e.title.clone()).w(each).h(124.0).px(14.0).py(12.0).radius(14.0);
            let when = |ink: Color| row().gap(8.0).items_center().child(image(s, logo, 26.0, 16.0)).child(label(range(e.from, e.to), 12.5, 500.0, ink).truncate());
            if let Some(r) = e.round.filter(|r| r.pictured()) {
                return entry(s, photo_card(s, r, 14.0, b).border(1.5, white(0.0)).hover_border(white(0.45)).child(when(white(0.85))).child(card_foot(s, r, 15.0, 46.0, None, true)), e, format!("soon-{}", e.sport));
            }
            // With no picture, its sport's mark, large.
            let b = b.justify_between().fill(c(0x1C1C1C)).hover_fill(c(0x282828)).press_fill(c(0x303030)).child(el().absolute(each - 84.0, 20.0).opacity(0.5).child(image(s, logo, 70.0, 62.0)).inert())
                .child(label(range(e.from, e.to), 12.5, 500.0, c(DIM)).truncate()).child(label(e.title.clone(), 14.5, 650.0, c(INK)).wrap().max_lines(2));
            entry(s, b, e, format!("soon-{}", e.sport))
        }).collect::<Vec<_>>();
        if p.phone() { shelf(p, "season-soon".into(), cards) } else { row().gap(10.0).children(cards) }
    }));
    if p.phone() { return page.child(year_list(s, p, &all)); }
    let lead = 100.0;
    let w = p.width - lead;
    let rule = || el().w_full().h(1.0).fill(white(0.12));
    let months = month_names(g.today(), first, last, lead, w);
    let mut lanes = col().w(p.width).child(el().w(p.width).h(31.0).children(months)).child(rule());
    let mut high = 32.0;
    let mut over = None;
    for info in g.season_sports() {
        let key = info.key.clone();
        // A season of rounds that's over has its champion on a line of its own, under them.
        let crowned = !hidden(s) && [g.season_back, g.season_back - 1].iter().any(|b| g.season(&key, *b).is_some_and(|x| !x.rounds.is_empty() && !x.champions.is_empty() && x.rounds.iter().any(|r| (first..last).contains(&day_of(r.end)))));
        let lane_h = if crowned { 78.0 } else { 58.0 };
        let held = [g.season_back, g.season_back - 1].into_iter().filter_map(|b| Some((b, g.season(&key, b)?)));
        let (lane, at, round_stops) = lane(s, &key, held, (first, last), w, lane_h, 24.0, true);
        if let Some((r, x)) = at { over = Some((r, info, lead + x, high, lane_h)); }
        let line = format!("lane-{key}");
        let mut stops = vec![(line.clone(), lead / 2.0)];
        stops.extend(round_stops.into_iter().map(|(k, x)| (k, lead + x)));
        stops.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        remote_line(s, line.clone(), stops, Some(line.clone()));
        let title = el().w(lead).h(58.0).center().child(if info.logo.is_some() { image(s, info.logo.as_deref(), 40.0, 30.0) } else { label(info.label.clone(), 12.5, 600.0, c(INK)).wrap() });
        let title_key = key.clone();
        let title = if on_tv() { title.key(line.clone()).role("button").label(info.label.clone()).stop().on_press(move |s: &mut State, tx: &mut Tx| open_season(s, tx, title_key.clone())) } else { title };
        let b = row().w(p.width).items_center().radius(8.0).cursor(Cursor::Pointer).hover_fill(white(0.05)).press_fill(white(0.1))
            .label(tf!("live.sportSeason", "sport" => &info.label)).child(title).child(lane);
        let row_key = key.clone();
        let b = if on_tv() { b } else { b.key(line).stop().on_press(move |s: &mut State, tx: &mut Tx| open_season(s, tx, row_key.clone())) };
        lanes = lanes.child(b).child(rule());
        high += lane_h + 1.0;
    }
    if g.season_back == 0 {
        let x = lead + across_days(g.today(), first, last, w);
        lanes = lanes.child(el().absolute(x, 32.0).size(1.5, high - 32.0).fill(c(0xD0393F)).inert()).child(row().h(30.0).items_center().pl((x - 26.0).max(0.0)).child(el().h(22.0).px(9.0).radius(11.0).center().fill(c(0xD0393F)).child(label(t!("Today"), 11.5, 700.0, Color::WHITE))));
    }
    page.child(lanes.children(over.map(|(r, info, x, y, h)| peek(s, r, info, p.width, x, y, h))))
}

/// Opens one sport's season page from its line in the year.
fn open_season(s: &mut State, tx: &mut Tx, key: String) {
    s.live.only = Some(key);
    land(tx, "season-back".into());
    tx.scroll_to_y("page", 0.0);
    tx.instant();
}

/// A sport's seasons across the days between `first` and `last`: its rounds at their days, its stages as bars, and who won.
/// With it, the round the pointer is over and where that is, and on a TV its round stops across the line. `most`: the
/// largest a circuit is drawn. `remote`: whether the rounds are stops on a TV (the year view's lines are; a season's track
/// is not, as the round cards below it already are).
fn lane<'a>(s: &State, key: &str, held: impl Iterator<Item = (i64, &'a Season)>, (first, last): (i64, i64), w: f32, lane_h: f32,
    most: f32, remote: bool) -> (El, Option<(&'a Round, f32)>, Vec<(String, f32)>) {
    let g = &s.live;
    let x_of = |day: i64| across_days(day, first, last, w);
    let mut over = None;
    let mut stops: Vec<(String, f32)> = Vec::new();
    let mut lane = el().w(w).h(lane_h);
    for (back, x) in held {
        for a in x.parts.iter().filter(|a| day_of(a.end) > first && day_of(a.start) < last) {
            let (from, to) = (x_of(day_of(a.start)), x_of(day_of(a.end)));
            let (over, big) = (a.end < g.now, a.name == "Playoffs");
            let (fill, ink) = if over { (white(0.09), c(DIM)) } else if big { (c(PAPER), Color::BLACK) } else { (white(0.2), c(INK)) };
            lane = lane.child(row().absolute(from, 17.0).w((to - from - 2.0).max(3.0)).h(22.0).px(if to - from > 60.0 { 8.0 } else { 0.0 }).radius(6.0).clip_rounded(6.0).items_center().fill(fill).children((to - from > 60.0).then(|| label(a.name.clone(), 11.5, 600.0, ink).truncate())));
        }
        let here: Vec<(usize, &Round, f32)> = x.rounds.iter().enumerate().filter(|(_, r)| (first..last).contains(&day_of(r.end))).map(|(n, r)| (n, r, x_of(day_of(r.end)))).collect();
        let near = |i: usize| [i.checked_sub(1), Some(i + 1)].into_iter().flatten().filter_map(|j| here.get(j)).map(|o| (o.2 - here[i].2).abs()).fold(f32::MAX, f32::min);
        // One size along a line: what fits a week apart. Two closer than that are dots.
        let size = (0..here.len()).map(near).filter(|d| *d >= CLOSE).fold(most, f32::min);
        for (i, (n, r, at)) in here.iter().enumerate() {
            let me = (key.to_string(), back, *n);
            if g.over.as_ref() == Some(&me) { over = Some((*r, *at)); }
            let left = (at - 15.0).min(w - 28.0);
            if remote && on_tv() { stops.push((round_key(key, back, *n), left + 15.0)); }
            lane = lane.child(marker(s, key, r, me, (near(i) >= CLOSE).then_some(size), x.rounds[..*n].iter().all(|r| r.over), remote).absolute(left, 5.0));
        }
        // Under the rounds, or beside the playoffs: who won.
        let won = x.champions.first().filter(|_| !hidden(s)).map(|w| w.name.clone());
        let at = if x.rounds.is_empty() { x.parts.last().filter(|a| won.is_some() && (first..=last).contains(&day_of(a.end))).map(|a| (x_of(day_of(a.end)) + 8.0, 20.0)) } else { here.first().map(|r| (r.2 - 4.0, 54.0)) };
        if let (Some((x, y)), Some(t)) = (at, won) {
            // The far end's words would run off it.
            lane = lane.child(row().absolute(x.min(w - 160.0), y).gap(5.0).items_center().child(icon(&icons::CUP, 14.0).color(c(GOLD))).child(label(t, 12.0, 600.0, c(0xD9D5D0))));
        }
    }
    stops.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    (lane, over, stops)
}

fn across_days(day: i64, first: i64, last: i64, w: f32) -> f32 { ((day - first) as f32 / (last - first) as f32 * w).clamp(0.0, w) }

/// The months' names over a lane.
fn month_names(today: i64, first: i64, last: i64, lead: f32, w: f32) -> Vec<El> {
    (0..).map(|n| month_first(first, n)).take_while(|m| *m < last).map(|m| el().absolute(lead + across_days(m, first, last, w), 7.0).child(label(month_short(m), 13.0, 600.0, c(if m == month_first(today, 0) { INK } else { DIM })))).collect()
}

/// One sport's season along its own months, with today on it.
fn track(s: &State, p: Page, info: &SportInfo, x: &Season) -> Option<El> {
    let g = &s.live;
    let days = x.rounds.iter().map(|r| (r.start, r.end)).chain(x.parts.iter().map(|a| (a.start, a.end)));
    let (from, to) = days.fold((i64::MAX, i64::MIN), |d, x| (d.0.min(x.0), d.1.max(x.1)));
    if from > to { return None; }
    let (first, last) = (month_first(day_of(from), 0), month_first(day_of(to), 1));
    // The rounds' days are at the middle of their marks: the first has room before it.
    let (lead, high) = (if x.rounds.is_empty() { 0.0 } else { 14.0 }, if x.champions.is_empty() || x.rounds.is_empty() || hidden(s) { 58.0 } else { 78.0 });
    let w = p.width - lead;
    let (lane, over, _) = lane(s, &info.key, std::iter::once((g.season_back, x)), (first, last), w, high, 24.0, false);
    let rule = || el().w_full().h(1.0).fill(white(0.12));
    let mut b = col().key("season-track").w(p.width).child(el().w(p.width).h(31.0).children(month_names(g.today(), first, last, lead, w))).child(rule()).child(row().pl(lead).child(lane)).child(rule());
    if (first..last).contains(&g.today()) {
        let at = lead + across_days(g.today(), first, last, w);
        b = b.child(el().absolute(at, 32.0).size(1.5, high).fill(c(0xD0393F)).inert()).child(row().h(26.0).items_center().pl((at - 26.0).clamp(0.0, p.width - 60.0)).child(el().h(22.0).px(9.0).radius(11.0).center().fill(c(0xD0393F)).child(label(t!("Today"), 11.5, 700.0, Color::WHITE))));
    }
    // A round's card hangs over what's under the track.
    let b = if over.is_some() { b.raise() } else { b };
    Some(b.children(over.map(|(r, at)| peek(s, r, info, p.width, lead + at, 32.0, high))))
}

/// Rounds nearer each other than this on their line have no room for more than a dot.
const CLOSE: f32 = 16.0;

/// One round's key on a sport's line.
fn round_key(sport: &str, back: i64, n: usize) -> String { format!("round-at-{sport}-{back}-{n}") }

/// A round on its sport's line: its circuit or its card's number, or a dot where it has neither or no room (`size`), over
/// its day. `focus`: a stop on a TV, for the year view's line; a season's track has the round cards below it instead.
fn marker(s: &State, sport: &str, r: &Round, me: (String, i64, usize), size: Option<f32>, next: bool, focus: bool) -> El {
    let number = r.title.rsplit(' ').next().filter(|n| r.pictured() && n.len() > 1 && n.chars().all(|c| c.is_ascii_digit()));
    let next = next && !r.over;
    let face = size.and_then(|size| if let Some(n) = number { Some(label(n.to_string(), if size < 22.0 { 10.0 } else { 12.5 }, 700.0, c(INK))) } else { circuit(s, r, size) });
    let face = el().size(24.0, 26.0).center().child(face.unwrap_or_else(|| dot(INK, 8.0))).opacity(if r.over { 0.5 } else { 1.0 });
    let day = size.is_some().then(|| label(date_number(day_of(r.end)).to_string(), 11.0, if next { 700.0 } else { 500.0 }, c(if next { INK } else { DIM })));
    let mut b = col().key(round_key(&me.0, me.1, me.2)).role("button").label(r.title.clone()).w(30.0).h(48.0).pt(3.0).gap(2.0).items_center().radius(8.0).child(face).children(day);
    if on_tv() && !focus { return b; }
    let at = me.clone();
    b = b.hover_fill(white(0.14)).press_fill(white(0.22)).on_hover_change(move |s: &mut State, on: bool, _: &mut Tx| {
        // The next one's "on" may come before this one's "off".
        if on { s.live.over = Some(me.clone()); } else if s.live.over.as_ref() == Some(&me) { s.live.over = None; }
    });
    opens(b, sport, (at.1, Some(at.2)), round_key(&at.0, at.1, at.2))
}

/// What a round is, by its place on the line while the pointer is over it.
fn peek(s: &State, r: &Round, info: &SportInfo, width: f32, x: f32, y: f32, lane_h: f32) -> El {
    const W: f32 = 270.0;
    let h = if r.pictured() { 168.0 } else { 84.0 };
    // Over its line, or under one with no room above it.
    let top = if y > h + 4.0 { y - h - 4.0 } else { y + lane_h + 4.0 };
    let won = r.winner.clone().filter(|_| !hidden(s));
    photo_card(s, r, 12.0, col().absolute((x - W / 2.0).clamp(0.0, (width - W).max(0.0)), top).w(W).h(h).px(14.0).py(12.0).radius(12.0)).border(1.0, white(0.22)).inert()
        .child(row().gap(8.0).items_center().child(image(s, info.logo.as_deref(), 26.0, 16.0)).child(label(range(day_of(r.start), day_of(r.end)), 12.5, 500.0, white(0.85)))).child(card_foot(s, r, 17.0, 72.0, won, true))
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
        let b = row().key(format!("year-{}-{}", e.sport, e.from)).role("button").label(e.title.clone()).w(p.width).h(46.0).gap(12.0).items_center().press_fill(white(0.1)).child(el().pin(Some(0.0), Some(0.0), Some(0.0), None).h(1.0).fill(white(0.1)))
            .child(label(date_short(e.to), 13.0, 400.0, c(DIM)).w(52.0)).child(image(s, g.sport_info(e.sport).and_then(|i| i.logo.as_deref()), 26.0, 20.0)).child(label(e.title.clone(), 14.5, 600.0, c(INK)).truncate().shrink());
        out = out.child(entry(s, b, e, format!("year-{}-{}", e.sport, e.from)));
    }
    out
}

impl State {
    /// Asks for what the open round's page has, while it's open: its season, and the rest of it.
    pub(super) fn load_round(&mut self) {
        let Some(at) = self.live.round.as_ref().map(|o| o.at.clone()) else { return };
        self.load_these(vec![(at.0.clone(), at.1)]);
        let clock = self.clock;
        if self.live.round_details.get(&at).is_some_and(|(t, x)| *t == 0.0 || *t == f64::MAX || clock - t < if x.is_some() { 1800.0 } else { 20.0 }) { return; }
        self.live.round_details.entry(at.clone()).or_default().0 = 0.0;
        net::get(&self.handle, &format!("/api/live/round?sport={}&back={}&n={}", at.0, at.1, at.2), move |s, r: Result<RoundDetail, String>, tx| {
            let was = s.live.round_details.remove(&at).and_then(|x| x.1);
            let t = s.clock.max(0.001) - if r.as_ref().is_ok_and(|x| x.partial) { 1790.0 } else { 0.0 };
            s.live.round_details.insert(at, (t, r.ok().or(was)));
            tx.instant();
        });
    }

    /// Back from a round's page to what it was opened from; false with none open.
    pub(super) fn close_round(&mut self, tx: &mut Tx) -> bool {
        let Some(o) = self.live.round.take() else { return false };
        (self.live.span, self.live.only) = (o.from, o.only);
        land(tx, o.key);
        if !on_tv() { tx.scroll_to_instant("page", 0.0, o.y); }
        tx.instant();
        true
    }

    /// Asks for the seasons the page shows that aren't held, or not lately.
    pub(super) fn load_seasons(&mut self) { let all = self.live.seasons_shown(); self.load_these(all); }

    /// The seasons of sports with nothing on this week, for what each has next.
    pub(super) fn load_next_rounds(&mut self) {
        let g = &self.live;
        let all = g.season_sports().filter(|i| !g.busy(&i.key) && g.only.as_ref().is_none_or(|k| *k == i.key)).map(|i| (i.key.clone(), 0)).collect();
        self.load_these(all);
    }

    fn load_these(&mut self, all: Vec<(String, i64)>) {
        let clock = self.clock;
        for key in all {
            // 0: asked for, and not here yet.
            if self.live.seasons.get(&key).is_some_and(|(at, x)| *at == 0.0 || *at == f64::MAX || clock - at < if x.is_some() { 1800.0 } else { 20.0 }) { continue; }
            self.live.seasons.entry(key.clone()).or_default().0 = 0.0;
            net::get(&self.handle, &format!("/api/live/season?sport={}&back={}", key.0, key.1), move |s, r: Result<SeasonFeed, String>, tx| {
                let was = s.live.seasons.remove(&key).and_then(|x| x.1);
                // One with something missing is asked for again in a while.
                let at = s.clock.max(0.001) - if r.as_ref().is_ok_and(|x| x.partial) { 1790.0 } else { 0.0 };
                s.live.seasons.insert(key, (at, r.ok().map(SeasonFeed::read).or(was)));
                tx.instant();
            });
        }
    }
}
