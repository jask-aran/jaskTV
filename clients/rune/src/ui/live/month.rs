//! The Sport tab's Month: a calendar of the followed sports, each day with its games, a day opened under its week. The
//! week ahead comes from the main answer, which knows the ways to watch; the rest of the month is only the schedule.
use super::sport::{game_tile, remote_line, remote_row};
use super::*;
use crate::{t, tf};

/// Months before and after this one the schedule is worth showing for.
const MONTHS: std::ops::RangeInclusive<i64> = -12..=11;

/// What a month not here yet says for itself.
pub(super) fn load_note(held: Option<&(f64, Option<Vec<Event>>)>) -> Option<&'static str> {
    match held { Some((_, Some(_))) => None, Some((at, None)) if *at > 0.0 => Some(t!("Couldn’t load the schedule. Retrying…")), _ => Some(t!("Loading the schedule…")) }
}

impl Guide {
    fn month_events(&self, first: i64) -> &[Event] { self.months.get(&first).and_then(|m| m.1.as_deref()).unwrap_or(&[]) }

    /// A day's events in the month: those of the week ahead with their ways to watch.
    fn month_on<'a>(&'a self, first: i64, day: i64) -> Vec<&'a Event> {
        let only = self.only.as_deref();
        if (self.today()..self.today() + 7).contains(&day) { return self.on(day, only); }
        let mut out: Vec<&Event> = self.month_events(first).iter().filter(|e| e.on_day(day) && self.sport.followed.contains(&e.sport) && only.is_none_or(|k| e.sport == k)).collect();
        out.sort_by_key(|e| (!self.mine(e), e.start));
        out
    }
}

pub(super) fn month_page(s: &State, p: Page) -> El {
    let g = &s.live;
    let (today, first) = (g.today(), month_first(g.today(), g.month));
    let (next, name) = (month_first(today, g.month + 1), month_name(first).0);
    let turn = |key: &'static str, by: i64, face: &'static rune::Icon| {
        let can = MONTHS.contains(&(g.month + by));
        el().key(key).role("button").label(if by < 0 { t!("live.monthBefore") } else { t!("live.monthAfter") }).size(tall(38.0), tall(38.0)).radius(tall(38.0) / 2.0).center().fill(white(0.1)).hover_fill(white(0.18)).press_fill(white(0.26)).opacity(if can { 1.0 } else { 0.35 }).cursor(Cursor::Pointer).child(icon(face, 17.0).color(Color::WHITE))
            .stop().on_choose(move |s: &mut State, tx: &mut Tx| if can { s.live.month += by; s.live.month_day = None; tx.instant(); })
    };
    let head = row().w(p.width).gap(8.0).items_center().child(label(name, if p.phone() { 20.0 } else { 24.0 }, 700.0, c(INK))).child(el().grow(1.0)).children(to_today(s, tall(38.0)))
        .child(turn("month-back", -1, &icons::CHEVRON_LEFT)).child(turn("month-on", 1, &icons::CHEVRON_RIGHT));
    let note = load_note(g.months.get(&first));
    let mut page = col().key(format!("month-page-{first}")).w(p.width).gap(12.0).children(p.phone().then(|| super::sport::phone_spans(s, p))).child(head);
    let day_w = (p.width / 7.0).floor();
    let names = row().w(p.width).children((0..7).map(|n| { let d = weekday(n - 3); let short = weekday_short(n - 3); let one = d.chars().next().map_or("", |c| &d[..c.len_utf8()]); el().w(day_w).px(if p.phone() { 0.0 } else { 10.0 }).child(label(if p.phone() { one } else { short }, 13.0, 600.0, c(DIM)).w_full().align(if p.phone() { Align::Center } else { Align::Start })) }));
    let mut grid = col().w(p.width).child(names.pb(8.0));
    let start = first - (first + 3).rem_euclid(7);
    let open = g.month_day.filter(|d| (first..next).contains(d));
    // A TV shows two weeks at a time: this month starts there at this week.
    let mut week = if p.tv() && first <= today && today < next { today - (today + 3).rem_euclid(7) } else { start };
    remote_row(s, "month-turn".into(), (g.month != 0).then(|| "to-today".into()).into_iter().chain(["month-back".into(), "month-on".into()]).collect(), Some("month-on".into()), None);
    while week < next {
        let days = (week..week + 7).enumerate().filter(|(_, d)| (first..next).contains(d)).map(|(n, d)| (format!("month-{d}"), (n as f32 + 0.5) * day_w)).collect();
        remote_line(s, format!("month-week-{week}"), days, (week..week + 7).contains(&today).then(|| format!("month-{today}")));
        grid = grid.child(el().w_full().h(1.0).fill(white(0.12)))
            .child(row().w_full().items_stretch().children((week..week + 7).map(|d| if (first..next).contains(&d) { cell(s, p, first, d, day_w, open == Some(d)) } else { el().w(day_w) })));
        if let Some(d) = open.filter(|d| !p.phone() && (week..week + 7).contains(d)) { grid = grid.child(day_panel(s, p, first, d)); }
        week += 7;
    }
    page = page.children(note.map(|t| label(t, 14.0, 400.0, c(DIM)))).child(grid);
    if let Some(d) = open.filter(|_| p.phone()) { page = page.child(day_panel(s, p, first, d)); }
    page
}

/// A day: its number, then a line for each sport, or for one sport alone its games' badges.
fn cell(s: &State, p: Page, first: i64, day: i64, w: f32, open: bool) -> El {
    let g = &s.live;
    let (today, phone) = (g.today(), p.phone());
    let all = g.month_on(first, day);
    let number = el().size(26.0, 26.0).radius(13.0).center().fill(if day == today { c(PAPER) } else { white(0.0) }).child(label(date_number(day).to_string(), 14.0, 600.0, if day == today { Color::BLACK } else if all.is_empty() { c(DIM) } else { c(INK) }));
    let mut b = col().key(format!("month-{day}")).role("button").label(tf!("live.dayDate", "day" => weekday(day), "date" => date_long(day))).w(w).radius(10.0).cursor(Cursor::Pointer);
    b = if open { b.fill(c(0x2E2E2E)) } else { b.hover_fill(white(0.07)).press_fill(white(0.14)) };
    // This month's days that are over; one gone back to is all over.
    if day < today && g.month == 0 { b = b.opacity(0.5); }
    let by_sport: Vec<(&SportInfo, Vec<&Event>)> = g.sport.followed.iter().filter_map(|k| {
        let games: Vec<&Event> = all.iter().copied().filter(|e| e.sport == *k).collect();
        (!games.is_empty()).then_some((g.sport_info(k)?, games))
    }).collect();
    let have = all.iter().any(|e| !e.done && e.best().is_some());
    if phone {
        b = b.h(64.0).pt(4.0).gap(4.0).items_center().child(number)
            .child(row().h(14.0).gap(3.0).items_center().children(by_sport.iter().take(2).map(|(i, _)| image(s, i.logo.as_deref(), 16.0, 13.0))).children((by_sport.len() > 2).then(|| label(format!("+{}", by_sport.len() - 2), 10.0, 600.0, c(DIM)))))
            .child(if have { dot(GREEN, 5.0) } else { el().h(5.0) });
    } else {
        b = b.min_h(112.0).px(6.0).py(6.0).gap(5.0).child(row().w_full().items_center().child(number).child(el().grow(1.0)).children(have.then(|| dot(GREEN, 7.0))));
        let room = w - 12.0;
        if let [(info, games)] = by_sport.as_slice() {
            let two = !info.meeting && games.iter().any(|e| e.sides.len() == 2);
            let across = if room > 150.0 { 2 } else { 1 };
            let most = if two { 2 * across } else { 3 };
            let faces: Vec<El> = games.iter().take(most).map(|e| if e.sides.len() == 2 {
                row().h(24.0).gap(4.0).items_center().children(e.sides.iter().map(|x| crest(s, x, 24.0, 22.0)))
            } else { label(short(e, info), 12.0, 600.0, c(INK)).truncate().max_w(room) }).collect();
            let mut faces = faces.into_iter().peekable();
            while faces.peek().is_some() { b = b.child(row().gap(10.0).children(faces.by_ref().take(if two { across } else { 1 }))); }
            if games.len() > most { b = b.child(label(tf!("live.moreCount", "n" => games.len() - most), 12.0, 400.0, c(DIM))); }
        } else {
            for (info, games) in by_sport.iter().take(4) {
                // A followed team's game is named by its badges.
                let words = match games.as_slice() { [e] => short(e, info), all => plural(all.len(), if info.meeting { Count::Session } else if all.iter().all(|e| e.sides.len() == 2) { Count::Game } else { Count::Event }) };
                let mine = games.iter().find(|e| g.mine(e) && e.sides.len() == 2);
                let mut r = row().w_full().h(20.0).gap(7.0).items_center().child(image(s, info.logo.as_deref(), 24.0, 16.0));
                r = match mine { Some(e) => r.children(e.sides.iter().map(|x| crest(s, x, 20.0, 18.0))).children((games.len() > 1).then(|| label(format!("+{}", games.len() - 1), 12.0, 400.0, c(DIM)))), None => r.child(label(words, 12.0, 500.0, c(INK)).truncate().shrink()) };
                b = b.child(r);
            }
            if by_sport.len() > 4 { b = b.child(label(tf!("live.moreCount", "n" => by_sport.len() - 4), 12.0, 400.0, c(DIM))); }
        }
    }
    let any = !all.is_empty();
    b.stop().on_choose(move |s: &mut State, _: &mut Tx| s.live.month_day = if open || !any { None } else { Some(day) })
}

/// What one event is in a word or two: the session of a race weekend, else its title.
fn short(e: &Event, info: &SportInfo) -> String { match &e.session { Some(x) if info.meeting => x.clone(), _ => e.title.clone() } }

/// The open day's games, by sport.
fn day_panel(s: &State, p: Page, first: i64, day: i64) -> El {
    let g = &s.live;
    let all = g.month_on(first, day);
    let inset = if p.phone() { 0.0 } else { 16.0 };
    let w = p.width - 2.0 * inset;
    let across = if p.phone() { 2 } else { ((w + 8.0) / 260.0).floor().max(2.0) as usize };
    let each = ((w - 8.0 * (across - 1) as f32) / across as f32).floor();
    let mut out = col().key("month-panel").w(p.width).px(inset).py(16.0).gap(12.0).radius(12.0).child(heading(weekday(day), Some(date_long(day))));
    if !p.phone() { out = out.fill(c(0x2E2E2E)); }
    for key in &g.sport.followed {
        let games: Vec<&Event> = all.iter().copied().filter(|e| e.sport == *key).collect();
        let Some(info) = g.sport_info(key).filter(|_| !games.is_empty()) else { continue };
        let more = format!("month-{key}");
        let most = if g.more.contains(&more) { games.len() } else { across * 3 };
        out = out.child(row().gap(9.0).items_center().child(image(s, info.logo.as_deref(), 30.0, 20.0)).child(label(info.label.clone(), 14.0, 600.0, c(INK))));
        for line in games[..games.len().min(most)].chunks(across) {
            remote_line(s, format!("month-games-{}", line[0].id), line.iter().enumerate().map(|(n, e)| (format!("game-{}", e.id), inset + (n as f32 + 0.5) * (each + 8.0))).collect(), None);
            out = out.child(row().gap(8.0).items_stretch().children(line.iter().map(|e| game_tile(s, p, e, each, false))));
        }
        if games.len() > most {
            remote_row(s, format!("more-{more}"), vec![format!("more-{more}")], None, None);
            let next = format!("game-{}", games[most].id);
            out = out.child(row().child(pick(format!("more-{more}"), &tf!("live.moreCount", "n" => games.len() - most), false).stop().on_press(move |s: &mut State, tx: &mut Tx| show_more(s, tx, &more, &next))));
        }
    }
    out
}

impl State {
    /// Asks for a month when it isn't held, or not lately.
    pub(super) fn load_month(&mut self, first: i64) {
        let clock = self.clock;
        if self.live.months.get(&first).is_some_and(|(at, m)| if m.is_some() { *at == f64::MAX || clock - at < 900.0 } else { *at == 0.0 || clock - at < 15.0 }) { return; }
        let was = self.live.months.remove(&first).and_then(|m| m.1);
        self.live.months.insert(first, (0.0, was));
        net::get(&self.handle, &format!("/api/live/month?month={}", month_name(first).1), move |s, r: Result<MonthFeed, String>, tx| {
            let at = s.clock.max(0.001);
            let made = r.ok().map(|m| (m.partial, m.events(&s.live.sport.sports, now())));
            // The rest of one that came in part is asked for soon.
            let at = if made.as_ref().is_some_and(|m| m.0) { at - 898.0 } else { at };
            s.live.months.insert(first, (at, made.map(|m| m.1)));
            s.conceal_scores();
            tx.instant();
        });
    }
}
