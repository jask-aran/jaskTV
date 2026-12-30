//! Live TV's Sport tab: the week's games for the sports the account follows, which of its streams show each, a game's
//! own page, a race weekend, and choosing the sports, teams and countries.
use super::*;
use crate::{t, tf, tp};
use crate::prefs::Reminder;

type Ev<'a> = &'a Event;

impl Guide {
    /// Something of this sport is on in the days the page shows.
    pub(super) fn busy(&self, sport: &str) -> bool {
        let today = self.today();
        self.sport.events.iter().any(|e| e.sport == sport && e.last_day() >= today && e.day() < today + 7)
    }
    /// The followed sports as the page's line has them, those with nothing on after the rest, and whether each has something.
    /// Before there's anything at all they're as they were chosen.
    pub(super) fn sports_shown(&self) -> Vec<(&SportInfo, bool)> {
        let any = !self.sport.events.is_empty();
        let mut out: Vec<_> = self.sport.followed.iter().filter_map(|k| self.sport_info(k)).map(|i| (i, !any || self.busy(&i.key))).collect();
        out.sort_by_key(|x| !x.1);
        out
    }
    pub(super) fn today(&self) -> i64 { day_of(self.now) }
    /// The first of the seven days the week shows: today, or as many weeks before or after it as were turned to.
    fn week_first(&self) -> i64 { self.today() + 7 * self.week }
    /// The months those days are in, by their first days.
    pub(super) fn week_months(&self) -> Vec<i64> {
        let mut out = vec![month_first(self.week_first(), 0), month_first(self.week_first() + 6, 0)];
        out.dedup();
        out
    }
    /// A day outside the week ahead, from its month's schedule. One the main answer still has comes from there: that
    /// knows the ways to watch it.
    fn held_on(&self, day: i64) -> Vec<Ev<'_>> {
        let held = self.months.get(&month_first(day, 0)).and_then(|m| m.1.as_deref()).unwrap_or(&[]);
        held.iter().filter(|e| e.on_day(day) && self.sport.followed.contains(&e.sport)).map(|e| self.sport.events.iter().find(|x| x.id == e.id).unwrap_or(e)).collect()
    }
    /// What the week's days have, each once.
    fn week_events(&self) -> Vec<Ev<'_>> {
        if self.week == 0 { return self.sport.events.iter().collect(); }
        let mut seen = std::collections::HashSet::new();
        (self.week_first()..self.week_first() + 7).flat_map(|d| self.held_on(d)).filter(|e| seen.insert(&e.id)).collect()
    }
    fn shown_day(&self) -> i64 { self.day.filter(|d| (self.today()..self.today() + 7).contains(d)).unwrap_or(self.today()) }
    pub(super) fn is_meeting(&self, sport: &str) -> bool { self.sport_info(sport).is_some_and(|s| s.meeting) }

    /// A day's events for a sport (or all): a race weekend and a Test count on each of their days, a game still going
    /// past midnight on today; followed teams first.
    pub(super) fn on(&self, day: i64, only: Option<&str>) -> Vec<Ev<'_>> {
        let today = self.today();
        let all: Vec<Ev> = if (today..today + 7).contains(&day) { self.sport.events.iter().filter(|e| e.on_day(day) || self.live_on(e, day)).collect() } else { self.held_on(day) };
        let mut out: Vec<Ev> = all.into_iter().filter(|e| only.is_none_or(|k| e.sport == k) && !(day > today && e.done)).collect();
        out.sort_by_key(|e| (e.done, !self.live_on(e, day), !self.mine(e), if self.live_on(e, day) && e.best().is_none() { i64::MAX } else { e.start }));
        out
    }

    /// Live, as far as this day's list is concerned: a Test on now is still to come on its later days.
    fn live_on(&self, e: Ev, day: i64) -> bool { e.live && day == self.today() }

    /// The event the panel and a TV's big picture show: the one chosen, else the first live one with a stream, else what's next.
    fn focus<'a>(&'a self, list: &[Ev<'a>]) -> Option<Ev<'a>> {
        self.chosen.as_deref().and_then(|id| list.iter().find(|e| e.id == id).copied())
            .or_else(|| list.iter().find(|e| e.live && e.best().is_some()).copied())
            .or_else(|| list.iter().find(|e| !e.done).copied()).or_else(|| list.first().copied())
    }

    /// Whether a game is the one open in the week.
    pub(super) fn is_open(&self, p: Page, e: Ev) -> bool { opens_in_place(p) && self.span == Span::Week && self.chosen.as_ref() == Some(&e.id) && !self.is_meeting(&e.sport) }

    /// The race weekend on now or next, and its sessions; of a week turned to, the one in it.
    fn weekend(&self, sport: &str, week: i64) -> Vec<Ev<'_>> {
        if week != 0 {
            let all: Vec<Ev> = self.week_events().into_iter().filter(|e| e.sport == sport).collect();
            let Some(last) = all.iter().max_by_key(|e| e.start).map(|e| e.meeting.clone()) else { return vec![] };
            return all.into_iter().filter(|e| e.meeting == last).collect();
        }
        let Some(next) = self.sport.events.iter().filter(|e| e.sport == sport && !e.done).min_by_key(|e| e.start) else { return vec![] };
        self.sport.events.iter().filter(|e| e.sport == sport && e.meeting == next.meeting).collect()
    }
}

/// "NBA, started 9:00 am", "Cricket, 3rd Test, day 1".
fn about(s: &State, e: Ev) -> String {
    let g = &s.live;
    let sport = g.sport_info(&e.sport).map(|i| i.label.clone()).unwrap_or_default();
    let mut parts = vec![sport];
    if e.sport == "cricket" {
        parts.push(match (&e.session, e.days > 1) { (Some(x), true) => x.clone(), _ => e.league.clone() });
        if g.live_on(e, g.shown_day()) && e.days > 1 { parts.push(tf!("live.dayNumber", "n" => day_of(e.start) - e.day() + 1)); }
    } else if let Some(x) = e.session.as_ref().filter(|_| g.is_meeting(&e.sport) || e.sport == "ufc") { parts.push(x.clone()); }
    if e.live && e.days <= 1 && e.sides.len() == 2 && !e.untimed { parts.push(tf!("live.startedAt", "time" => at_time(e))); }
    parts.join(", ")
}

/// Whether the week has room for a game's panel; without, a game opens on its own page.
fn opens_in_place(p: Page) -> bool { p.width >= 820.0 }

/// A game pressed in the week: opened in place where there's room, or closed again.
fn open_in_week(s: &mut State, id: &str, p: Page, tx: &mut Tx) {
    if !opens_in_place(p) { return choose(s, id, p, tx); }
    s.live.more.remove(OTHER_TABLE);
    s.live.more.remove(OPEN_WAYS);
    if s.live.chosen.take().is_none_or(|was| was != id) {
        s.live.chosen = Some(id.to_string());
        s.live.preview = None;
        show_panel(s, tx);
        // A remote goes into the card: OK opens a game, and OK again plays it.
        if let Some(e) = s.live.event(id) { land(tx, panel_start(e).into()); }
    }
}

/// Brings the open game's panel into view. With its numbers and table it can be taller than a window, where its top belongs
/// under the days, not behind them; a remote goes to the end it's at.
fn show_panel(s: &State, tx: &mut Tx) {
    if s.prefs.game_detail && !on_tv() { tx.scroll_key_to("week-panel", live_page_top() + 8.0 + DAY_HEADS); } else { tx.scroll_into_view("week-panel"); }
}

fn choose(s: &mut State, id: &str, p: Page, tx: &mut Tx) {
    s.live.chosen = Some(id.to_string());
    s.live.preview = None;
    if p.beside() { tx.instant(); } else { s.live_view(View::Game(id.to_string()), tx); }
}

pub(super) fn page(s: &State, w: f32, h: f32) -> El {
    let p = Page::of(w);
    let g = &s.live;
    if g.sport.loaded && g.sport.followed.is_empty() {
        // Not to be chosen again on a new device: they're in the account, which is on its way.
        return if s.syncing.settling && !s.syncing.late { scroll_page(p, 18.0).child(blank(p, t!("Getting the sports you follow…"))) } else { nothing_followed(s, p) };
    }
    if let Some(at) = g.round.as_ref() { return super::season::round_page(s, p, at); }
    let gap = if p.phone() { 14.0 } else { 18.0 };
    let mut page = scroll_page(p, gap).children((g.span == Span::Week && !p.phone()).then(|| cover(p, gap))).child(top(s, p));
    // A month and a season are asked for by themselves, and don't wait for this week's games.
    if let Some(words) = waiting(g).filter(|_| g.span == Span::Week || !g.sport.loaded) { return page.child(blank(p, words)); }
    let only = g.only.as_deref();
    if g.span == Span::Season {
        remote_top(s, false);
        return page.child(super::season::season_page(s, p));
    }
    // A phone goes back by the month, but for a race weekend, which has a page: its week is always this one.
    let week = if p.phone() && !only.is_some_and(|k| g.is_meeting(k)) { 0 } else { g.week };
    let weekend = only.filter(|k| g.is_meeting(k)).map(|k| g.weekend(k, week)).unwrap_or_default();
    remote_top(s, g.span == Span::Week && weekend.is_empty() && week == 0);
    if g.span == Span::Month { return page.child(super::month::month_page(s, p)); }
    if !weekend.is_empty() {
        return page.children(p.phone().then(|| phone_spans(s, p))).child(weekend_page(s, p, &weekend));
    }
    if p.phone() { return phone_page(s, p, h); }
    // What a remote or a key reaches stops under the days, which stay put.
    page = page.scroll_margin(live_page_top() + if p.tv() { 16.0 } else { 8.0 } + DAY_HEADS);
    if week != 0 {
        let first = g.week_first();
        let note = g.week_months().iter().find_map(|m| super::month::load_note(g.months.get(m)));
        let empty = (first..first + 7).all(|d| g.on(d, only).is_empty());
        let words = note.map(str::to_string).or_else(|| empty.then(|| tf!("live.nothingFromTo", "from" => date_short(first), "to" => date_short(first + 6))));
        return match words { Some(w) if empty => page.child(blank(p, &w).h(150.0)), _ => page.child(col().w(p.width).child(week_grid(s, p))) };
    }
    if let Some(words) = idle(g) { return page.child(blank(p, &words).h(150.0)).children(after_that(s, p)); }
    let now = now_strip(s, p);
    let dots = now.is_none().then(|| row().w(p.width).pt(12.0).child(el().grow(1.0)).child(key_to_dots()));
    page.child(col().w(p.width).children(now).child(week_grid(s, p)).children(dots).children(after_that(s, p)))
}

/// What the week's green dots say.
fn key_to_dots() -> El { row().gap(7.0).items_center().child(dot(GREEN, 8.0)).child(label(t!("You have a stream"), 13.0, 400.0, c(DIM))) }

/// A sport chosen that has nothing on in the days shown: said once, in place of the empty days.
fn idle(g: &Guide) -> Option<String> {
    let key = g.only.as_deref().filter(|k| !g.busy(k))?;
    Some(tf!("live.sportIdle", "sport" => &g.sport_info(key)?.label))
}

fn span_label(span: Span) -> &'static str { match span { Span::Week => t!("Week"), Span::Month => t!("Month"), Span::Season => t!("Season") } }

/// Week, Month and Season, as one small switch; Week, from another one, is this week again.
fn spans(s: &State) -> El { switch_spans(s, &[("Week", Span::Week), ("Month", Span::Month), ("Season", Span::Season)]) }

/// The same across a phone, under its sports.
pub(super) fn phone_spans(s: &State, p: Page) -> El {
    row().w(p.width).h(40.0).padding(3.0).radius(12.0).items_center().fill(white(0.08)).children([("Week", Span::Week), ("Month", Span::Month), ("Season", Span::Season)].map(|(name, to)| {
        let on = s.live.span == to;
        el().key(format!("sport-span-{name}")).role("tab").label(span_label(to)).checked(on).h_full().grow(1.0).flex_basis(0.0).radius(9.0).center().cursor(Cursor::Pointer).fill(white(if on { 0.2 } else { 0.0 })).press_fill(white(0.28)).child(label(span_label(to), 14.0, 600.0, if on { Color::WHITE } else { c(0xB9B5B0) }))
            .stop().on_choose(move |s: &mut State, tx: &mut Tx| go_span(s, to, tx))
    }))
}

fn go_span(s: &mut State, to: Span, tx: &mut Tx) {
    s.live.span = to;
    s.live.preview = None;
    (s.live.week, s.live.month_day) = (0, None);
    tx.scroll_to_y("page", 0.0);
    tx.instant();
}

/// A phone's page for a sport with nothing on this week: what it has next, and the way to its season.
fn quiet_week(s: &State, p: Page, words: &str) -> El {
    let g = &s.live;
    let info = g.only.as_deref().and_then(|k| g.sport_info(k));
    let next = info.and_then(|i| Some((i, g.next_round(&i.key)?)));
    let season = info.filter(|i| i.season).map(|i| row().child(pick("see-season".into(), &tf!("live.seeSeason", "sport" => &i.label), false).stop().on_press(|s: &mut State, tx: &mut Tx| go_span(s, Span::Season, tx))));
    let page = col().w(p.width).pt(18.0).gap(14.0).child(label(words, 14.5, 400.0, c(DIM)).wrap());
    match next {
        Some((info, (n, r))) => page.child(super::season::next_round(s, p, info, r, (0, n))).children(season),
        None => page.children(season).children(after_that(s, p)),
    }
}

fn switch_spans(s: &State, names: &[(&'static str, Span)]) -> El {
    row().h(36.0).padding(3.0).radius(11.0).items_center().fill(white(0.08)).children(names.iter().copied().map(|(name, to)| {
        let on = s.live.span == to;
        lit(el().key(format!("sport-span-{name}")).role("tab").label(span_label(to)).checked(on).h_full().px(13.0).radius(8.0).center().cursor(Cursor::Pointer).fill(white(if on { 0.2 } else { 0.0 })).hover_fill(white(if on { 0.24 } else { 0.08 })).press_fill(white(0.28))
            .child(lit_ink(label(span_label(to), 13.5, 600.0, if on { Color::WHITE } else { c(0xB9B5B0) }))), on).stop()
            .on_choose(move |s: &mut State, tx: &mut Tx| { s.live.span = to; s.live.preview = None; (s.live.week, s.live.month_day) = (0, None); tx.instant(); })
    }))
}

/// Weeks before and after this one the schedule is worth showing for.
pub(super) const WEEKS: std::ops::RangeInclusive<i64> = -52..=51;

/// The week before and the week after.
fn turns(s: &State) -> El {
    row().gap(6.0).children(to_today(s, tall(36.0))).children([("week-back", -1, &icons::CHEVRON_LEFT, t!("The week before")), ("week-on", 1, &icons::CHEVRON_RIGHT, t!("The week after"))].map(|(key, by, face, name)| {
        let can = WEEKS.contains(&(s.live.week + by));
        el().key(key).role("button").size(tall(36.0), tall(36.0)).radius(tall(36.0) / 2.0).center().fill(white(0.08)).hover_fill(white(0.16)).press_fill(white(0.24)).opacity(if can { 1.0 } else { 0.35 }).cursor(Cursor::Pointer).label(name).help(if on_tv() { "" } else { name })
            .child(icon(face, 16.0).color(Color::WHITE)).stop().on_choose(move |s: &mut State, tx: &mut Tx| {
                if !can { return; }
                s.live.week += by;
                (s.live.chosen, s.live.day, s.live.preview) = (None, None, None);
                tx.scroll_to_y("page", 0.0);
                tx.instant();
            })
    }))
}

/// One of the week's rows for a remote (`nav_grid`), listed in the order the page shows them.
pub(super) fn remote_row(s: &State, line: String, stops: Vec<String>, first: Option<String>, reveal: Option<&str>) {
    if stops.is_empty() || !on_tv() { return; }
    s.nav_rows.borrow_mut().push(crate::nav_grid::Row { line, stops, first, reveal: reveal.map(str::to_string), ..Default::default() });
}
/// The same for a row of the week itself, whose stops have a place across it.
pub(super) fn remote_line(s: &State, line: String, stops: Vec<(String, f32)>, first: Option<String>) {
    if stops.is_empty() || !on_tv() { return; }
    let (stops, at) = stops.into_iter().unzip();
    s.nav_rows.borrow_mut().push(crate::nav_grid::Row { line, stops, at, first, ..Default::default() });
}
/// [`remote_line`] for a line of the week's days. Each stop has the days it's over, from 0, too: `lead` and `day_w` are where
/// the days start and how wide each is.
fn remote_days(s: &State, line: String, (lead, day_w): (f32, f32), stops: Vec<(String, f32, (i64, i64))>, first: Option<String>) {
    let reach = stops.iter().map(|x| (lead + x.2.0 as f32 * day_w, lead + (x.2.1 + 1) as f32 * day_w)).collect();
    remote_line(s, line.clone(), stops.into_iter().map(|x| (x.0, x.1)).collect(), first);
    if let Some(row) = s.nav_rows.borrow_mut().last_mut().filter(|r| r.line == line) { row.reach = reach; }
}

/// The line over the games, and over a week what's on now.
fn remote_top(s: &State, on_now: bool) {
    let g = &s.live;
    // As `top` has them: a stop that isn't there would hold the remote up.
    let sports = g.sports_shown().into_iter().map(|(info, _)| format!("sport-{}", info.key));
    let line = (0..3).map(|i| format!("live-tab-{i}")).chain(["sport-all".to_string()]).chain(sports).chain(["sport-choose".to_string()])
        .chain((g.span == Span::Week && g.week != 0).then(|| "to-today".to_string())).chain((g.span == Span::Week).then_some(["week-back".to_string(), "week-on".to_string()]).into_iter().flatten()).chain(["Week", "Month", "Season"].map(|n| format!("sport-span-{n}"))).collect();
    remote_row(s, "live-tabs".into(), line, None, None);
    if !on_now { return; }
    let now = g.on(g.today(), g.only.as_deref()).into_iter().filter(|e| e.live).flat_map(|e| [Some(format!("now-{}", e.id)), e.best().map(|_| format!("now-play-{}", e.id))]).flatten().collect();
    remote_row(s, "live-now".into(), now, None, Some("live-tab-0"));
}

/// What stands in for the week while it loads, or when it can't.
fn waiting(g: &Guide) -> Option<&'static str> {
    if g.sport.loaded && !(g.sport.events.is_empty() && g.sport.loading) { return None; }
    Some(if g.sport_at > 0.0 && !g.sport.loaded { t!("Couldn’t load the games. Retrying…") } else { t!("Loading this week’s games…") })
}

/// The line over the games: the sports, by their marks, the way to change them, and how much time to show.
fn top(s: &State, p: Page) -> El {
    let g = &s.live;
    let (h, mark) = if p.phone() { (44.0, 27.0) } else if p.tv() { (36.0, 24.0) } else { (38.0, 25.0) };
    let mut list = vec![quiet_pick("sport-all".into(), g.only.is_none(), h, 12.0, vec![lit_ink(label(t!("All"), 14.0, 600.0, c(INK)))]).label(t!("All")).stop().on_choose(|s: &mut State, tx: &mut Tx| { s.live.only = None; tx.instant(); })];
    for (info, busy) in g.sports_shown() {
        let (k, on) = (info.key.clone(), g.only.as_ref() == Some(&info.key));
        // The one chosen, pressed again, is all of them again.
        list.push(pick_sport(s, info, on, busy, h, mark).stop()
            .on_choose(move |s: &mut State, tx: &mut Tx| { s.live.only = (!on).then(|| k.clone()); s.live.chosen = None; s.live.preview = None; tx.instant(); }));
    }
    list.push(quiet_pick("sport-choose".into(), false, h, 0.0, vec![lit_ink(icon(&icons::PLUS, 18.0).color(c(DIM)))]).label(t!("Choose sports")).help(if on_tv() || compact() { "" } else { t!("Choose sports") })
        .stop().on_press(|s: &mut State, tx: &mut Tx| open_choose(s, tx)));
    // Edge to edge: marks swiped away leave at the screen's edge.
    if p.phone() { return row().key("sport-chips").w(p.width + 2.0 * p.inset).ml(-p.inset).scroll_x().gap(2.0).px(p.inset - 2.0).children(list); }
    // More sports than fit go sideways; room for a stop's ring, which the row would cut off.
    let sports = row().key("sport-chips").grow(1.0).shrink().min_w(0.0).scroll_x().gap(2.0).padding(5.0).my(-5.0).ml(-5.0).items_center().children(list);
    let tabs = switch(s).map(|t| row().gap(8.0).items_center().child(t).child(el().size(1.0, 22.0).fill(white(0.2))));
    ends(row().w(p.width).gap(12.0).items_center().children(tabs).child(sports).children((g.span == Span::Week).then(|| turns(s))).child(spans(s)), "live-tab-0".into(), "sport-span-Season".into())
}

fn nothing_followed(s: &State, p: Page) -> El {
    let first = pick("sport-choose".into(), t!("Choose sports"), true);
    let first = if p.tv() { first.stop().autofocus() } else { first.stop() };
    scroll_page(p, 14.0).children(switch(s).map(|t| row().child(t))).child(col().w(p.width).pt(70.0).gap(12.0).items_center()
        .child(label(t!("Pick the sports you follow"), 24.0, 700.0, c(INK)).wrap().align(Align::Center))
        .child(label(t!("Their games show here through the week, with your streams for each."), 15.0, 400.0, c(DIM)).wrap().align(Align::Center).max_w(420.0))
        .child(first.on_press(|s: &mut State, tx: &mut Tx| open_choose(s, tx))))
}

// ---- the week ------------------------------------------------------------------------------------------------------------

/// How tall [`day_heads`] is.
const DAY_HEADS: f32 = 41.0;

/// The width of the sports' names, before the days.
fn lead(p: Page) -> f32 { if p.wide() { 100.0 } else { 78.0 } }

/// The days over a week's games. They stay at the top while the games under them scroll. Today is white with a line under
/// it, as the tab that's open is, and its column a shade lighter.
fn day_heads(s: &State, p: Page) -> El {
    let (today, first) = (s.live.today(), s.live.week_first());
    let day_w = ((p.width - lead(p)) / 7.0).floor();
    // "Sun 27" where a day has no room for "Tomorrow 27 Dec".
    let slim = day_w < 110.0;
    let head = row().w_full().h(DAY_HEADS - 1.0).child(el().w(lead(p))).children((first..first + 7).map(|d| {
        let on = d == today;
        let name = if (day_w < 150.0 && (d - today).abs() > 1) || (slim && !on) { weekday_short(d) } else { day_name(d, today) };
        let date = if slim { date_number(d).to_string() } else { date_short(d) };
        row().w(day_w).h_full().px(10.0).gap(6.0).items_center().fill(white(if on { TODAY_SHADE } else { 0.0 }))
            .child(label(name, 14.0, 700.0, c(if on { INK } else { 0xB0ACA7 }))).child(label(date, 12.0, 400.0, c(DIM)).shrink())
            .children(on.then(|| el().pin(Some(10.0), None, Some(10.0), Some(0.0)).h(2.0).radius(1.0).fill(c(INK))))
    }));
    held_strip(col().key("day-heads").w_full()).sticky_top(live_page_top()).child(head).child(el().w_full().h(1.0).fill(white(0.12)))
}

/// How much lighter today's column is.
const TODAY_SHADE: f32 = 0.045;

/// Seven days across, a band for each sport: every game as its two badges and its time, a race weekend or a Test as a
/// bar over its days. The games you have a stream for sit on a tile with a green dot.
fn week_grid(s: &State, p: Page) -> El {
    let g = &s.live;
    // The first of the days shown.
    let today = g.week_first();
    let events = g.week_events();
    let lead = lead(p);
    let day_w = ((p.width - lead) / 7.0).floor();
    let line = || el().w_full().h(1.0).fill(white(0.12));
    let mut grid = col().w_full().child(day_heads(s, p));
    for key in &g.sport.followed {
        if g.only.as_ref().is_some_and(|k| k != key) { continue; }
        let Some(info) = g.sport_info(key) else { continue };
        // What runs over days: a Test, a race weekend (its sessions as one bar).
        let mut bars: Vec<El> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for e in events.iter().copied().filter(|e| e.sport == *key && (e.days > 1 || info.meeting) && !(e.untimed && !e.live)) {
            if !seen.insert(e.meeting.clone().unwrap_or_else(|| e.id.clone())) { continue; }
            let all: Vec<Ev> = if info.meeting { events.iter().copied().filter(|x| x.meeting == e.meeting && x.sport == *key).collect() } else { vec![e] };
            let (first, last) = (all.iter().map(|x| x.day()).min().unwrap_or(0), all.iter().map(|x| x.last_day()).max().unwrap_or(0));
            if last < today || first >= today + 7 || g.week == 0 && all.iter().all(|x| x.done) { continue; }
            let (from, to) = (first.max(today) - today, last.min(today + 6) - today);
            let e = all.iter().find(|e| e.live).or_else(|| all.iter().filter(|e| !e.done).min_by_key(|e| e.start)).or_else(|| all.iter().max_by_key(|e| e.start)).copied().unwrap_or(e);
            let open = !info.meeting && g.is_open(p, e);
            let key = format!("span-{}", e.meeting.as_deref().unwrap_or(&e.id));
            remote_days(s, key.clone(), (lead, day_w), vec![(key, lead + (from + to + 1) as f32 / 2.0 * day_w, (from, to))], None);
            bars.push(row().key(format!("bar-{}", e.meeting.as_deref().unwrap_or(&e.id))).h(50.0).items_start().pl(from as f32 * day_w + 4.0).child(span_bar(s, e, info, (to - from + 1) as f32 * day_w - 8.0, open)));
            if open { bars.push(week_panel(s, e, day_w * 7.0 - 8.0, (from == 0, to == 6))); }
        }
        let games: Vec<Vec<Ev>> = (0..7).map(|n| g.on(today + n, Some(key)).into_iter().filter(|e| e.days <= 1 && !info.meeting && !(e.untimed && !e.live)).collect()).collect();
        if bars.is_empty() && games.iter().all(|d| d.is_empty()) { continue; }
        // It stays under the days for as long as its games show.
        let name = col().w(lead).pr(14.0).gap(6.0).py(10.0).items_center().sticky_top(live_page_top() + DAY_HEADS)
            .children(info.logo.is_some().then(|| row().child(image(s, info.logo.as_deref(), 44.0, 40.0)))).child(label(info.label.clone(), 14.0, 600.0, c(INK)).wrap().max_lines(2).align(Align::Center));
        let mut band = col().w(p.width - lead);
        if !bars.is_empty() { band = band.child(col().w_full().pt(6.0).pb(if games.iter().all(|d| d.is_empty()) { 6.0 } else { 0.0 }).children(bars)); }
        grid = grid.child(row().w_full().min_h(62.0).items_start().child(name).child(band.children(game_lines(s, p, &games, day_w, key)))).child(line());
    }
    grid
}

/// Some of a day's games on one line of the week, by their places in the day. Upcoming ones that start together go under
/// one time (`Head`), on as many lines as they need (`More`); the rest have their own.
struct Slot { at: std::ops::Range<usize>, kind: Together }
#[derive(Clone, Copy, PartialEq)]
enum Together { Own, Head, More }

fn slots(day: &[Ev], across: usize) -> Vec<Slot> {
    let same = |a: &Ev, b: &Ev| a.start == b.start && [a, b].iter().all(|e| !e.done && !e.live);
    let mut out: Vec<Slot> = Vec::new();
    let mut n = 0;
    while n < day.len() {
        let end = n + day[n..].iter().take_while(|e| same(e, &day[n])).count().max(1);
        if end - n > 1 {
            for (i, from) in (n..end).step_by(across).enumerate() { out.push(Slot { at: from..(from + across).min(end), kind: if i == 0 { Together::Head } else { Together::More } }); }
        } else if let Some(last) = out.last_mut().filter(|x| x.kind == Together::Own && x.at.len() < across) { last.at.end = end; }
        else { out.push(Slot { at: n..end, kind: Together::Own }); }
        n = end;
    }
    out
}

/// How tall a line's games are with their time over them, and without.
const TIMED: f32 = 54.0;
const UNTIMED: f32 = 38.0;
/// Between a day's lines.
const BETWEEN: f32 = 5.0;

/// A sport's games by day, with the open one's panel across the week under it.
fn game_lines(s: &State, p: Page, games: &[Vec<Ev>], day_w: f32, sport: &str) -> Vec<El> {
    // The rest of a day with many show in place when asked for.
    let more = format!("week-{sport}");
    let most = if s.live.more.contains(&more) { usize::MAX } else { 12 };
    let today = s.live.week_first();
    let now = s.live.week == 0;
    let across = if day_w >= 128.0 { 2 } else { 1 };
    let cell_w = if across == 2 { (day_w - 13.0) / 2.0 } else { day_w - 8.0 };
    let shade = |n: usize| white(if n == 0 && now { TODAY_SHADE } else { 0.0 });
    let slots: Vec<Vec<Slot>> = games.iter().map(|d| slots(&d[..d.len().min(most)], across)).collect();
    let lines = slots.iter().map(Vec::len).max().unwrap_or(0);
    // Each day runs down at its own pace, so that games at one time stay together. Where one of its games is open they
    // all stop, for its panel, and go on under it.
    let high = |x: &Slot| if x.kind == Together::More { UNTIMED } else { TIMED };
    let foot = |n: usize, k: usize| slots[n][..=k].iter().map(high).sum::<f32>() + BETWEEN * k as f32;
    let open = games.iter().enumerate().find_map(|(n, d)| slots[n].iter().enumerate().find_map(|(k, x)| d[x.at.clone()].iter().position(|e| s.live.is_open(p, e)).map(|i| (n, k, i, d[x.at.start + i]))));
    let cut = open.map(|(n, k, ..)| foot(n, k));
    let stop: Vec<usize> = (0..games.len()).map(|n| match (open, cut) {
        (Some((day, k, ..)), Some(_)) if day == n => k + 1,
        // One that's as good as level with the open one stays beside it.
        (_, Some(cut)) => (0..slots[n].len()).take_while(|k| foot(n, *k) <= cut + UNTIMED / 2.0).count(),
        _ => slots[n].len(),
    }).collect();
    let end = (0..games.len()).filter(|n| stop[*n] > 0).map(|n| foot(n, stop[n] - 1)).fold(0.0, f32::max);
    let part = |key: &str, from: &dyn Fn(usize) -> std::ops::Range<usize>, (above, below): (f32, f32)| {
        // A remote goes across the days by how far down each its games are.
        for l in 0..(0..games.len()).map(|n| from(n).len()).max().unwrap_or(0) {
            let here = |n: usize| from(n).nth(l).map_or(0..0, |k| slots[n][k].at.clone());
            let cells: Vec<(Ev, f32, i64)> = games.iter().enumerate().flat_map(|(n, d)| d[here(n)].iter().enumerate().map(move |(i, e)| (*e, n as f32 * day_w + 4.0 + i as f32 * (cell_w + 5.0) + cell_w / 2.0, n as i64))).collect();
            let first = cells.iter().find(|x| !x.0.done).map(|x| format!("cell-{}", x.0.id));
            let lead = p.width - 7.0 * day_w;
            remote_days(s, format!("line-{sport}-{key}-{l}"), (lead, day_w), cells.into_iter().map(|(e, x, n)| (format!("cell-{}", e.id), lead + x, (n, n))).collect(), first);
        }
        row().key(format!("line-{sport}-{key}")).w_full().items_stretch().children(games.iter().enumerate().map(|(n, d)| {
            col().w(day_w).px(4.0).pt(above).pb(below).gap(BETWEEN).fill(shade(n)).children(from(n).map(|k| {
                let x = &slots[n][k];
                let own = x.kind == Together::Own;
                let head = (x.kind == Together::Head).then(|| together(d[x.at.start], &d[x.at.start..], x.at.len() as f32 * (cell_w + 5.0) - 5.0));
                let h = if x.kind == Together::Head { TIMED - 16.0 } else { high(x) };
                col().children(head).child(row().items_start().gap(5.0).children(d[x.at.clone()].iter().map(|e| {
                    let on = open.is_some_and(|o| o.3.id == e.id);
                    // The open game's cell reaches down to its panel.
                    game_cell(s, e, cell_w, on, own).h(if on { h + end - foot(n, k) } else { h })
                })))
            }))
        }))
    };
    let mut out = Vec::new();
    if lines > 0 { out.push(part("top", &|n| 0..stop[n], (8.0, if open.is_some() { 0.0 } else { 8.0 }))); }
    if let Some((n, _, i, e)) = open {
        out.push(week_panel(s, e, day_w * 7.0 - 8.0, (n == 0 && i == 0, n == 6 && i + 1 == across)));
        if (0..games.len()).any(|n| stop[n] < slots[n].len()) { out.push(part("rest", &|n| stop[n]..slots[n].len(), (0.0, 8.0))); }
    }
    if games.iter().any(|d| d.len() > most) {
        remote_line(s, format!("line-{sport}-more"), games.iter().enumerate().filter(|(_, d)| d.len() > most).map(|(n, _)| (format!("cell-more-{sport}-{}", today + n as i64), p.width - 7.0 * day_w + (n as f32 + 0.5) * day_w)).collect(), None);
        out.push(row().w_full().pb(8.0).children(games.iter().enumerate().map(|(n, d)| {
            let day = today + n as i64;
            let (k, next) = (more.clone(), d.get(most).map(|e| format!("cell-{}", e.id)).unwrap_or_default());
            let more_words = tf!("live.moreCount", "n" => d.len() - most);
            el().w(day_w).px(4.0).children((d.len() > most).then(|| el().key(format!("cell-more-{sport}-{day}")).role("button").label(more_words.clone()).w_full().h(28.0).radius(8.0).center().hover_fill(white(0.1)).cursor(Cursor::Pointer).child(label(more_words, 12.0, 600.0, c(DIM)))
                .stop().on_press(move |s: &mut State, tx: &mut Tx| show_more(s, tx, &k, &next))))
        })));
    }
    out
}

/// The fill of the open game's cell and its panel, one shape.
const OPEN_FILL: u32 = 0x2E2E2E;

/// The week's open game, under the line it's in. Slim, it's the score and where to watch; "More detail" (kept for the
/// next games too) makes it three columns of one height: the score over a picture of where it's
/// played, the numbers behind it, and the league table; then where to watch it, across the card, as many lines as it
/// has streams. `flush`: its game's cell is at the left or right end of the line, so that corner carries straight on.
fn week_panel(s: &State, e: Ev, w: f32, flush: (bool, bool)) -> El {
    let g = &s.live;
    let note = if e.live || e.untimed || e.done { about(s, e) } else {
        let day = day_of(e.start);
        let when = match day - g.today() { 0 => t!("live.todayLower").to_owned(), 1 => t!("live.tomorrowLower").to_owned(), _ => weekday(day).to_owned() };
        tf!("live.gameWhen", "about" => about(s, e), "when" => when, "time" => at_time(e), "starts" => "")
    };
    let table = g.sport_info(&e.sport).is_some_and(|i| i.teams);
    let full = table && s.prefs.game_detail;
    remote_panel(s, e, w - 32.0, full);
    let record = e.best().and_then(|way| way.keys.first()).map(|key| {
        let (source, stream) = crate::recordings::stream_parts(key);
        crate::ui::recordings::game_button(s, "rec-game", &e.title, source, stream, "", e.start, e.start.saturating_add(3 * HOUR))
    });
    let head = row().w_full().min_h(36.0).gap(12.0).items_center().child(label(e.title.clone(), 17.0, 700.0, c(INK)).wrap().min_w(0.0).shrink())
        .children(if e.live { Some(tag(t!("Live"), 0xC9323A, Color::WHITE)) } else if e.done { Some(tag(t!("Ended"), 0xEFECE6, Color::BLACK)) } else { None }).child(label(note, 13.0, 400.0, c(DIM)).wrap().min_w(0.0).shrink()).child(el().grow(1.0))
        .children(record)
        .children(table.then(|| lit(row().key("week-panel-more").role("button").label(if full { t!("Less") } else { t!("More detail") }).h(32.0).pl(14.0).pr(10.0).gap(6.0).radius(16.0).items_center().fill(white(0.1)).hover_fill(white(0.18)).press_fill(white(0.26)).cursor(Cursor::Pointer)
            .child(lit_ink(label(if full { t!("Less") } else { t!("More detail") }, 13.0, 600.0, c(INK)))).child(lit_ink(icon(if full { &icons::CHEVRON_UP } else { &icons::CHEVRON_DOWN }, 14.0).color(c(INK)))), false).stop().on_press(flip_detail)))
        // A remote has Back, and OK on the game.
        .children((!on_tv()).then(|| el().key("week-panel-close").role("button").label(t!("Close")).size(36.0, 36.0).radius(18.0).center().hover_fill(white(0.14)).press_fill(white(0.24)).cursor(Cursor::Pointer).help(t!("Close")).child(icon(&icons::CLOSE, 16.0).color(white(0.8)))
            .stop().on_press(|s: &mut State| s.live.chosen = None)));
    let inside = w - 32.0;
    let (left_w, table_w) = if w > 1250.0 { (340.0, 330.0) } else { (280.0, 264.0) };
    let shell = || col().w(w).px(16.0).pt(8.0).pb(16.0).gap(10.0).corners([if flush.0 { 0.0 } else { 12.0 }, if flush.1 { 0.0 } else { 12.0 }, 12.0, 12.0]).fill(c(OPEN_FILL));
    let whole = |body: El| el().key("week-panel").w_full().px(4.0).pb(8.0).child(body);
    if !full {
        let (left_w, room) = (slim_left(inside), slim_room(inside));
        let mut card = score_card(s, e, left_w, false);
        if table && !on_tv() { card = card.key("week-panel-score").role("button").label(e.title.clone()).cursor(Cursor::Pointer).stop().on_press(flip_detail); }
        let lines = e.sides.iter().any(|x| !x.lines.is_empty());
        let mut side = col().w(room).gap(10.0);
        // One that's over has how it went; any other, how each side has been going; then where to watch.
        if !e.done { side = side.children(outlook(s, e, room)); }
        if e.done && (lines || !e.leaders.is_empty()) {
            let both = lines && !e.leaders.is_empty();
            let gap = if room < 640.0 { 20.0 } else { 32.0 };
            let each = if !both { room.min(460.0) } else if room < 640.0 { 176.0 } else { ((room - gap) / 2.0).floor() };
            let rest = if both { room - gap - each } else { each };
            side = side.child(row().w(room).gap(gap).pt(6.0).items_start().children(lines.then(|| col().w(each).child(periods_view(e, each)))).children((!e.leaders.is_empty()).then(|| col().w(rest).pt(4.0).child(leaders_view(e, rest)))));
        }
        if !e.done || !e.ways.is_empty() || !lines && e.leaders.is_empty() { side = side.child(where_to(s, e, room, true)); }
        return whole(shell().child(head).child(row().w(inside).gap(20.0).items_stretch().child(card).child(side)));
    }
    let room = inside - left_w - 24.0 - table_w - 24.0;
    // Where the middle would be too thin for names, the numbers have a line of their own.
    let below = room < 330.0;
    let watch = !(e.done && e.ways.is_empty());
    // Then nothing but the score stands beside the whole table, so where to watch goes under it. A remote's lines are as they were.
    let beside = below && watch && !on_tv();
    let score = score_card(s, e, left_w, true);
    let mut cols = row().w(inside).gap(24.0).items_stretch().child(if beside { col().w(left_w).gap(16.0).child(score).child(where_to(s, e, left_w, true)) } else { score });
    let told = facts(s, e, if below { inside } else { room });
    let mut under = None;
    let table_w = if below { inside - left_w - 24.0 } else { table_w };
    if below { under = told; } else { cols = cols.child(col().w(room).children(told)); }
    cols = cols.child(col().w(table_w).child(standings(s, e, table_w)));
    let mut body = shell().child(head).child(cols).children(under.map(|x| el().pt(4.0).child(x)));
    if watch && !beside { body = body.child(el().w_full().h(1.0).fill(white(0.1))).child(where_to(s, e, inside, false)); }
    whole(body)
}

/// Opens or folds the open game's numbers and table, for the games opened after it too.
fn flip_detail(s: &mut State, tx: &mut Tx) {
    s.prefs.game_detail = !s.prefs.game_detail;
    s.prefs.save();
    show_panel(s, tx);
    // Of a card taller than the screen, the end the remote is at.
    land(tx, "week-panel-more".into());
}

/// While scores are hidden: this one, asked for.
fn show_score(e: Ev) -> Option<El> {
    e.secret.as_ref()?;
    let id = e.id.clone();
    Some(pick("show-score".into(), t!("Show score"), false).h(32.0).stop().on_press(move |s: &mut State, tx: &mut Tx| {
        s.live.revealed.insert(id.clone());
        s.conceal_scores();
        // The button goes with the press.
        let next = if s.live.view == View::Sport { "week-panel-more" } else { s.live.event(&id).map_or("live-back", landing) };
        land(tx, next.into());
        tx.instant();
    }))
}

/// The badges and score, the score by period and the best players, down a picture of where it's played. One still to
/// come has its time and the reminders; a preview takes the badges' place. Not `full`, only the badges, and the periods
/// of one being played.
fn score_card(s: &State, e: Ev, w: f32, full: bool) -> El {
    let inside = w - 32.0;
    let lines = e.sides.iter().any(|x| !x.lines.is_empty());
    let top = match super::preview::screen(s, e, inside, inside * 9.0 / 16.0) {
        Some(x) => x,
        None => {
            let mut mid = col().center().gap(4.0).shrink();
            match e.score().filter(|_| e.live || e.done) {
                Some(x) => {
                    // Between two badges, in a narrow card there is little room for "169/7–72/3".
                    let size = match (x.chars().count(), w < 260.0) { (0..=7, false) => 32.0, (0..=7, true) => 26.0, (8..=10, false) => 24.0, (_, false) => 18.0, _ => 15.0 };
                    mid = mid.child(label(x, size, 800.0, Color::WHITE)).children(e.detail_long.clone().or(e.detail.clone()).map(|d| label(d, 12.5, 600.0, white(0.9)).wrap().max_lines(2).align(Align::Center).max_w(inside - 150.0)));
                }
                None => mid = mid.child(label(when(e, e.live).0, 20.0, 700.0, Color::WHITE)),
            }
            if e.sides.len() == 2 {
                // The time needs room between them in a narrow card.
                let big = if w < 260.0 { 54.0 } else { 66.0 };
                let badge = |i: usize| crest(s, &e.sides[i], big, big).opacity(if lost(e, i) { 0.4 } else { 1.0 });
                row().w_full().items_center().justify_between().child(badge(0)).child(mid).child(badge(1))
            } else { row().w_full().justify_center().child(mid) }
        }
    };
    let mut parts = vec![top];
    parts.extend(show_score(e).map(|b| row().child(b)));
    if lines && (full || e.live) { parts.push(periods_view(e, inside)); }
    if full && !e.leaders.is_empty() { parts.push(leaders_view(e, inside)); }
    parts.extend(super::preview::button(s, e).map(|b| row().child(b)));
    if full { parts.extend(reminders(s, e)); } else if !(e.live || e.done || e.untimed || e.all_day) { parts.push(remind_line(s, e, w >= 260.0)); }
    // Alone in a card beside a taller list, the badges sit in its middle.
    let alone = parts.len() == 1;
    backing(s, el().w(w).radius(10.0).clip_rounded(10.0), e).child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(black(0.25)).inert())
        .child({ let b = col().w(w).h_full().min_h(if full { 0.0 } else { 118.0 }).padding(16.0).gap(18.0).children(parts); if alone { b.justify_center() } else { b.justify_between() } })
}

/// In `Guide::more` when the slim card shows every stream.
const OPEN_WAYS: &str = "week-panel-ways";

/// Every channel and stream for a game, small, and the networks the account hasn't got; `slim`, two lines of them until
/// asked for the rest.
fn where_to(s: &State, e: Ev, w: f32, slim: bool) -> El {
    let best = e.best();
    let list: Vec<&Way> = best.into_iter().chain(e.shown().into_iter().filter(|w| best.is_none_or(|b| !std::ptr::eq(b, *w)))).collect();
    let (across, most) = ways_across(s, e, w, slim);
    let dead: Vec<String> = e.ways.iter().filter(|w| w.checked == Some(false) && !list.iter().any(|x| std::ptr::eq(*x, *w))).map(way_name).collect();
    let notes = [(t!("Nothing on"), if e.done { vec![] } else { dead }), (t!("Not in your playlist"), if e.done { vec![] } else { e.elsewhere.clone() })];
    let notes: Vec<String> = notes.into_iter().filter(|x| !x.1.is_empty()).map(|(what, names)| tf!("live.noteLine", "what" => what, "names" => names.join(", "))).collect();
    let missing = (!notes.is_empty()).then(|| label(notes.join("  ·  "), 12.0, 400.0, c(DIM)));
    let mut out = col().w(w).gap(7.0);
    out = if list.is_empty() || best.is_none() && !e.done { out.child(label(nowhere(e), 13.0, 400.0, c(DIM)).wrap()).children(missing.map(|m| m.wrap().max_lines(2))) } else {
        let all = choices(e).map(|n| {
            let words = tf!("live.allStreams", "n" => n);
            let id = e.id.clone();
            lit(el().key("ways-streams").role("button").label(words.clone()).h(22.0).px(10.0).radius(11.0).center().cursor(Cursor::Pointer).fill(white(0.1)).hover_fill(white(0.18)).press_fill(white(0.26)), false)
                .child(lit_ink(label(words, 11.5, 600.0, c(INK)))).stop().on_press(move |s: &mut State, tx: &mut Tx| choose_from(s, &id, tx))
        });
        out.child(row().w(w).gap(14.0).items_center().child(label(if e.done { t!("Replays") } else { t!("Where to watch") }, 13.0, 700.0, c(INK)).wrap().min_w(0.0)).children(all).children(missing.map(|m| m.wrap().min_w(0.0).shrink())))
    };
    let mut tiles: Vec<El> = list[..most].iter().enumerate().map(|(n, x)| way_tile(s, e, x, n == 0 && best.is_some(), n, WAY_W)).collect();
    if most < list.len() {
        tiles.push(lit(row().key("ways-more").role("button").label(tf!("live.moreCount", "n" => list.len() - most)).w(WAY_W).h(36.0).radius(8.0).center().cursor(Cursor::Pointer).fill(c(ROW_FILL)).hover_fill(c(0x303030)).press_fill(c(0x3A3A3A)).child(lit_ink(label(tf!("live.moreCount", "n" => list.len() - most), 12.5, 600.0, c(INK)))), false)
            .stop().on_press(move |s: &mut State, tx: &mut Tx| show_more(s, tx, OPEN_WAYS, &format!("way-{most}"))));
    }
    let mut tiles = tiles.into_iter().peekable();
    while tiles.peek().is_some() { out = out.child(row().gap(7.0).children(tiles.by_ref().take(across))); }
    out
}

const WAY_W: f32 = 166.0;
/// How many ways to watch fit side by side, and how many are shown: two lines of them in a slim card.
fn ways_across(s: &State, e: Ev, w: f32, slim: bool) -> (usize, usize) {
    let across = ((w + 7.0) / (WAY_W + 7.0)).floor().max(1.0) as usize;
    let ways = e.shown().len();
    (across, if slim && ways > 2 * across && !s.live.more.contains(OPEN_WAYS) { 2 * across - 1 } else { ways })
}

/// The open game's card for a remote, from its top: More detail, the table's two sides, then the reminders and the ways
/// to watch, which stand beside each other in a slim card. It's entered at the best way to watch.
fn remote_panel(s: &State, e: Ev, inside: f32, full: bool) {
    if !on_tv() { return; }
    let line = |n: &str| format!("panel-{n}-{}", e.id);
    let teams = s.live.sport_info(&e.sport).is_some_and(|i| i.teams);
    let card = Some("week-panel");
    if teams { remote_row(s, line("more"), vec!["week-panel-more".into()], None, card); }
    if full && table_sides(s, e).is_some() { remote_row(s, line("table"), vec!["standings-0".into(), "standings-1".into()], None, card); }
    let mut left: Vec<String> = Vec::new();
    if e.secret.is_some() { left.push("show-score".into()); }
    if super::preview::offered(e) { left.push("preview".into()); }
    if !(e.live || e.done || e.untimed || e.all_day) {
        left.push("remind".into());
        left.extend(e.sides.iter().filter(|x| teams && !x.id.is_empty()).map(|x| format!("remind-{}", x.id)));
    }
    let shown = if full { !(e.done && e.ways.is_empty()) } else { !e.done || !e.ways.is_empty() };
    let (across, most) = ways_across(s, e, if full { inside } else { slim_room(inside) }, !full);
    let mut ways: Vec<String> = if shown { (0..most).map(|n| format!("way-{n}")).collect() } else { vec![] };
    if shown && most < e.shown().len() { ways.push("ways-more".into()); }
    if shown && (e.done || e.best().is_some()) && choices(e).is_some() { remote_row(s, line("streams"), vec!["ways-streams".into()], None, card); }
    let mut lines: Vec<Vec<String>> = ways.chunks(across).map(<[String]>::to_vec).collect();
    if full { remote_row(s, line("remind"), left, None, card); }
    else if lines.is_empty() { lines.push(left); } else { lines[0].splice(0..0, left); }
    for (n, stops) in lines.into_iter().enumerate() {
        let first = stops.iter().find(|k| k.starts_with("way")).cloned();
        remote_row(s, line(&format!("ways-{n}")), stops, first, card);
    }
}

/// Where a remote starts in the open game's card.
fn panel_start(e: Ev) -> &'static str {
    match landing(e) { "remind" => "remind", "way-0" => "way-0", _ if !e.ways.is_empty() => "way-0", _ => "week-panel-more" }
}

/// What a slim card has beside its picture.
fn slim_room(inside: f32) -> f32 { inside - slim_left(inside) - 20.0 }
/// In a narrow window the names need the width more than the picture does.
fn slim_left(inside: f32) -> f32 { if inside < 900.0 { 236.0 } else if inside > 1218.0 { 340.0 } else { 280.0 } }

/// The two sides' tables, where they aren't in one.
fn table_sides(s: &State, e: Ev) -> Option<(usize, usize)> {
    let tables = s.live.tables.get(&e.sport)?.1.as_ref()?;
    let of = |i: usize| e.sides.get(i).and_then(|x| tables.iter().position(|t| t.teams.iter().any(|r| r.0.id == x.id)));
    of(0).zip(of(1)).filter(|(a, b)| a != b)
}

/// A way to watch, small: its logo and name, over how many streams it has. A green dot for having it, or while the game
/// is being played, a red one and "Live". Which countries it's from shows on hover.
fn way_tile(s: &State, e: Ev, w: &Way, first: bool, n: usize, each: f32) -> El {
    let (offer, key) = (offer_way(e, w), format!("way-{n}"));
    // On a TV white is where the remote is, so the best one is first, not white.
    let first = first && !on_tv();
    let (ink, dim) = if first { (Color::BLACK, black(0.6)) } else { (c(INK), c(DIM)) };
    let on_now = e.live && !w.replay;
    let (mark, red) = if first { (0x1E8E5A, 0xC9323A) } else { (GREEN, 0xFF5A62) };
    let off = w.checked == Some(false) && w.stations.is_empty();
    let on_now = on_now && !off;
    let mark = if off { 0x8A8A8A } else { mark };
    let count = if off { t!("Nothing on right now").to_owned() } else if w.stations.is_empty() { plural(w.count.max(1), Count::Stream) } else { t!("Choose city").to_owned() };
    let sharpest = super::super::quality(w.quality);
    let more: Vec<String> = [Some(way_name(w)), Some(way_sub(w)).filter(|x| !x.is_empty())].into_iter().flatten().collect();
    let tile = lit(row().key(format!("way-{n}")).role("button").label(more.join(", ")).w(each).h(36.0).pl(5.0).pr(9.0).gap(8.0).radius(8.0).items_center().cursor(Cursor::Pointer).help(more.join(", "))
        .fill(if first { c(PAPER) } else { c(ROW_FILL) }).hover_fill(if first { Color::WHITE } else { c(0x303030) }).press_fill(if first { c(0xD9D6D1) } else { c(0x3A3A3A) })
        .child(way_plate(s, e, w, 38.0, 26.0))
        .child(col().grow(1.0).shrink().gap(1.0).child(row().w_full().gap(5.0).items_center().child(lit_ink(label(way_name(w), 12.5, 600.0, ink).wrap().min_w(0.0).grow(1.0).shrink())).children(sharpest.map(|q| lit_ink(label(q, 10.5, 700.0, dim)))))
            .child(row().gap(5.0).items_center().child(dot(if on_now { red } else { mark }, 6.0)).children(on_now.then(|| label(t!("Live"), 10.5, 700.0, c(red)))).child(lit_ink(label(count, 10.5, 500.0, dim).wrap().min_w(0.0))))), false)
        .stop();
    holds(presses(tile, offer.clone(), !w.stations.is_empty()), &key, offer)
}

/// Each side in short: its record and place, its last games before this one (latest first), and who is out; then how the
/// two have done against each other this season.
fn outlook(s: &State, e: Ev, w: f32) -> Option<El> {
    if e.sides.len() != 2 || !s.live.sport_info(&e.sport).is_some_and(|i| i.teams) { return None; }
    let d = match s.live.details.get(&e.id) {
        Some((_, Some(d))) => Some(d),
        Some((at, None)) if *at > 0.0 => None,
        // The room it will need, so the card doesn't move when it comes.
        _ => return Some(col().key("outlook").w(w).h(84.0).child(label(t!("Loading the game…"), 13.0, 400.0, c(DIM)))),
    };
    let each = ((w - 24.0) / 2.0).floor();
    let sides: Vec<El> = e.sides.iter().map(|club| {
        let mut out = col().w(each).gap(7.0).child(row().w_full().min_h(20.0).gap(7.0).items_center().child(crest(s, club, 20.0, 18.0)).child(label(club.short.clone(), 13.0, 700.0, c(INK)).wrap().min_w(0.0))
            .children(placing(s, e, club).map(|p| label(p, 12.0, 400.0, c(DIM)).truncate().shrink())));
        let Some(d) = d.and_then(|d| d.sides.iter().find(|x| x.id == club.id)) else { return out };
        if !d.form.is_empty() {
            let cell = (each / 5.0).floor();
            out = out.child(row().w_full().children(d.form.iter().take(5).map(|g| {
                let fill = match g.result.as_str() { "W" => 0x1F6B45, "L" => 0x6B2529, _ => 0x4A4A4A };
                col().w(cell).gap(3.0).help(if g.away { tf!("live.pastAway", "score" => &g.score, "opponent" => &g.opponent) } else { tf!("live.pastHome", "score" => &g.score, "opponent" => &g.opponent) })
                    .child(row().gap(5.0).items_center().child(el().size(18.0, 18.0).radius(5.0).center().fill(c(fill)).child(label(g.result.clone(), 10.5, 700.0, Color::WHITE))).child(image(s, g.logo.as_deref(), 18.0, 18.0)))
                    .children((cell >= 56.0).then(|| label(g.score.split(' ').next().unwrap_or("").to_string(), 11.0, 500.0, white(0.7))))
            })));
        }
        for (what, ink, list) in [(t!("Out"), c(RED_TEXT), d.out.iter().filter(|x| x[1] == "Out").collect::<Vec<_>>()), (t!("Doubtful"), c(DIM), d.out.iter().filter(|x| x[1] != "Out").collect())] {
            if list.is_empty() { continue; }
            let names = list.iter().map(|x| x[0].as_str()).collect::<Vec<_>>().join(", ");
            out = out.child(row().w_full().gap(6.0).items_center().child(label(what, 11.5, 600.0, ink)).child(label(names, 12.0, 400.0, white(0.8)).truncate().grow(1.0).shrink()));
        }
        out
    }).collect();
    let met = d.and_then(|d| met(e, d)).map(|t| label(t, 12.0, 400.0, c(DIM)).truncate());
    Some(col().key("outlook").w(w).gap(7.0).pb(4.0).child(row().w(w).gap(24.0).items_start().children(sides)).children(met))
}

/// "Against each other this season: Grizzlies 115–97 on 26 Nov", or that they haven't met yet.
fn met(e: Ev, d: &GameDetail) -> Option<String> {
    if d.meetings < 2 { return None; }
    if d.met.is_empty() { return Some(tf!("live.firstMeeting", "n" => d.meetings)); }
    let name = |id: &str| e.sides.iter().find(|x| x.id == id).map(|x| x.short.clone());
    let all: Vec<String> = d.met.iter().take(3).filter_map(|m| { let [a, b] = &m.scores[..] else { return None }; Some(tf!("live.metScore", "name" => name(&a.0)?, "a" => &a.1, "b" => &b.1, "date" => date_short(day_of(m.at)))) }).collect();
    (!all.is_empty()).then(|| tf!("live.metList", "list" => all.join(", ")))
}

/// A side's record and where it stands: "17-13, 8th in West".
fn placing(s: &State, e: Ev, club: &Club) -> Option<String> {
    let tables = s.live.tables.get(&e.sport)?.1.as_ref()?;
    let (t, n) = tables.iter().find_map(|t| Some((t, t.teams.iter().position(|r| r.0.id == club.id)?)))?;
    let n = n + 1;
    let ordinal = crate::i18n::format_args(crate::i18n::Key::named(crate::i18n::KEYS, "live.ordinal"), &[("n", crate::i18n::Arg::Int(n as i64))]);
    let values = &t.teams[n - 1].1;
    let record = (t.columns.len() > 1 && t.columns[0] == "W" && t.columns[1] == "L" && values.len() > 1).then(|| format!("{}-{}, ", values[0], values[1])).unwrap_or_default();
    let place = if tables.len() > 1 { let name = t.name.strip_suffix(" Conference").unwrap_or(&t.name); tf!("live.placeIn", "rank" => ordinal, "group" => name.strip_suffix("ern").unwrap_or(name)) } else { ordinal };
    Some(tf!("live.placing", "record" => record, "place" => place))
}

/// The numbers behind a game, a side to each half: the players' box score, or before it starts how each has been going
/// and who is out; then how the two compare. None where the schedule has no more than the score.
fn facts(s: &State, e: Ev, w: f32) -> Option<El> {
    // The box score says who won.
    if e.sides.len() != 2 || e.secret.is_some() { return None; }
    let d = match s.live.details.get(&e.id) {
        Some((_, Some(d))) => d,
        Some((at, None)) if *at > 0.0 => return None,
        _ if !s.live.sport_info(&e.sport).is_some_and(|i| i.teams) => return None,
        _ => return Some(label(t!("Loading the game…"), 13.0, 400.0, c(DIM))),
    };
    let sides: Vec<&GameSide> = e.sides.iter().filter_map(|x| d.sides.iter().find(|y| y.id == x.id)).collect();
    let [a, b] = sides[..] else { return None };
    if [a, b].iter().all(|x| x.players.is_empty() && x.form.is_empty() && x.out.is_empty() && x.stats.is_empty()) { return None; }
    let each = ((w - 24.0) / 2.0).floor();
    let halves = row().w(w).gap(24.0).items_start().children([a, b].iter().zip(&e.sides).map(|(d, club)| half(s, e, club, d, each)));
    let mut out = col().w(w).gap(14.0).child(halves);
    let both: Vec<(&str, &str, &str)> = a.stats.iter().filter_map(|x| Some((x[0].as_str(), x[1].as_str(), b.stats.iter().find(|y| y[0] == x[0])?[1].as_str()))).collect();
    if !both.is_empty() {
        let across = (w / 92.0).floor().clamp(3.0, 5.0) as usize;
        let cell = (w / across as f32).floor();
        out = out.child(el().w(w).h(1.0).fill(white(0.1)));
        for line in both.chunks(across) {
            out = out.child(row().w(w).children(line.iter().map(|(what, x, y)| {
                let n = |t: &str| t.trim_end_matches('%').parse::<f32>().ok();
                let ink = |mine: &str, theirs: &str| if n(mine).zip(n(theirs)).is_some_and(|(m, t)| m < t) { c(DIM) } else { c(INK) };
                col().w(cell).gap(3.0).child(label(what.to_string(), 11.0, 400.0, c(DIM)).truncate())
                    .child(row().gap(7.0).child(label(x.to_string(), 13.0, 700.0, ink(x, y))).child(label("·", 13.0, 400.0, c(DIM))).child(label(y.to_string(), 13.0, 700.0, ink(y, x))))
            })));
        }
    }
    Some(out)
}

/// One side's half of [`facts`].
fn half(s: &State, e: Ev, club: &Club, d: &GameSide, w: f32) -> El {
    // "10-24" is wider than "41".
    let wide = |name: &str| if name.contains('/') || matches!(name, "FG" | "3PT" | "TOI") { 43.0 } else { 34.0 };
    let small = |t: &str, ink: Color| label(t.to_string(), 11.0, 500.0, ink);
    let name = || row().grow(1.0).shrink().gap(7.0).items_center().child(crest(s, club, 20.0, 18.0)).child(label(club.short.clone(), 13.0, 700.0, c(INK)).truncate().shrink());
    let mut out = col().w(w).gap(2.0);
    for (n, g) in d.players.iter().enumerate() {
        // As many of its columns as leave the names room.
        let mut left = w - 98.0;
        let fit = g.columns.iter().take_while(|x| { left -= wide(x); left >= 0.0 }).count().max(1).min(g.columns.len());
        let mut head = row().w_full().h(24.0).items_center();
        head = if n == 0 && g.name.is_empty() { head.child(name()) } else { if n == 0 { out = out.child(row().w_full().h(24.0).items_center().child(name())); } head.child(small(&g.name, c(DIM)).grow(1.0)) };
        out = out.child(head.children(g.columns[..fit].iter().map(|x| row().w(wide(x)).justify_end().child(small(x, c(DIM))))));
        out = out.children(g.rows.iter().map(|(who, values)| row().w_full().h(22.0).items_center().child(label(who.clone(), 12.5, 500.0, white(0.85)).truncate().grow(1.0).shrink())
            .children(values[..fit.min(values.len())].iter().enumerate().map(|(i, x)| row().w(wide(&g.columns[i])).justify_end().child(label(x.clone(), 12.5, if i == 0 { 700.0 } else { 500.0 }, if i == 0 { c(INK) } else { white(0.72) }))))));
    }
    if d.players.is_empty() {
        out = out.child(row().w_full().h(24.0).items_center().child(name()).children((!d.form.is_empty()).then(|| small(t!("Last games"), c(DIM)))));
        out = out.children(d.form.iter().map(|g| {
            let (fill, ink) = match g.result.as_str() { "W" => (0x1F6B45, Color::WHITE), "L" => (0x6B2529, Color::WHITE), _ => (0x4A4A4A, Color::WHITE) };
            row().w_full().h(26.0).gap(8.0).items_center().child(el().size(20.0, 20.0).radius(5.0).center().fill(c(fill)).child(label(g.result.clone(), 11.0, 700.0, ink)))
                .child(small(if g.away { t!("live.atShort") } else { t!("live.vShort") }, c(DIM)).w(13.0)).child(image(s, g.logo.as_deref(), 20.0, 18.0)).child(label(g.opponent.clone(), 12.5, 500.0, white(0.85)).truncate().grow(1.0).shrink()).child(label(g.score.clone(), 12.5, 600.0, c(INK)))
        }));
    }
    if !e.done && !d.out.is_empty() {
        out = out.child(row().w_full().h(24.0).pt(4.0).items_center().child(small(t!("Out or doubtful"), c(DIM))));
        out = out.children(d.out.iter().take(if d.players.is_empty() { 6 } else { 3 }).map(|[who, how]| row().w_full().h(21.0).gap(8.0).items_center().child(label(who.clone(), 12.5, 500.0, white(0.85)).truncate().grow(1.0).shrink()).child(small(how, if how == "Out" { c(RED_TEXT) } else { c(DIM) }))));
    }
    out
}

/// In `Guide::more` when the open game's second side's table is the one showing.
const OTHER_TABLE: &str = "other-table";

/// The whole table one of the sides is in, small, both sides marked. Where they're in different ones, a switch.
fn standings(s: &State, e: Ev, w: f32) -> El {
    let key = e.sport.clone();
    let holder = || col().key("game-standings").w(w);
    let Some((_, Some(tables))) = s.live.tables.get(&key) else {
        let failed = s.live.tables.get(&key).is_some_and(|t| t.1.is_none() && t.0 > 0.0);
        return holder().h(80.0).child(label(if failed { t!("The table isn’t available right now.") } else { t!("Loading the table…") }, 13.0, 400.0, c(DIM)))
            .on_visible(move |s: &mut State, on: bool, _: &mut Tx| if on { s.load_table(&key); });
    };
    let of = |i: usize| e.sides.get(i).and_then(|x| tables.iter().position(|t| t.teams.iter().any(|r| r.0.id == x.id)));
    let (one, two) = (of(0), of(1));
    let split = table_sides(s, e).is_some();
    let other = split && s.live.more.contains(OTHER_TABLE);
    let Some(t) = (if other { two } else { one.or(two) }).or((tables.len() == 1).then_some(0)).and_then(|i| tables.get(i)) else { return holder() };
    let each = if w < 300.0 { 33.0 } else { 37.0 };
    let title = if split {
        row().grow(1.0).gap(4.0).children([one, two].into_iter().flatten().enumerate().map(|(n, i)| {
            let on = other == (n == 1);
            let name = tables[i].name.split(' ').next().unwrap_or("").to_string();
            lit(row().key(format!("standings-{n}")).role("button").label(tables[i].name.clone()).h(24.0).px(8.0).gap(5.0).radius(12.0).items_center().cursor(Cursor::Pointer).fill(white(if on { 0.18 } else { 0.0 })).hover_fill(white(0.22)).press_fill(white(0.3)).help(tables[i].name.clone())
                .child(crest(s, &e.sides[n], 16.0, 16.0)).children((w > 300.0).then(|| lit_ink(label(name, 11.0, 600.0, if on { c(INK) } else { c(DIM) })))), on)
                .stop().on_choose(move |s: &mut State| if n == 1 { s.live.more.insert(OTHER_TABLE.into()); } else { s.live.more.remove(OTHER_TABLE); })
        }))
    } else { row().grow(1.0).shrink().child(label(t.name.clone(), 13.0, 700.0, c(INK)).truncate()) };
    let head = row().w_full().h(26.0).pr(6.0).items_center().child(title).children(t.columns.iter().map(|x| row().w(each).justify_end().child(label(x.clone(), 11.0, 500.0, c(DIM)))));
    // A TV has less height: the whole card fits on it.
    let high = (if on_tv() { 285.0 } else { 346.0 } / t.teams.len().max(1) as f32).clamp(19.0, 25.0);
    holder().child(head).children(t.teams.iter().enumerate().map(|(n, (r, values))| {
        let ours = e.sides.iter().any(|x| x.id == r.id);
        row().w_full().h(high).pl(4.0).pr(6.0).gap(6.0).radius(5.0).items_center().fill(white(if ours { 0.14 } else { 0.0 }))
            .child(label((n + 1).to_string(), 11.0, 500.0, c(DIM)).w(17.0)).child(image(s, r.logo.as_deref(), 17.0, high.min(20.0) - 3.0)).child(label(r.short.clone(), 12.5, if ours { 700.0 } else { 500.0 }, if ours { c(INK) } else { white(0.8) }).truncate().grow(1.0).shrink())
            .child(row().children(values.iter().map(|x| row().w(each).justify_end().child(label(x.clone(), 12.0, 500.0, white(if ours { 0.95 } else { 0.68 }))))))
    }))
}

/// Whether a side has lost: only where scores are plain numbers, higher being better.
fn lost(e: Ev, side: usize) -> bool {
    let n = |i: usize| e.sides.get(i)?.score.as_ref()?.parse::<i64>().ok();
    // Cricket's result names its winner.
    let won = |i: usize| e.sides.get(i).zip(e.detail.as_ref()).is_some_and(|(s, d)| [&s.short, &s.name].iter().any(|n| !n.is_empty() && d.starts_with(&format!("{n} won"))));
    e.done && if e.sport == "cricket" { won(1 - side) } else { matches!((n(side), n(1 - side)), (Some(us), Some(them)) if us < them) }
}

/// How a game went, in a week's cell. Two innings' totals don't fit one, so cricket's is who won: "Sixers won by 1 wkt".
fn went(e: Ev) -> Option<String> {
    if e.sport != "cricket" { return e.score(); }
    e.detail.as_ref().map(|d| d.split(" by ").next().unwrap_or(d).to_string())
}

fn nowhere(e: Ev) -> &'static str {
    if e.done { t!("This has finished, and none of your channels has a replay.") } else if e.live { t!("None of your channels has this.") } else { t!("None of your channels has it yet. Streams are often named on the day.") }
}

/// The networks showing a game that the account hasn't got.
fn elsewhere(e: Ev) -> Option<El> {
    if e.elsewhere.is_empty() || e.done { return None; }
    let size = 13.0;
    Some(row().w_full().gap(6.0).items_center().flex_wrap().child(label(t!("Not in your playlist"), size, 400.0, c(DIM)))
        .children(e.elsewhere.iter().map(|n| el().px(9.0).py(4.0).radius(7.0).border(1.0, white(0.16)).child(label(n.clone(), size - 1.0, 500.0, c(DIM))))))
}

/// A channel's logo on a plate it shows on: pale under a dark logo. A stream named only for the game has the sport's.
fn way_plate(s: &State, e: Ev, w: &Way, pw: f32, ph: f32) -> El {
    let info = s.live.sport_info(&e.sport);
    let sports = info.filter(|i| w.title == "Event stream" || w.title.split(' ').any(|x| x.eq_ignore_ascii_case(&i.label)));
    let logo = sports.and_then(|i| i.logo.as_ref()).or(w.logo.as_ref()).or(info.filter(|_| w.from == Evidence::Slot).and_then(|i| i.logo.as_ref())).map(|l| net::image(l, "w300"));
    let img = logo.as_ref().map(|u| super::whatson::channel_logo(u)).and_then(|u| { let i = s.images.get(&s.handle, &u)?; Some((u, i)) });
    let pale = img.as_ref().is_some_and(|(u, _)| matches!(logo_look(u), LogoLook::Pale));
    el().size(pw, ph).radius(7.0).clip_rounded(7.0).center().fill(c(if pale { 0xEFECE6 } else { 0x131313 }))
        .child(super::whatson::mark(s, &logo, if w.title.len() > 9 { w.title.split(' ').next().unwrap_or("") } else { &w.title }, pw - 10.0, ph - 8.0, 9.0))
}

/// When the games under it start.
fn together(first: Ev, day: &[Ev], w: f32) -> El {
    let (a, b) = clock_parts(first.start);
    let have = day.iter().take_while(|e| e.start == first.start).any(|e| e.best().is_some());
    row().w(w).h(16.0).justify_center().child(label(format!("{a}{b}"), 12.0, if have { 600.0 } else { 500.0 }, c(if have { INK } else { DIM })))
}

/// `timed`: it says when it starts or how it's going; else that's over it, with the others that start then.
fn game_cell(s: &State, e: Ev, w: f32, open: bool, timed: bool) -> El {
    let have = e.best().is_some() && !e.done;
    let (a, b) = clock_parts(e.start);
    // In a week gone back to, how each went is what there is to see.
    let (back, again) = (e.done && s.live.week != 0, e.again());
    let words = if e.done { went(e).unwrap_or_else(|| t!("Ended").into()) } else if e.live { e.score().unwrap_or_else(|| t!("Live").into()) } else { format!("{a}{b}") };
    let ink = if e.live { c(RED_TEXT) } else if have || back { c(INK) } else { c(DIM) };
    let size = 26.0f32.min((w - 14.0) / 2.0);
    let mut badges = row().gap(7.0).justify_center();
    // A fight card's two are "TBA" until its main event is made: it goes by its own name ("UFC Fight Night"), less its sport's.
    let unknown = e.sides.iter().any(|x| x.short == "TBA");
    let named = e.sides.len() != 2 || unknown;
    let name = e.session.as_deref().filter(|_| unknown).map_or(e.title.as_str(), |n| n.split_once(' ').map_or(n, |x| x.1));
    if !named { for (i, x) in e.sides.iter().enumerate() { badges = badges.child(crest(s, x, size, 26.0).opacity(if back && lost(e, i) { 0.4 } else { 1.0 })); } }
    else { badges = badges.min_h(26.0).items_center().child(label(name.to_string(), if unknown { 11.0 } else { 12.0 }, 600.0, c(INK)).wrap().min_w(0.0).max_w(w - 4.0)); }
    if e.done && !back { badges = badges.opacity(0.45); }
    let (id, day) = (e.id.clone(), e.day());
    // "128–121" in a narrow one.
    let small = if words.chars().count() > 6 && w < 70.0 { 11.0 } else { 12.0 };
    let mut cell = col().key(format!("cell-{}", e.id)).role("button").w(w).radius(9.0).gap(4.0).justify_center().cursor(Cursor::Pointer).help(e.title.clone()).label(format!("{}, {words}", e.title))
        .child(badges)
        .children((!timed && have).then(|| el().absolute(w - 13.0, 1.0).size(11.0, 11.0).radius(5.5).center().fill(c(if open { OPEN_FILL } else { 0x202020 })).child(dot(GREEN, 6.0))))
        .children(timed.then(|| row().h(15.0).gap(5.0).justify_center().items_center().children((have && !e.live).then(|| dot(GREEN, 6.0))).children((again && w >= 70.0).then(|| icon(&icons::PLAY, 10.0).color(c(GREEN)))).child(label(words, small, if have || back || e.live { 600.0 } else { 500.0 }, ink).truncate().max_w(w - 10.0))));
    cell = if open { cell.corners([9.0, 9.0, 0.0, 0.0]).fill(c(OPEN_FILL)).hover_fill(c(0x303030)).press_fill(c(0x3A3A3A)) } else if e.live { cell.fill(c(RED_FILL)).hover_fill(c(0x381B1D)).press_fill(c(0x452124)).border(2.0, c(RED)) } else if have || again { cell.fill(c(0x202020)).hover_fill(c(0x2C2C2C)).press_fill(c(0x363636)) } else { cell.hover_fill(white(0.08)).press_fill(white(0.15)) };
    cell.stop().on_press(move |s: &mut State, tx: &mut Tx| {
        s.live.day = Some(day);
        let p = s.live_width();
        open_in_week(s, &id, p, tx);
    })
}

/// A race's place: "Thailand Grand Prix", "Grand Prix of St. Petersburg" and "NASCAR Cup Series at Miami" by theirs.
fn place(title: &str) -> &str {
    title.strip_suffix(" Grand Prix").or_else(|| [" at ", "Grand Prix of "].iter().find_map(|w| title.split_once(w)).map(|x| x.1)).unwrap_or(title)
}

/// A Test or a race weekend across its days.
fn span_bar(s: &State, e: Ev, info: &SportInfo, w: f32, open: bool) -> El {
    let have = e.best().is_some();
    let mut r = row().key(format!("span-{}", e.meeting.as_deref().unwrap_or(&e.id))).role("button").label(e.title.clone()).w(w).min_h(if open { 50.0 } else { 46.0 }).px(14.0).gap(12.0).radius(10.0).items_center().cursor(Cursor::Pointer);
    r = if open { r.corners([10.0, 10.0, 0.0, 0.0]).fill(c(OPEN_FILL)).hover_fill(c(0x303030)).press_fill(c(0x3A3A3A)) } else if e.live { r.fill(c(RED_FILL)).hover_fill(c(0x381B1D)).press_fill(c(0x452124)).border(2.0, c(RED)) } else { r.fill(c(0x202020)).hover_fill(c(0x2C2C2C)).press_fill(c(0x363636)) };
    for x in e.sides.iter().filter(|x| x.logo.is_some()) { r = r.child(crest(s, x, 30.0, 30.0)); }
    // A narrow bar keeps the names and the score, and leaves out which Test and which day.
    let slim = w < 520.0;
    // One day's width has room for the two sides' flags alone.
    let tiny = w < 170.0 && e.sides.iter().filter(|x| x.logo.is_some()).count() == 2;
    let title = match (&e.session, info.meeting || slim) { (Some(x), false) => format!("{}, {x}", e.title), _ => e.title.clone() };
    // With no room for both on one line, the note goes under the name, which is the place's or the two sides'.
    let stacked = !tiny && w < 420.0;
    let title = if !stacked { title } else if info.meeting { place(&e.title).to_string() } else if let [a, b] = e.sides.as_slice() { tf!("live.versus", "a" => &a.short, "b" => &b.short) } else { title };
    if stacked { r = r.gap(10.0).px(12.0); }
    let (note, ink) = if info.meeting { (if e.live { tf!("live.sessionNow", "session" => e.session.clone().unwrap_or_default()) } else { tf!("live.sessionStart", "session" => e.session.clone().unwrap_or_default(), "day" => weekday_short(day_of(e.start)), "time" => at_time(e)) }, if e.live { RED_TEXT } else { DIM }) }
        else if e.live { ([e.detail.clone().filter(|_| !slim).map(|d| d.split(',').next().unwrap_or("").to_string()), e.sides.iter().find(|x| x.score.is_some()).and_then(|x| Some(format!("{} {}", x.short, x.score.clone()?)))].into_iter().flatten().collect::<Vec<_>>().join(", "), RED_TEXT) }
        else { (e.detail.clone().unwrap_or_default(), DIM) };
    r = if tiny { r.help(e.title.clone()).child(el().grow(1.0)) }
        else if stacked { r.child(col().grow(1.0).shrink().gap(1.0).child(label(title, 13.5, 600.0, c(INK)).wrap().min_w(0.0)).children((!note.is_empty()).then(|| label(note, 11.5, 500.0, c(ink)).wrap().min_w(0.0)))) }
        else { r.child(label(title, 14.0, 600.0, c(INK)).wrap().min_w(0.0).shrink()).child({ let note = label(note, 14.0, 600.0, c(ink)); note.wrap().min_w(0.0) }).child(el().grow(1.0)) };
    if have { r = r.child(dot(GREEN, 7.0)); }
    if !info.meeting && !e.all_day && w > 520.0 { let (a, b) = clock_parts(e.first_day.unwrap_or(e.start)); r = r.child(label(tf!("live.eachDay", "time" => format!("{a}{b}")), 13.0, 400.0, c(DIM))); }
    let (id, sport) = (e.id.clone(), e.sport.clone());
    let meeting = info.meeting;
    r.stop().on_press(move |s: &mut State, tx: &mut Tx| {
        if meeting { s.live.only = Some(sport.clone()); s.live.chosen = Some(id.clone()); tx.instant(); return; }
        s.live.day = None;
        let p = s.live_width();
        open_in_week(s, &id, p, tx);
    })
}

/// What each followed sport without a game this week has next.
fn after_that(s: &State, p: Page) -> Option<El> {
    let g = &s.live;
    let later: Vec<&Later> = g.sport.later.iter().filter(|l| g.only.as_ref().is_none_or(|k| *k == l.sport)).collect();
    if later.is_empty() { return None; }
    // One under another on a phone, the names in line.
    let phone = p.phone();
    let mut r = if phone { col().w(p.width).pt(8.0).gap(12.0).child(label(t!("After that"), 17.0, 700.0, c(INK)).wrap()) }
        else { row().w(p.width).min_h(56.0).py(8.0).gap(34.0).items_center().flex_wrap().child(label(t!("After that"), 14.0, 600.0, c(INK)).w(72.0).wrap()) };
    let mut undated: Vec<String> = Vec::new();
    // A season's rounds are out before the days the schedule goes to.
    let mut later: Vec<(&Later, Option<i64>, Option<String>)> = later.into_iter().map(|l| match (l.start, g.next_round(&l.sport)) {
        (None, Some((_, r))) => (l, Some(r.start), Some(r.title.clone())),
        _ => (l, l.start, l.title.clone()),
    }).collect();
    later.sort_by_key(|l| l.1.unwrap_or(i64::MAX));
    for (l, start, title) in later {
        let Some(info) = g.sport_info(&l.sport) else { continue };
        // Its dates may be on their way.
        if start.is_none() && g.season_unread(&l.sport) { continue; }
        let Some(start) = start else { undated.push(info.label.clone()); continue };
        let lead = match &info.logo { Some(_) => Some(image(s, info.logo.as_deref(), 52.0, 26.0)), None => title.is_some().then(|| label(info.label.clone(), 14.0, 400.0, c(DIM))) };
        let lead = if phone { lead.map(|x| row().w(60.0).h(26.0).items_center().child(x)) } else { lead };
        r = r.child(row().gap(12.0).items_center().children(lead)
            .child(label(title.unwrap_or_else(|| info.label.clone()), 14.0, 600.0, c(INK))).child(label(date_long(day_of(start)), 14.0, 400.0, c(DIM))));
    }
    if !undated.is_empty() {
        let names = match undated.as_slice() { [a] => a.clone(), [rest @ .., last] => tf!("live.and", "rest" => rest.join(", "), "last" => last), [] => String::new() };
        r = r.child(row().gap(12.0).items_center().child(label(names, 14.0, 600.0, c(INK)).wrap()).child(label(tf!("live.datesNotOut", "year" => year_after(g.now)), 14.0, 400.0, c(DIM)).wrap()));
    }
    Some(r)
}

// ---- a day's list ----------------------------------------------------------------------------------------------------------

/// "7:00 pm", or that it's on all day.
fn at_time(e: Ev) -> String { if e.all_day { t!("all day").into() } else { clock(e.start) } }

fn when(e: Ev, on: bool) -> (String, u32) {
    if on { (t!("Live").into(), RED_TEXT) } else if e.done { (t!("Ended").into(), DIM) } else if e.untimed { (t!("No time").into(), DIM) } else { (at_time(e), INK) }
}

// ---- a phone ----------------------------------------------------------------------------------------------------------------

/// What's on now, on one line over a wide window's week. Nothing while nothing is.
fn now_strip(s: &State, p: Page) -> Option<El> {
    let g = &s.live;
    let live: Vec<String> = g.on(g.today(), g.only.as_deref()).iter().filter(|e| e.live).map(|e| e.id.clone()).collect();
    if live.is_empty() { return None; }
    let keys = live.iter().map(|id| format!("now-{id}")).collect();
    const W: f32 = 352.0;
    // Room for the remote's ring, which the row would cut off.
    let ring = if p.tv() { 5.0 } else { 0.0 };
    Some(col().key("now-strip").w(p.width).pb(12.0).gap(8.0).child(row().w_full().items_center().child(label(t!("On now"), 14.0, 700.0, c(INK))).child(el().grow(1.0)).child(key_to_dots()))
        .child(super::whatson::cards_row(s, "sport-now", ring, keys, W, ring, move |s, n| s.live.event(&live[n]).map_or(el().w(W), |e| now_tile(s, e, W))).ml(-ring).w(p.width + 2.0 * ring)))
}

/// One game on now, small: a press opens it in the week, its button plays it.
fn now_tile(s: &State, e: Ev, w: f32) -> El {
    let (id, p) = (e.id.clone(), s.live_width());
    let in_week = !e.untimed && !s.live.is_meeting(&e.sport);
    let faces = if let [a, b] = e.sides.as_slice() { row().gap(5.0).child(crest(s, a, 30.0, 30.0)).child(crest(s, b, 30.0, 30.0)) }
        else { row().children(s.live.sport_info(&e.sport).and_then(|i| i.logo.as_deref()).map(|l| image(s, Some(l), 44.0, 28.0))) };
    let title = if let [a, b] = e.sides.as_slice() { tf!("live.versus", "a" => &a.short, "b" => &b.short) } else { e.title.clone() };
    let stage = [e.score(), e.detail.clone().or_else(|| e.session.clone())].into_iter().flatten().collect::<Vec<_>>().join("  ");
    let words = col().grow(1.0).shrink().gap(3.0).child(label(title.clone(), 13.5, 700.0, c(INK)).truncate())
        .child(row().gap(6.0).items_center().child(dot(0xFF5A62, 7.0)).child(label(t!("Live"), 11.5, 700.0, c(RED_TEXT))).child(label(stage, 12.0, 600.0, white(0.8)).truncate().shrink()));
    let mut out = row().key(format!("now-{}", e.id)).role("button").label(title).w(w).h(58.0).px(12.0).gap(11.0).radius(12.0).items_center().fill(c(ROW_FILL)).hover_fill(c(0x303030)).press_fill(c(0x3A3A3A)).cursor(Cursor::Pointer).child(faces).child(words);
    if let Some(b) = e.best() {
        let (offer, ask, key) = (offer_way(e, b), !b.stations.is_empty(), format!("now-play-{}", e.id));
        let tv = on_tv();
        out = out.child(holds(presses(lit(el().key(format!("now-play-{}", e.id)).role("button").label(tf!("live.watchOn", "name" => way_name(b))).size(34.0, 34.0).radius(17.0).center().fill(if tv { white(0.16) } else { c(PAPER) }).hover_fill(Color::WHITE).press_fill(c(0xD9D6D1)).cursor(Cursor::Pointer).help(tf!("live.watchOn", "name" => way_name(b)))
            .child(lit_ink(icon(&icons::PLAY, 13.0).color(if tv { Color::WHITE } else { Color::BLACK }))), false).stop(), offer.clone(), ask), &key, offer));
    }
    out.stop().on_press(move |s: &mut State, tx: &mut Tx| if in_week { open_in_week(s, &id, p, tx) } else { choose(s, &id, p, tx) })
}

/// A phone's Sport tab: what's on now as large cards, then the whole week down one timeline.
fn phone_page(s: &State, p: Page, h: f32) -> El {
    let g = &s.live;
    let (today, only) = (g.today(), g.only.as_deref());
    let mut page = scroll_page(p, 0.0).child(cover(p, 0.0)).child(top(s, p)).child(el().pt(12.0).child(phone_spans(s, p)));
    // Seven empty days say nothing.
    if let Some(words) = idle(g) { return page.child(quiet_week(s, p, &words)); }
    page = page.child(day_strip(s, p));
    page = page.children(week_bars(s, p));
    let list = g.on(today, only);
    let live: Vec<String> = list.iter().filter(|e| g.live_on(e, today)).map(|e| e.id.clone()).collect();
    if !live.is_empty() {
        // The next card shows at the edge, so there's something to swipe to.
        let w = if live.len() > 1 { p.width - 34.0 } else { p.width };
        let keys = live.iter().map(|id| format!("now-{id}")).collect();
        page = page.child(row().w(p.width).pt(18.0).pb(10.0).child(heading(t!("On now"), None)))
            .child(super::whatson::cards_row(s, "sport-now", p.inset, keys, w, 0.0, move |s, n| s.live.event(&live[n]).map_or(el().w(w), |e| now_card(s, e, w))).w(p.width + 2.0 * p.inset).ml(-p.inset));
    }
    let done: Vec<Ev> = list.iter().copied().filter(|e| e.done && !g.live_on(e, today)).collect();
    if !done.is_empty() {
        let open = g.more.contains("results");
        page = page.child(row().pt(14.0).child(pick("results".into(), &if open { t!("Hide results").to_string() } else { plural(done.len(), Count::Result) }, false).h(32.0).stop().on_press(|s: &mut State, tx: &mut Tx| { flip_more(s, "results"); tx.instant(); })));
        if open { page = page.child(el().pt(10.0).child(tiles(s, p, &done, p.width))); }
    }
    for day in today..today + 7 { page = page.child(phone_day(s, p, day, h)); }
    if let Some(later) = after_that(s, p) { page = page.child(el().pt(20.0).child(later)); }
    page
}

fn flip_more(s: &mut State, key: &str) { if !s.live.more.remove(key) { s.live.more.insert(key.to_string()); } }

const STRIP: f32 = 66.0;

/// The week's days, held under the header: which one the timeline is at, and the way to another. A dot for each game
/// with a stream, up to three.
fn day_strip(s: &State, p: Page) -> El {
    let g = &s.live;
    let today = g.today();
    let each = p.width / 7.0;
    let days = (today..today + 7).map(|d| {
        let on = d == g.shown_day();
        let (ink, dim) = if on { (Color::BLACK, black(0.6)) } else { (c(INK), c(DIM)) };
        let have = g.on(d, g.only.as_deref()).iter().filter(|e| e.best().is_some()).count().min(3);
        el().key(format!("strip-{d}")).w(each).h_full().center().cursor(Cursor::Pointer).child(col().w((each - 3.0).min(54.0)).h(58.0).radius(13.0).center().gap(2.0).fill(if on { c(PAPER) } else { white(0.0) })
            .child(label(weekday_short(d), 12.0, 500.0, dim)).child(label(date_number(d).to_string(), 17.0, 700.0, ink)).child(row().h(5.0).gap(3.0).children((0..have).map(|_| dot(if on { 0x1E8F5E } else { GREEN }, 5.0)))))
            .role("tab").label(format!("{}, {}", weekday(d), date_number(d))).stop().on_choose(move |s: &mut State, tx: &mut Tx| {
                (s.live.day, s.live.day_pressed) = (Some(d), s.clock);
                if d == s.live.today() { tx.scroll_to_y("page", 0.0); } else { tx.scroll_key_to(format!("day-{d}"), live_page_top() + STRIP); }
                tx.instant();
            })
    });
    // Solid to a finger too: a press between two days isn't one on the game behind.
    el().on_background_press(|_: &mut State, tx: &mut Tx| tx.live_only()).w(p.width + 2.0 * p.inset).ml(-p.inset).pt(8.0).sticky_top(live_page_top() - 8.0).child(row().w_full().h(STRIP).px(p.inset).items_center().fill(Color::BLACK).children(days))
}

/// What runs over days, as bars under the days it covers: a Test, a race weekend.
fn week_bars(s: &State, p: Page) -> Option<El> {
    let g = &s.live;
    let (today, each) = (g.today(), p.width / 7.0);
    let mut seen = std::collections::HashSet::new();
    let mut bars = Vec::new();
    for e in g.sport.events.iter().filter(|e| g.sport.followed.contains(&e.sport) && g.only.as_ref().is_none_or(|k| *k == e.sport) && !e.untimed) {
        let meeting = g.is_meeting(&e.sport);
        if !(meeting || e.days > 1) || !seen.insert(e.meeting.as_deref().unwrap_or(&e.id)) { continue; }
        let all: Vec<Ev> = if meeting { g.sport.events.iter().filter(|x| x.sport == e.sport && x.meeting == e.meeting).collect() } else { vec![e] };
        let (first, last) = (all.iter().map(|x| x.day()).min().unwrap_or(0).max(today) - today, all.iter().map(|x| x.last_day()).max().unwrap_or(0).min(today + 6) - today);
        if last < first || all.iter().all(|x| x.done) { continue; }
        let live = all.iter().any(|x| x.live);
        let w = (last - first + 1) as f32 * each - 4.0;
        let mut b = row().key(format!("week-bar-{}", e.id)).role("button").label(e.title.clone()).w(w).h(30.0).radius(9.0).clip_rounded(9.0).px(9.0).gap(7.0).items_center().fill(c(0x212121)).press_fill(c(0x363636)).cursor(Cursor::Pointer).press_scale(0.98);
        if live { b = b.border(1.5, c(RED)); }
        if w > 130.0 { b = b.children(e.sides.iter().filter(|x| x.logo.is_some()).map(|x| crest(s, x, 20.0, 20.0))); }
        b = b.child(label(e.title.clone(), 12.0, 600.0, Color::WHITE).truncate().shrink());
        let (id, sport) = (e.id.clone(), e.sport.clone());
        bars.push(row().pl(first as f32 * each + 2.0).child(b.stop().on_press(move |s: &mut State, tx: &mut Tx| {
            if meeting { s.live.only = Some(sport.clone()); tx.instant(); } else { choose(s, &id, p, tx); }
        })));
    }
    (!bars.is_empty()).then(|| col().w(p.width).pt(4.0).gap(5.0).children(bars))
}

/// A game on now: its sides' colours, the score, and Watch.
fn now_card(s: &State, e: Ev, w: f32) -> El {
    let (id, p) = (e.id.clone(), s.live_width());
    let score = e.score();
    // A long score needs the room beside it.
    let long = score.as_ref().map_or(0, |x| x.chars().count());
    let size = match long { 0..=7 => 34.0, 8..=10 => 25.0, _ => 19.0 };
    let badge = if long > 7 { 62.0 } else { 76.0 };
    let mid = col().center().gap(5.0).shrink().child(label(score.unwrap_or_else(|| t!("Live").into()), size, 800.0, Color::WHITE))
        .children(e.detail_long.clone().or_else(|| e.detail.clone()).or_else(|| e.session.clone()).map(|d| label(d, 13.0, 600.0, white(0.92)).wrap().max_lines(2).align(Align::Center).max_w(130.0)));
    let mut faces = row().w_full().h(128.0).px(22.0).items_center().justify_between();
    faces = if let [a, b] = e.sides.as_slice() { faces.gap(8.0).child(crest(s, a, badge, badge)).child(mid).child(crest(s, b, badge, badge)) }
        else { faces.justify_center().gap(18.0).children(s.live.sport_info(&e.sport).and_then(|i| i.logo.as_deref()).map(|l| image(s, Some(l), 80.0, 50.0))).child(mid) };
    let mut words = col().grow(1.0).shrink().gap(3.0).child(label(e.title.clone(), 16.0, 700.0, Color::WHITE).wrap().max_lines(2))
        .child(label(e.having().unwrap_or_else(|| not_there(s).into()), 13.0, 500.0, white(0.75)).wrap().min_w(0.0));
    if e.close { words = words.child(row().child(close_tag())); }
    let mut foot = row().w_full().px(16.0).pb(14.0).gap(12.0).items_end().grow(1.0).child(words);
    if let Some(b) = e.best() {
        let (offer, ask, key) = (offer_way(e, b), !b.stations.is_empty(), format!("watch-{}", e.id));
        foot = foot.child(holds(presses(row().key(format!("watch-{}", e.id)).role("button").label(t!("Watch")).h(42.0).px(17.0).gap(8.0).radius(21.0).items_center().fill(Color::WHITE).press_fill(white(0.8)).cursor(Cursor::Pointer)
            .child(icon(&icons::PLAY, 15.0).color(Color::BLACK)).child(label(t!("Watch"), 15.0, 700.0, Color::BLACK)).stop(), offer.clone(), ask), &key, offer));
    }
    backing(s, col().key(format!("now-{}", e.id)).role("button").label(e.title.clone()).w(w).h(202.0).radius(18.0).clip_rounded(18.0), e).cursor(Cursor::Pointer).press_scale(0.98)
        .child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(100.0).gradient(black(0.0), black(0.5)).inert()).child(faces).child(foot)
        .stop().on_press(move |s: &mut State, tx: &mut Tx| choose(s, &id, p, tx))
}

const TIME: f32 = 54.0;
const RAIL: f32 = 20.0;

/// One day down the timeline. Games nothing of the viewer's shows wait behind a line at its end.
fn phone_day(s: &State, p: Page, day: i64, h: f32) -> El {
    let g = &s.live;
    let today = g.today();
    let line = live_page_top() + STRIP;
    let mut out = col().key(format!("day-{day}")).w(p.width).pt(22.0)
        // Whichever day is at the strip's lower edge is the one it marks.
        .on_intersection(rune::IntersectionSpec::new().root("page").root_margin([-(line + 6.0), 0.0, -(h - line - 8.0).max(0.0), 0.0]), move |s: &mut State, at: rune::IntersectionEntry, tx: &mut Tx| {
            if !at.is_intersecting || s.live.shown_day() == day || s.clock - s.live.day_pressed < 0.5 { tx.live_only(); return; }
            s.live.day = Some(day);
            tx.instant();
        })
        .child(row().w_full().gap(9.0).items_end().pb(12.0).child(label(day_name(day, today), 19.0, 700.0, c(INK)).wrap()).child(label(if day - today < 2 { tf!("live.dayDate", "day" => weekday(day), "date" => date_long(day)) } else { date_long(day) }, 13.0, 400.0, c(DIM)).wrap().pb(2.0)));
    if day == today {
        let (a, b) = clock_parts(g.now);
        out = out.child(row().w_full().h(22.0).mb(10.0).items_center().child(el().h(22.0).px(9.0).radius(11.0).center().fill(c(0xD0393F)).child(label(format!("{a} {b}"), 12.0, 700.0, Color::WHITE))).child(el().grow(1.0).h(1.5).fill(c(0xD0393F))));
    }
    // A Test is on its first day here and today; the bars over the week say the rest. A race weekend is one card, at
    // its session that's next.
    let mut weekends = std::collections::HashSet::new();
    let list: Vec<Ev> = g.on(day, g.only.as_deref()).into_iter().filter(|e| !e.done && !g.live_on(e, day) && (e.days <= 1 || day == today || day == e.day()))
        .filter(|e| !g.is_meeting(&e.sport) || (next_session(g, e).is_some_and(|n| n.id == e.id) && weekends.insert(e.meeting.clone()))).collect();
    let all = format!("day-all-{day}");
    let (shown, rest): (Vec<Ev>, Vec<Ev>) = list.into_iter().partition(|e| e.best().is_some() || g.mine(e) || g.is_meeting(&e.sport) || g.more.contains(&all));
    let room = p.width - TIME - RAIL;
    let mut slots: Vec<(i64, Vec<Ev>)> = Vec::new();
    for e in shown.iter().copied() {
        let at = if e.untimed { i64::MAX } else if e.all_day { i64::MAX - 1 } else { e.start / MIN };
        match slots.iter_mut().find(|x| x.0 == at) { Some(x) => x.1.push(e), None => slots.push((at, vec![e])) }
    }
    slots.sort_by_key(|x| x.0);
    let rail = |rgb: Option<Color>| el().w(RAIL).child(el().pin(Some(3.0), Some(0.0), None, Some(0.0)).w(1.5).fill(white(0.16))).children(rgb.map(|x| el().absolute(-0.5, 15.0).size(8.5, 8.5).radius(4.25).fill(x)));
    for (at, games) in &slots {
        let time = if *at == i64::MAX { (t!("No time").to_string(), "") } else if *at == i64::MAX - 1 { (t!("All day").to_string(), "") } else { clock_parts(at * MIN) };
        let (races, games): (Vec<Ev>, Vec<Ev>) = games.iter().partition(|e| g.is_meeting(&e.sport));
        let mut cards = col().w(room).gap(8.0).pb(12.0).children(races.iter().map(|e| weekend_card(s, e, room)));
        // Many at once: three, and the way to the rest.
        let key = format!("slot-{at}");
        let few = games.len() > 4 && !g.more.contains(&key);
        if !games.is_empty() { cards = cards.child(tiles(s, p, &games[..if few { 4 } else { games.len() }], room)); }
        if few {
            let name = tf!("live.moreAt", "n" => games.len() - 4, "time" => time.0);
            cards = cards.child(quiet_line(key.clone(), &name).on_press(move |s: &mut State, tx: &mut Tx| { flip_more(s, &key); tx.instant(); }));
        }
        out = out.child(row().w_full().items_stretch().child(col().w(TIME).pt(11.0).child(label(time.0, 13.0, 700.0, c(INK))).child(label(time.1, 11.0, 500.0, c(DIM)))).child(rail(Some(c(0x8D8985)))).child(cards));
    }
    let words = if !rest.is_empty() { Some(if shown.is_empty() { tp!("live.gamesNotOnChannels", rest.len()) } else { tf!("live.moreNotOnChannels", "n" => rest.len()) }) } else if g.more.contains(&all) { Some(t!("Only what’s on your channels").into()) } else { None };
    if let Some(words) = words {
        out = out.child(row().w_full().items_stretch().child(el().w(TIME)).child(rail(None)).child(row().child(quiet_line(format!("{all}-line"), &words).on_press(move |s: &mut State, tx: &mut Tx| { flip_more(s, &all); tx.instant(); }))));
    } else if shown.is_empty() { out = out.child(label(if day == today { t!("Nothing else today.") } else { t!("No games.") }, 14.0, 400.0, c(DIM)).pl(TIME + RAIL)); }
    out
}

fn quiet_line(key: String, words: &str) -> El {
    el().key(key).role("button").label(words).h(36.0).px(12.0).ml(-4.0).radius(18.0).center().press_fill(white(0.14)).hover_fill(white(0.08)).cursor(Cursor::Pointer).child(label(words, 13.0, 600.0, c(DIM))).stop()
}

fn next_session<'a>(g: &'a Guide, e: Ev) -> Option<Ev<'a>> { g.sport.events.iter().filter(|x| x.sport == e.sport && x.meeting == e.meeting && !x.done).min_by_key(|x| (!x.live, x.start)) }

/// Games side by side, two across; one alone takes the width.
fn tiles(s: &State, p: Page, games: &[Ev], w: f32) -> El {
    if let [e] = games { return game_tile(s, p, e, w, true); }
    let each = ((w - 8.0) / 2.0).floor();
    col().w(w).gap(8.0).children(games.chunks(2).map(|pair| row().gap(8.0).children(pair.iter().map(|e| game_tile(s, p, e, each, false)))))
}

/// A game on the timeline, in its sides' colours; a wide one has its reminder at the right.
pub(super) fn game_tile(s: &State, p: Page, e: Ev, w: f32, wide: bool) -> El {
    let info = s.live.sport_info(&e.sport);
    let have = e.having().filter(|_| !e.done);
    let mut sides = col().w_full().gap(5.0);
    if e.sides.len() == 2 {
        for x in &e.sides {
            sides = sides.child(row().w_full().min_h(26.0).gap(if wide { 11.0 } else { 8.0 }).items_center().child(crest(s, x, 26.0, 26.0)).child(label(x.short.clone(), if wide { 16.0 } else { 14.0 }, 600.0, Color::WHITE).wrap().min_w(0.0).grow(1.0).shrink())
                .children(x.score.clone().filter(|_| e.done).map(|n| label(n, 15.0, 700.0, Color::WHITE))));
        }
    } else { sides = sides.child(row().w_full().h(57.0).gap(10.0).items_center().children(info.and_then(|i| i.logo.as_deref()).map(|l| image(s, Some(l), 38.0, 26.0))).child(label(e.title.clone(), if wide { 16.0 } else { 14.0 }, 600.0, Color::WHITE).wrap().max_lines(2).shrink())); }
    let mark = || info.filter(|_| e.sides.len() == 2).and_then(|i| i.logo.as_deref()).map(|l| image(s, Some(l), 19.0, 15.0));
    let month = s.live.span == Span::Month;
    let foot = match (&have, e.done) {
        // No timeline beside it there, and too early for streams.
        _ if month && !e.done && !e.live => row().w_full().gap(6.0).items_center().children(have.is_some().then(|| dot(GREEN, 6.0))).child(label(at_time(e), 12.0, 600.0, white(0.9)).truncate()),
        (Some(x), _) => row().w_full().gap(6.0).items_center().children(mark()).child(dot(GREEN, 6.0)).child(label(x.clone(), 12.0, 600.0, white(0.9)).truncate().shrink()),
        (None, true) => row().w_full().gap(6.0).items_center().children(mark()).child(label(e.detail.clone().unwrap_or_else(|| t!("Ended").into()), 12.0, 400.0, white(0.7)).truncate()),
        (None, false) => row().w_full().gap(6.0).items_center().children(mark()).child(label(not_there(s), 12.0, 400.0, white(0.6)).truncate()),
    };
    let mut body = col().grow(1.0).shrink().gap(8.0).child(sides).child(foot);
    // Cricket is many things: which match this is.
    if wide && e.sport == "cricket" { body = body.child(label(about(s, e), 12.0, 400.0, white(0.6)).truncate()); }
    let id = e.id.clone();
    let mut b = backing(s, row().key(format!("game-{}", e.id)).role("button").label(e.title.clone()).w(w).px(if wide { 14.0 } else { 11.0 }).py(12.0).gap(10.0).items_center().radius(14.0).clip_rounded(14.0), e).cursor(Cursor::Pointer).press_scale(0.98).child(body);
    if wide && !e.done && !e.untimed && !e.all_day {
        let (on, r) = (s.reminded(&e.id), reminder(e));
        b = b.child(el().key(format!("bell-{}", e.id)).role("button").label(t!("Remind me")).size(42.0, 42.0).radius(21.0).center().fill(if on { c(PAPER) } else { black(0.3) }).press_fill(if on { white(0.8) } else { white(0.2) }).cursor(Cursor::Pointer).help(t!("Remind me"))
            .child(icon(&icons::BELL, 19.0).color(if on { Color::BLACK } else { Color::WHITE })).stop().on_press(move |s: &mut State| s.toggle_reminder(r.clone())));
    }
    if have.is_none() && !e.done && !month { b = b.opacity(0.6); }
    b.stop().on_press(move |s: &mut State, tx: &mut Tx| if s.live.span == Span::Month { s.live_view(View::Game(id.clone()), tx) } else { choose(s, &id, p, tx) })
}

/// A race weekend with its sessions.
fn weekend_card(s: &State, e: Ev, w: f32) -> El {
    let g = &s.live;
    let (info, p) = (g.sport_info(&e.sport), s.live_width());
    let mut all: Vec<Ev> = g.sport.events.iter().filter(|x| x.sport == e.sport && x.meeting == e.meeting).collect();
    all.sort_by_key(|x| x.start);
    let sport = e.sport.clone();
    let head = row().key(format!("weekend-{}", e.id)).role("button").label(e.title.clone()).w_full().px(13.0).py(11.0).gap(11.0).items_center().cursor(Cursor::Pointer).press_fill(white(0.1))
        .children(info.and_then(|i| i.logo.as_deref()).map(|l| image(s, Some(l), 46.0, 28.0)))
        .child(col().grow(1.0).shrink().gap(2.0).child(label(e.title.clone(), 16.0, 700.0, Color::WHITE).truncate()).child(label(e.having().unwrap_or_else(|| not_there(s).into()), 12.0, 500.0, white(0.75)).truncate()))
        .stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.only = Some(sport.clone()); tx.instant(); });
    let rows = all.into_iter().map(|x| {
        let (id, next) = (x.id.clone(), x.id == e.id);
        let when = if x.live { t!("Live").to_string() } else if x.done { t!("Ended").into() } else { tf!("live.dayTime", "day" => weekday_short(day_of(x.start)), "time" => clock(x.start)) };
        let ink = white(if x.done { 0.5 } else { 1.0 });
        row().key(format!("session-{}", x.id)).role("button").label(x.session.clone().unwrap_or_else(|| x.title.clone())).w_full().h(36.0).px(11.0).gap(8.0).radius(9.0).items_center().fill(if x.live { c(RED) } else { black(if next { 0.45 } else { 0.25 }) }).press_fill(white(0.15)).cursor(Cursor::Pointer)
            .child(label(x.session.clone().unwrap_or_else(|| x.title.clone()), 13.0, 600.0, ink).truncate().grow(1.0).shrink()).child(label(when, 12.0, 500.0, ink))
            .stop().on_press(move |s: &mut State, tx: &mut Tx| choose(s, &id, p, tx))
    });
    backing(s, col().w(w).radius(14.0).clip_rounded(14.0), e).child(head).child(col().w_full().px(8.0).pb(8.0).gap(4.0).children(rows))
}

// ---- ways to watch ---------------------------------------------------------------------------------------------------------

/// "4K, 3 streams": the sharpest of them, and how many.
pub(super) fn way_note(w: &Way) -> Option<String> {
    if !w.stations.is_empty() { return Some(t!("Choose city").into()); }
    // Looked at a moment ago: worth more than what its name promises.
    match w.checked { Some(false) => return Some(t!("Nothing on right now").into()), Some(true) => return Some([Some(t!("live.working").to_string()), super::super::quality(w.quality).map(str::to_string)].into_iter().flatten().collect::<Vec<_>>().join(", ")), None => {} }
    let all = [super::super::quality(w.quality).map(str::to_string), (w.count > 1).then(|| plural(w.count, Count::Stream))];
    Some(all.into_iter().flatten().collect::<Vec<_>>().join(", ")).filter(|n| !n.is_empty())
}

/// One way's streams to choose from; a network's local stations are each a way of their own.
fn offer_way(e: Ev, w: &Way) -> Offer {
    let ways = if w.stations.is_empty() { vec![(w.title.clone(), w.keys.clone())] } else { w.stations.iter().map(|(name, key)| (name.clone(), vec![key.clone()])).collect() };
    Offer { title: e.title.clone(), ways, game: Some(e.id.clone()), channel: None }
}

/// The best way to watch a game, to go to it from the player.
pub(super) fn best_offer(e: Ev) -> Option<Offer> { e.best().map(|w| offer_way(e, w)) }

/// The ways a game's streams are chosen from, the best first. Replays only where there's nothing else.
fn to_choose<'a>(e: Ev<'a>) -> impl Iterator<Item = &'a Way> {
    let best = e.best();
    best.into_iter().chain(e.ways.iter().filter(move |w| best.is_none_or(|b| !std::ptr::eq(b, *w) && !w.replay)))
}

/// A game's streams besides `tried`, each with the name of its way, the best first and a few of each. Not a network's
/// local stations: which of those is the viewer's to say. After a replay, its other replays: the channels it was on have
/// something else on by then.
pub(super) fn others(e: Ev, tried: &[String]) -> Vec<(String, String)> {
    let replay = e.ways.iter().any(|w| w.replay && w.keys.iter().any(|k| tried.contains(k)));
    let best = e.best().filter(|_| !replay);
    let ways: Vec<&Way> = best.into_iter().chain(e.ways.iter().filter(|w| w.replay == replay && best.is_none_or(|b| !std::ptr::eq(b, *w)))).filter(|w| w.stations.is_empty()).collect();
    let of = |w: &Way, from: usize, most: usize| w.keys.iter().filter(|k| !tried.contains(k)).skip(from).take(most).map(|k| (way_name(w), k.clone())).collect::<Vec<_>>();
    ways.iter().flat_map(|&w| of(w, 0, 3)).chain(ways.iter().flat_map(|&w| of(w, 3, usize::MAX))).collect()
}

/// Every stream of a game.
pub(super) fn offer(e: Ev) -> Offer {
    Offer { ways: to_choose(e).flat_map(|w| offer_way(e, w).ways).collect(), title: e.title.clone(), game: Some(e.id.clone()), channel: None }
}

/// How many streams there are to choose from, when there's a choice.
fn choices(e: Ev) -> Option<usize> { Some(to_choose(e).map(|w| if w.stations.is_empty() { w.keys.len() } else { w.stations.len() }).sum::<usize>()).filter(|n| *n > 1) }

fn choose_from(s: &mut State, id: &str, tx: &mut Tx) {
    if let Some(offer) = s.live.event(id).map(offer) { s.choose_stream(offer, tx); }
}

fn way_name(w: &Way) -> String { if w.title == "Event stream" { t!("Other streams").into() } else { w.title.clone() } }

fn way_sub(w: &Way) -> String {
    let from = countries(&w.regions, 3);
    let what = if w.replay { t!("Replay").to_string() } else if !w.stations.is_empty() { plural(w.stations.len(), Count::LocalStation) } else { String::new() };
    if from.is_empty() || what.is_empty() { from + &what } else { format!("{from}, {what}") }
}

/// Pressing a way plays it, trying its copies in turn; a network's local stations are chosen from a list first.
fn way_line(s: &State, e: Ev, w: &Way, first: bool, n: usize) -> El {
    let (offer, key) = (offer_way(e, w), format!("way-{n}"));
    let (pw, ph) = (54.0, 34.0);
    let row = line_with(Line { key: format!("way-{n}"), title: way_name(w), sub: way_sub(w), note: way_note(w), first, play: true }, Some(way_plate(s, e, w, pw, ph))).stop();
    holds(presses(row, offer.clone(), !w.stations.is_empty()), &key, offer)
}

/// Pressed, it plays the best of `offer`, or for local stations asks which.
fn presses(e: El, offer: Offer, ask: bool) -> El {
    e.on_press(move |s: &mut State, tx: &mut Tx| if ask { s.choose_stream(offer.clone(), tx) } else { s.watch_offer(&offer) })
}

/// The best way first, then streams, channels and replays, each list short until opened. Without a lead they run on
/// under one heading.
fn ways(s: &State, e: Ev, lead: bool) -> Vec<El> {
    let mut out = Vec::new();
    let best = e.best().filter(|_| lead);
    if let Some(b) = best { out.push(way_line(s, e, b, true, 0)); }
    let all = || choices(e).map(|n| {
        let id = e.id.clone();
        line(Line { key: "ways-all".into(), title: tf!("live.allStreams", "n" => n), sub: String::new(), note: None, first: false, play: false }).stop().on_press(move |s: &mut State, tx: &mut Tx| choose_from(s, &id, tx))
    });
    if best.is_some() { out.extend(all()); }
    let rest: Vec<(usize, &Way)> = e.ways.iter().enumerate().filter(|(_, w)| best.is_none_or(|b| !std::ptr::eq(b, *w))).collect();
    let groups = [(if best.is_some() { t!("More channels") } else { t!("Channels") }, false), (t!("Replays"), true)];
    for (title, replay) in groups {
        let list: Vec<_> = rest.iter().filter(|(_, w)| w.replay == replay).collect();
        if list.is_empty() { continue; }
        if lead { out.push(subheading(title)); }
        let key = format!("ways-{title}");
        let most = if s.live.more.contains(&key) || list.len() <= 5 { list.len() } else { 4 };
        for (n, w) in list.iter().take(most) { out.push(way_line(s, e, w, false, n + 1)); }
        if list.len() > most {
            let next = format!("way-{}", list[most].0 + 1);
            let mut from: Vec<String> = Vec::new();
            for r in list[most..].iter().flat_map(|(_, w)| &w.regions) { if !from.contains(r) { from.push(r.clone()); } }
            out.push(line(Line { key: format!("{key}-more"), title: tf!("live.moreCount", "n" => list.len() - most), sub: countries(&from, 4), note: None, first: false, play: false })
                .stop().on_press(move |s: &mut State, tx: &mut Tx| show_more(s, tx, &key, &next)));
        }
    }
    if best.is_none() { out.extend(all()); }
    out.extend(elsewhere(e));
    out
}

fn reminder(e: Ev) -> Reminder { Reminder { id: e.id.clone(), title: e.title.clone(), at: e.start, keys: e.best().map(|w| w.keys.clone()).unwrap_or_default() } }

/// Where a game's reminder is told, as the bell's help says it.
fn told_sentence(s: &State) -> String {
    let t = crate::notices::told_where(s, false);
    format!("{}{}", t[..1].to_uppercase(), &t[1..])
}

/// Remind me, and every game of a followed (else the home) side.
fn reminders(s: &State, e: Ev) -> Vec<El> {
    if e.live || e.done || e.untimed || e.all_day { return vec![]; }
    let teams = s.live.sport_info(&e.sport).is_some_and(|i| i.teams);
    vec![remind_pills(s, e, teams)]
}

/// The reminders on one line, for the slim card: this game, and by its badge, every game of either side.
fn remind_line(s: &State, e: Ev, bells: bool) -> El {
    let look = |b: El, on: bool| lit(b.h(32.0).radius(16.0).items_center().justify_center().cursor(Cursor::Pointer)
        .fill(if on { c(PAPER) } else { black(0.45) }).hover_fill(if on { Color::WHITE } else { white(0.22) }).press_fill(if on { white(0.8) } else { white(0.3) }), on);
    let (r, on) = (reminder(e), s.reminded(&e.id));
    let ink = if on && !on_tv() { Color::BLACK } else { Color::WHITE };
    let mut line = row().w_full().gap(6.0).items_center()
        .child(look(row().key("remind").role("button").label(t!("Remind me")).px(12.0).gap(7.0), on).help(told_sentence(s)).child(icon(if on { &icons::CHECK } else { &icons::BELL }, 15.0).color(ink).group_color(if on_tv() { Color::BLACK } else { ink })).child(lit_ink(label(t!("Remind me"), 13.0, 600.0, ink)))
            .stop().on_press(move |s: &mut State| s.toggle_reminder(r.clone())));
    let teams = s.live.sport_info(&e.sport).is_some_and(|i| i.teams);
    for side in e.sides.iter().filter(|x| teams && !x.id.is_empty()) {
        let (id, on) = (side.id.clone(), s.asked.teams.contains(&side.id));
        line = line.child(look(row().key(format!("remind-{id}")).role("button").label(tf!("live.remindTeamGame", "name" => &side.short)).px(8.0).gap(4.0), on).help(tf!("live.remindTeamGame", "name" => &side.short))
            .children((on || bells).then(|| icon(if on { &icons::CHECK } else { &icons::BELL }, 12.0).color(if on && !on_tv() { Color::BLACK } else { white(0.75) }).group_color(if on_tv() || on { Color::BLACK } else { white(0.75) }))).child(crest(s, side, 19.0, 19.0))
            .stop().on_press(move |s: &mut State| s.toggle_team_reminder(id.clone())));
    }
    line
}

/// The same as small pills: this game, and every game of either side.
fn remind_pills(s: &State, e: Ev, teams: bool) -> El {
    let ink = |on: bool| if on && !on_tv() { Color::BLACK } else { c(INK) };
    let pill = |key: String, face: El, name: String, on: bool| lit(row().key(key).role("button").label(name.clone()).h(32.0).pl(9.0).pr(13.0).gap(7.0).radius(16.0).items_center().cursor(Cursor::Pointer)
        .fill(if on { c(PAPER) } else { white(0.1) }).hover_fill(if on { Color::WHITE } else { white(0.18) }).press_fill(if on { white(0.8) } else { white(0.26) })
        .child(if on { lit_ink(icon(&icons::CHECK, 15.0).color(ink(true))) } else { face }).child(lit_ink(label(name, 13.0, 600.0, ink(on)))), on);
    let r = reminder(e);
    let mut pills = row().w_full().gap(6.0).flex_wrap()
        .child(pill("remind".into(), lit_ink(icon(&icons::BELL, 15.0).color(Color::WHITE)), t!("This game").into(), s.reminded(&e.id)).stop().on_press(move |s: &mut State| s.toggle_reminder(r.clone())));
    for side in e.sides.iter().filter(|x| teams && !x.id.is_empty()) {
        let id = side.id.clone();
        pills = pills.child(pill(format!("remind-{id}"), crest(s, side, 18.0, 18.0), tf!("live.allTeamGames", "name" => &side.short), s.asked.teams.contains(&side.id)).stop().on_press(move |s: &mut State| s.toggle_team_reminder(id.clone())));
    }
    col().w_full().gap(8.0).child(label(tf!("live.remindMeWhere", "where" => crate::notices::told_where(s, false)), 12.0, 400.0, c(DIM)).wrap()).child(pills)
}

/// The two badges on their teams' colours, with the score between them.
fn poster(s: &State, e: Ev, w: f32, h: f32, scale: f32, radius: f32) -> El {
    let b = backing(s, el().w_full().h(h).clip_rounded(radius).radius(radius), e);
    let mut mid = col().center().gap(6.0 * scale);
    match e.score().filter(|_| e.live || e.done) {
        // A long score ("412/8d–198/6") in smaller figures, so it stays clear of the badges.
        Some(score) => {
            let size = match score.chars().count() { 0..=7 => 34.0, 8..=10 => 26.0, _ => 19.0 };
            mid = mid.child(label(score, size * scale, 800.0, Color::WHITE)).children(e.detail_long.clone().or(e.detail.clone()).map(|d| label(d, 13.0 * scale, 600.0, white(0.92)).wrap().max_lines(2).align(Align::Center).max_w(180.0 * scale)));
        }
        None => mid = mid.child(label(when(e, e.live).0, 20.0 * scale, 700.0, Color::WHITE)),
    }
    let size = 88.0 * scale;
    let mut r = row().w_full().h_full().px(16.0 * scale).items_center().justify_between();
    if e.sides.len() == 2 { r = r.child(crest(s, &e.sides[0], size, size)).child(mid.shrink()).child(crest(s, &e.sides[1], size, size)); }
    else { r = r.justify_center().child(label(e.title.clone(), 22.0 * scale, 700.0, Color::WHITE).wrap().max_lines(3).align(Align::Center).shrink()); }
    super::preview::over(s, e, b.child(r), w, h)
}

// ---- a game's own page -------------------------------------------------------------------------------------------------------

/// A game's page offers Watch alongside only while it is live and has a stream, and only where an engine can play several.
fn game_can_alongside(e: Ev) -> bool { e.live && e.best().is_some() }
fn alongside_game(e: Ev) -> bool { cfg!(engine) && game_can_alongside(e) }

/// Watch alongside beside Watch: the same key, name and icon on every layout; it opens the chooser without playing.
fn game_alongside_button(h: f32) -> El {
    let button = row().key("game-alongside").role("button").label("Watch alongside").h(h).px((h * 0.32).max(10.0)).gap(6.0).radius(h / 2.0).items_center()
        .fill(white(0.12)).hover_fill(white(0.2)).press_fill(white(0.28)).cursor(Cursor::Pointer).help("Watch alongside")
        .child(icon(&icons::PLUS, (h * 0.34).max(13.0)).color(c(INK)))
        .child(label("Watch alongside", if h <= 40.0 { 12.5 } else { 13.5 }, 600.0, c(INK)))
        .stop();
    #[cfg(engine)]
    let button = button.on_press(|s: &mut State, tx: &mut Tx| s.open_alongside("game-alongside", tx));
    button
}

/// Record this game, and every game of each side: the stream the best way plays from is the rule's stream.
fn record_controls(s: &State, e: Ev) -> Option<El> {
    let way = e.best()?;
    let key = way.keys.first()?;
    let (source, stream) = crate::recordings::stream_parts(key);
    let channel = if way.title == "Event stream" { "" } else { way.title.as_str() };
    let mut out = col().w_full().gap(6.0).pt(4.0)
        .child(row().w_full().child(crate::ui::recordings::game_button(s, "rec-game", &e.title, source, stream, channel, e.start, e.start.saturating_add(3 * HOUR))));
    let teams: Vec<El> = e.sides.iter().filter(|x| !x.id.is_empty() && !x.name.is_empty())
        .map(|x| crate::ui::recordings::team_button(s, &format!("rec-team-{}", x.id), &x.id, &x.name, source, stream)).collect();
    if !teams.is_empty() { out = out.child(row().w_full().gap(8.0).flex_wrap().children(teams)); }
    Some(out)
}

pub(super) fn game_page(s: &State, id: &str, w: f32, _h: f32) -> El {
    let p = Page::of(w);
    let g = &s.live;
    let Some(e) = g.event(id) else { return scroll_page(p, 14.0).child(row().child(back_button(false))).child(blank(p, waiting(g).unwrap_or(t!("This game isn’t in the schedule any more.")))) };
    // With room beside it, the ways to watch stand in a panel at the right.
    let two = p.wide();
    let wide = if two { p.width - p.panel - 28.0 } else { p.width.min(760.0) };
    let scale = if p.phone() { 1.0 } else { 1.25 };
    // A phone's picture has Back in its corner, so the badges sit under that.
    let art = if p.phone() { poster(s, e, w, 150.0, 1.0, 0.0).h(200.0).pt(50.0) } else { poster(s, e, wide, 210.0, scale, 12.0) };
    let head = el().w(if p.phone() { w } else { wide }).child(art)
        .children(e.live.then(|| el().pin(None, Some(14.0), Some(14.0), None).child(tag(t!("Live"), 0xC9323A, Color::WHITE))));
    // A phone's picture runs edge to edge under the bar, with Back over it.
    let (mut page, mut body) = if p.phone() {
        (scroll_page(p, 14.0).pl(0.0).child(head.child(el().pin(Some(12.0), Some(12.0), None, None).child(back_button(true)))), col().w(wide).gap(12.0))
    } else {
        // A remote has its own Back; the button is only something to stand on where the page has nothing else.
        let back = (!p.tv() || landing(e) == "live-back").then(|| row().child(back_button(false)));
        (scroll_page(p, 14.0).children(back), col().w(wide).gap(12.0).child(head))
    };
    if p.phone() { body = body.ml(p.inset); }
    let when = if e.live || e.untimed { about(s, e) } else if e.done { tf!("live.aboutEnded", "about" => about(s, e)) } else {
        let day = day_of(e.start);
        let left = e.starts_in(g.now);
        let on = match day - g.today() { 0 => t!("live.todayLower").to_owned(), 1 => t!("live.tomorrowLower").to_owned(), _ => tf!("live.dayDate", "day" => weekday(day), "date" => date_short(day)) };
        let starts = if (1..24 * HOUR).contains(&left) { tf!("live.startsIn", "time" => length(left)) } else { String::new() };
        tf!("live.gameWhen", "about" => about(s, e), "when" => on, "time" => at_time(e), "starts" => starts)
    };
    body = body.child(label(e.title.clone(), 24.0, 700.0, c(INK)).wrap()).child(row().gap(10.0).items_center().child(label(when, 14.0, 400.0, c(DIM)).wrap().shrink()).children(e.close.then(close_tag)))
        .children(show_score(e).map(|b| row().child(b)));
    if let Some(record) = record_controls(s, e) { body = body.child(record); }
    if e.live && !two {
        if let Some(b) = e.best() {
            let (offer, ask, words) = (offer_way(e, b), !b.stations.is_empty(), tf!("live.watchOn", "name" => &b.title));
            let button = row().key("game-watch").label(words.clone()).h(52.0).radius(26.0).center().gap(12.0).fill(c(PAPER)).hover_fill(Color::WHITE).press_fill(c(0xD9D6D1)).px(20.0).cursor(Cursor::Pointer)
                .child(icon(&icons::PLAY, 16.0).color(Color::BLACK)).child(label(words, 16.0, 600.0, Color::BLACK).wrap().min_w(0.0).shrink());
            let watch = holds(presses(button.stop(), offer.clone(), ask), "game-watch", offer);
            if alongside_game(e) {
                body = body.child(row().w_full().gap(10.0).items_center().child(watch.grow(1.0)).child(game_alongside_button(52.0)));
            } else {
                body = body.child(watch.w_full());
            }
        }
    }
    let lines = e.sides.iter().any(|x| !x.lines.is_empty());
    let table = g.sport_info(&e.sport).is_some_and(|i| i.teams);
    let none = || label(nowhere(e), 14.0, 400.0, c(DIM)).wrap();
    if two {
        let mut side = panel(p).child(row().w_full().items_center().gap(10.0)
            .child(label(if e.live || e.done { t!("Watch") } else { t!("Where it will be") }, 18.0, 700.0, c(INK)).wrap().grow(1.0).shrink())
            .children(alongside_game(e).then(|| game_alongside_button(34.0))));
        let list = ways(s, e, true);
        if e.best().is_none() { side = side.child(none()); }
        side = side.children(list);
        body = body.children(reminders(s, e));
        if lines || !e.leaders.is_empty() { body = body.child(score_view(e, wide)); }
        body = body.children(facts(s, e, wide));
        if table { body = body.child(table_view(s, e, wide)); }
        return page.child(row().w(p.width).items_start().gap(28.0).child(body).child(side));
    }
    if !e.live && !e.done && !lines {
        body = body.children(reminders(s, e));
        body = body.child(subheading(t!("Where it will be")));
        let list = ways(s, e, false);
        if e.best().is_none() { body = body.child(none()); }
        body = body.children(list).children(facts(s, e, wide));
        if table { body = body.child(table_view(s, e, wide)); }
        return page.child(body);
    }
    let mut tabs: Vec<(String, u8)> = Vec::new();
    if lines || !e.leaders.is_empty() { tabs.push((t!("Score").to_owned(), 0)); }
    tabs.push((t!("Streams").to_owned(), 1));
    if table { tabs.push((t!("Table").to_owned(), 2)); }
    let on = if tabs.iter().any(|t| t.1 == g.game_tab) { g.game_tab } else { tabs[0].1 };
    body = body.child(col().w_full().child(row().gap(24.0).children(tabs.into_iter().map(|(name, i)| {
        col().key(format!("game-tab-{i}")).role("tab").label(name.clone()).checked(i == on).h(tall(42.0)).justify_center().cursor(Cursor::Pointer).child(label(name, 15.0, 600.0, if i == on { c(INK) } else { c(DIM) }))
            .child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(2.0).fill(white(if i == on { 1.0 } else { 0.0 })))
            .stop().on_choose(move |s: &mut State, tx: &mut Tx| { s.live.game_tab = i; tx.instant(); })
    }))).child(el().w_full().h(1.0).fill(white(0.14))));
    body = match on { 0 => body.child(score_view(e, wide)).children(facts(s, e, wide)), 1 => { let list = ways(s, e, true); if list.is_empty() { body.child(label(if s.live.sport.streams_loading { t!("Checking your streams…") } else { t!("None of your streams or channels has it.") }, 14.0, 400.0, c(DIM)).wrap()) } else { body.children(list) } } _ => body.child(table_view(s, e, wide)) };
    page = page.child(body);
    page
}

/// Where a remote starts on a game's page: the best way to watch, else the reminder.
pub(super) fn landing(e: Ev) -> &'static str {
    if e.best().is_some() { "way-0" } else if !e.live && !e.done && !e.untimed && !e.all_day { "remind" } else if e.ways.iter().any(|w| w.replay) { "way-1" } else { "live-back" }
}

/// The score by period, and each side's best performers.
fn score_view(e: Ev, w: f32) -> El {
    let mut out = periods_view(e, w);
    if !e.leaders.is_empty() {
        if e.sides.iter().any(|x| !x.lines.is_empty()) { out = out.child(el().w_full().h(1.0).fill(white(0.14))); }
        out = out.child(leaders_view(e, w));
    }
    out
}

fn score_size(w: f32) -> f32 { if w < 400.0 { 13.0 } else { 14.0 } }

fn periods_view(e: Ev, w: f32) -> El {
    let size = score_size(w);
    let mut out = col().w_full().gap(16.0).pt(4.0);
    let periods = e.sides.iter().map(|x| x.lines.len()).max().unwrap_or(0);
    if periods > 0 {
        let cell = |t: String, w: f32, weight: f32, ink: Color| row().w(w).justify_end().child(label(t, size, weight, ink));
        // Room for the longest total ("198/6 (f/o)").
        let total = e.sides.iter().filter_map(|x| x.score.as_ref()).map(|x| x.chars().count() as f32 * size * 0.62 + 14.0).fold(48.0, f32::max);
        // The names keep 70 points.
        let each = ((w - 70.0 - total) / periods as f32).clamp(15.0, 38.0);
        let mut head = row().w_full().child(el().grow(1.0));
        for n in 1..=periods { head = head.child(cell(n.to_string(), each, 400.0, c(DIM))); }
        out = out.child(head.child(el().w(total)));
        for (i, x) in e.sides.iter().enumerate() {
            let ink = if lost(e, i) { c(DIM) } else { c(INK) };
            let mut r = row().w_full().items_center().child(label(x.short.clone(), size, 600.0, ink).truncate().grow(1.0).shrink());
            for n in 0..periods { r = r.child(cell(x.lines.get(n).cloned().unwrap_or_default(), each, 400.0, white(0.72))); }
            out = out.child(r.child(cell(x.score.clone().unwrap_or_default(), total, 700.0, ink)));
        }
    }
    out
}

fn leaders_view(e: Ev, w: f32) -> El {
    let size = score_size(w);
    let mut out = col().w_full().gap(16.0);
    for [what, a, b] in &e.leaders {
        // A long name gives way to its figure.
        let side = |words: &str| {
            let (name, n) = words.rsplit_once(", ").unwrap_or((words, ""));
            row().w(0.0).grow(1.0).gap(5.0).child(label(name.to_string(), size, 500.0, white(0.82)).truncate().shrink()).child(label(n.to_string(), size, 700.0, c(INK)))
        };
        out = out.child(row().w_full().items_center().gap(8.0).child(side(a)).child(row().w(if w < 400.0 { 62.0 } else { 84.0 }).justify_center().child(label(what.clone(), size - 1.0, 400.0, c(DIM)).truncate())).child(side(b).justify_end()));
    }
    out
}

/// The league table holding these teams, asked for when it first shows.
fn table_view(s: &State, e: Ev, w: f32) -> El {
    let key = e.sport.clone();
    let holder = || col().key("game-table").w_full().gap(4.0);
    let Some((_, Some(tables))) = s.live.tables.get(&key) else {
        let failed = s.live.tables.get(&key).is_some_and(|t| t.1.is_none() && t.0 > 0.0);
        return holder().h(80.0).child(label(if failed { t!("The table isn’t available right now.") } else { t!("Loading the table…") }, 14.0, 400.0, c(DIM)).wrap())
            .on_visible(move |s: &mut State, on: bool, _: &mut Tx| if on { s.load_table(&key); });
    };
    let (size, high) = (14.0, 40.0);
    let mut out = holder().pt(4.0);
    let ours = |id: &str| e.sides.iter().any(|x| x.id == id);
    for t in tables.iter().filter(|t| tables.len() == 1 || t.teams.iter().any(|r| ours(&r.0.id))) {
        let (each, gap) = if w < 420.0 { (36.0, 5.0) } else { (52.0, 10.0) };
        let mut head = row().w_full().h(30.0).pr(8.0).gap(gap).items_center().child(label(t.name.clone(), size, 700.0, c(INK)).truncate().grow(1.0).shrink());
        for x in &t.columns { head = head.child(row().w(each).justify_end().child(label(x.clone(), size - 1.5, 500.0, c(DIM)))); }
        out = out.child(head);
        for (n, (r, values)) in t.teams.iter().enumerate() {
            let mut line = row().w_full().h(high).px(8.0).gap(gap).radius(8.0).items_center().fill(white(if ours(&r.id) { 0.12 } else { 0.0 }))
                .child(label((n + 1).to_string(), size - 1.0, 500.0, c(DIM)).w(20.0)).child(image(s, r.logo.as_deref(), high * 0.6, high * 0.6)).child(label(r.short.clone(), size, 600.0, c(INK)).truncate().grow(1.0).shrink());
            for x in values { line = line.child(row().w(each).justify_end().child(label(x.clone(), size - 1.0, 500.0, white(0.82)))); }
            // Something for a remote to stand on, so the table scrolls.
            out = out.child(line.key(format!("table-{}", r.id)).stop());
        }
    }
    out
}

impl State {
    /// How Live TV is laid out right now, for a press that opens a page on a narrow window and a panel on a wide one.
    /// Closes the week's open game; false when none is.
    pub(crate) fn close_week_game(&mut self, tx: &mut Tx) -> bool {
        let (p, g) = (self.live_width(), &self.live);
        let open = g.chosen.as_ref().filter(|_| g.view == View::Sport && g.sheet.is_none()).and_then(|id| g.event(id)).filter(|e| g.is_open(p, e));
        // Its panel goes, and a remote inside it: back on the game it was opened from.
        let Some(from) = open.map(|e| format!("{}-{}", if e.days > 1 { "span" } else { "cell" }, e.meeting.as_deref().filter(|_| e.days > 1).unwrap_or(&e.id))) else { return false };
        self.live.chosen = None;
        self.live.preview = None;
        if on_tv() { tx.scroll_into_view(from.clone()); }
        land(tx, from);
        tx.instant();
        true
    }

    pub(super) fn live_width(&self) -> Page { Page::of(Some(self.live.page_w.get()).filter(|w| *w > 0.0).unwrap_or(1200.0)) }

    fn load_table(&mut self, sport: &str) {
        let clock = self.clock;
        if self.live.tables.get(sport).is_some_and(|(at, t)| if t.is_some() { clock - at < 600.0 } else { *at == 0.0 || clock - at < 30.0 }) { return; }
        self.live.tables.insert(sport.to_string(), (0.0, None));
        let key = sport.to_string();
        net::get(&self.handle, &format!("/api/live/table?sport={sport}"), move |s, r: Result<Vec<Table>, String>, tx| {
            let at = s.clock.max(0.001);
            s.live.tables.insert(key, (at, r.ok().map(|t| t.into_iter().map(Table::read).collect())));
            tx.instant();
        });
    }

    /// Keeps the game that's open told in full: each minute while it's on.
    pub(super) fn load_open_game(&mut self) {
        let clock = self.clock;
        let g = &self.live;
        let id = match &g.view { View::Game(id) => Some(id), View::Sport => g.chosen.as_ref(), _ => None };
        let Some(e) = id.and_then(|id| g.event(id)).filter(|e| e.sides.len() == 2) else { return };
        // Where the sides stand, for the slim card; one that's there is refreshed by the table itself.
        let sport = e.sport.clone();
        if !g.tables.contains_key(&sport) && g.sport_info(&sport).is_some_and(|i| i.teams) { self.load_table(&sport); }
        let g = &self.live;
        let Some(e) = (match &g.view { View::Game(id) => Some(id), _ => g.chosen.as_ref() }).and_then(|id| g.event(id)) else { return };
        let stands = if e.live { 60.0 } else { 900.0 };
        // 0: asked for, and not here yet.
        if g.details.get(&e.id).is_some_and(|(at, d)| *at == 0.0 || *at == f64::MAX || clock - at < if d.is_some() { stands } else { 60.0 }) { return; }
        let id = e.id.clone();
        let url = format!("/api/live/game?id={}", crate::enc(&id));
        // What was there stays until there's an answer.
        self.live.details.entry(id.clone()).or_default().0 = 0.0;
        net::get(&self.handle, &url, move |s, r: Result<GameDetail, String>, tx| {
            let at = s.clock.max(0.001);
            let was = s.live.details.remove(&id).and_then(|d| d.1);
            s.live.details.insert(id, (at, r.ok().map(GameDetail::read).or(was)));
            tx.instant();
        });
    }

    fn load_teams(&mut self, sport: &str) {
        if self.live.teams.contains_key(sport) { return; }
        self.live.teams.insert(sport.to_string(), None);
        let key = sport.to_string();
        net::get(&self.handle, &format!("/api/live/teams?sport={sport}"), move |s, r: Result<Vec<Team>, String>, tx| {
            match r { Ok(t) => { s.live.teams.insert(key, Some(t.into_iter().map(Team::club).collect())); } Err(_) => { s.live.teams.remove(&key); } }
            tx.instant();
        });
    }
}

// ---- a race weekend ------------------------------------------------------------------------------------------------------------

fn weekend_page(s: &State, p: Page, all: &[Ev]) -> El {
    let g = &s.live;
    let info = g.sport_info(&all[0].sport);
    let mut list = all.to_vec();
    list.sort_by_key(|e| e.start);
    let (first, last) = (day_of(list[0].start), day_of(list[list.len() - 1].start));
    let dates = if first == last { tf!("live.dayDate", "day" => weekday(first), "date" => date_long(first)) } else { tf!("live.dateRange", "day1" => weekday(first), "date1" => date_number(first), "day2" => weekday(last), "date2" => date_long(last)) };
    let base = colour(info.map(|i| i.colour.as_str())).unwrap_or(c(0x3A3A3A));
    let hero = col().w_full().px(24.0).py(20.0).gap(7.0).radius(16.0).fill(c(0x140808)).linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, base), (1.0, base.alpha(0.18))])
        .children(info.and_then(|i| i.logo.as_deref()).map(|l| row().child(image(s, Some(l), 44.0, 44.0))))
        .children(info.filter(|i| i.logo.is_none()).map(|i| label(i.label.clone(), 14.0, 700.0, white(0.85))))
        .child(label(list[0].title.clone(), if p.phone() { 26.0 } else { 34.0 }, 800.0, Color::WHITE).wrap()).child(label(dates, 15.0, 400.0, white(0.92)));
    let focus = g.focus(&list);
    let next = list.iter().find(|e| !e.live && !e.done).map(|e| e.id.clone());
    let mut rows = col().w(p.main()).gap(10.0).child(hero);
    for e in &list {
        let on = p.beside() && focus.is_some_and(|f| f.id == e.id);
        let (tag, ink) = if e.done { (t!("Done"), DIM) } else if e.live { (t!("Live"), RED_TEXT) } else if next.as_deref() == Some(&e.id) { (t!("Next"), INK) } else { ("", DIM) };
        let day = day_of(e.start);
        remote_row(s, format!("session-{}", e.id), vec![format!("session-{}", e.id)], None, None);
        let mut r = ring(row().key(format!("session-{}", e.id)).role("button").label(e.session.clone().unwrap_or_else(|| e.title.clone())).w_full().h(if p.phone() { 66.0 } else { 74.0 }).px(20.0).radius(14.0).items_center().cursor(Cursor::Pointer), on)
            .child(label(tag, 14.0, 600.0, c(ink)).w(if p.phone() { 52.0 } else { 70.0 }))
            .child(col().grow(1.0).shrink().gap(3.0).child(label(e.session.clone().unwrap_or_else(|| t!("Race").into()), 17.0, 600.0, c(INK)).wrap().min_w(0.0)).child(label(tf!("live.dayTime", "day" => weekday_short(day), "time" => at_time(e)), 13.0, 400.0, c(DIM))));
        let have = if e.done { Some((t!("Ended").to_string(), DIM)) } else {
            let (n, channels) = (e.streams(), e.ways.iter().filter(|w| w.from != Evidence::Slot && !w.replay).count());
            match (n, channels) { (0, 0) => None, (0, x) => Some(plural(x, Count::Channel)), (x, 0) => Some(plural(x, Count::Stream)), (a, b) => Some(format!("{}, {}", plural(a, Count::Stream), plural(b, Count::Channel))) }.map(|t| (t, GREEN))
        };
        r = r.children(have.map(|(t, ink)| row().gap(8.0).items_center().child(dot(ink, 7.0)).child(label(t, 14.0, 600.0, c(ink)))));
        let id = e.id.clone();
        rows = rows.child(r.stop().on_press(move |s: &mut State, tx: &mut Tx| choose(s, &id, p, tx)));
    }
    let extras = g.sport.extras.get(&list[0].sport);
    let title = list[0].title.clone();
    if let Some(x) = extras.filter(|x| !x.drivers.is_empty()) {
        let on = x.drivers.iter().map(|(name, key)| {
            let (t, k) = (format!("{name}, {title}"), key.clone());
            pick(format!("driver-{name}"), name, false).stop().on_press(move |s: &mut State| s.watch_keys(&t, "", std::slice::from_ref(&k)))
        });
        rows = rows.child(subheading(t!("Driver cameras"))).child(row().gap(8.0).flex_wrap().children(on));
    }
    if let Some(x) = extras.filter(|_| p.tv()) {
        remote_row(s, "drivers".into(), x.drivers.iter().map(|(name, _)| format!("driver-{name}")).collect(), None, None);
        for n in 0..x.feeds.len() { remote_row(s, format!("feed-{n}"), vec![format!("feed-{n}")], None, None); }
    }
    let track = |mut b: El| {
        if let Some(x) = extras.filter(|x| !x.feeds.is_empty()) {
            b = b.child(subheading(t!("More from the track")));
            for (n, (name, key)) in x.feeds.iter().enumerate() {
                let (t, k) = (format!("{name}, {title}"), key.clone());
                b = b.child(line(Line { key: format!("feed-{n}"), title: name.clone(), sub: String::new(), note: None, first: false, play: true }).stop().on_press(move |s: &mut State| s.watch_keys(&t, "", std::slice::from_ref(&k))));
            }
        }
        b
    };
    if !p.beside() { return track(rows); }
    let mut side = panel(p);
    if let Some(e) = focus {
        side = side.child(label(e.session.clone().unwrap_or_default(), 22.0, 700.0, c(INK)));
        let list = ways(s, e, true);
        if e.best().is_none() { side = side.child(label(if e.done { t!("This session has finished.") } else { t!("None of your channels carries it.") }, 14.0, 400.0, c(DIM)).wrap()); }
        side = side.children(list).children(reminders(s, e));
    }
    row().w(p.width).items_start().gap(28.0).child(rows).child(track(side))
}

// ---- choosing ---------------------------------------------------------------------------------------------------------------------

pub(crate) fn open_choose(s: &mut State, tx: &mut Tx) {
    let f = &s.live.sport;
    s.live.draft = Some(Draft { sports: f.followed.clone(), teams: f.teams.clone(), regions: f.regions.clone() });
    s.live_view(View::Choose, tx);
}

fn flip(list: &mut Vec<String>, x: &str) { haptics::switched(!list.iter().any(|y| y == x)); if let Some(i) = list.iter().position(|y| y == x) { list.remove(i); } else { list.push(x.to_string()); } }

fn save_choice(s: &mut State, tx: &mut Tx) {
    if let Some(d) = s.live.draft.take() {
        // The account's settings, which every device shares: sets in one order whoever writes them, countries as chosen.
        let sorted = |list: &[String]| { let mut l = list.to_vec(); l.sort(); l };
        let body = serde_json::json!({ "followedSports": sorted(&d.sports), "followedTeams": sorted(&d.teams), "liveRegions": d.regions });
        let kept = d.clone();
        // Shown at once; the schedule for a new sport follows.
        s.live.sport.followed = s.live.sport.sports.iter().filter(|i| d.sports.contains(&i.key)).map(|i| i.key.clone()).collect();
        s.live.sport.teams = d.teams;
        s.live.sport.regions = d.regions.clone();
        if s.live.only.as_ref().is_some_and(|k| !s.live.sport.followed.contains(k)) { s.live.only = None; }
        net::post_then(&s.handle, "/api/settings", body.to_string(), move |s, r, tx| {
            // Back to the choice as it was made, to press Done again: what's read next is the old one.
            if r.is_err() && s.play.is_none() && s.dest.is_live_page() && s.live.draft.is_none() {
                s.live.draft = Some(kept);
                s.live_view(View::Choose, tx);
            }
            s.live.error = r.is_err().then_some(t!("Couldn’t save your sports. Check your connection."));
            if r.is_err() { tx.announce(t!("Couldn’t save your sports. Check your connection."), rune::LiveRegion::Assertive); }
            s.live.sport_at = 0.0;
            s.live.tv_at = 0.0;
        });
    }
    s.live_back(tx);
    tx.scroll_to_y("page", 0.0);
}

pub(super) fn choose_page(s: &State, w: f32) -> El {
    let p = Page::of(w);
    let g = &s.live;
    let d = g.draft.clone().unwrap_or_default();
    let title = 30.0;
    let done = pick("choose-done".into(), t!("Done"), true).stop().on_act(|s: &mut State, tx: &mut Tx| save_choice(s, tx));
    let mut page = scroll_page(p, 16.0).child(row().w(p.width).items_center().child(label(t!("Your sports"), title, 700.0, c(INK)).wrap().grow(1.0).min_w(0.0)).child(done))
        .children(g.error.map(|e| label(e, 14.0, 400.0, c(0xFF9A8A)).wrap()));
    let (cols, tile) = match p.fit { Fit::Phone => p.columns(p.width, 104.0, 10.0), _ => p.columns(p.width, 170.0, 12.0) };
    let (gap, h) = if p.phone() { (10.0, 92.0) } else { (12.0, 112.0) };
    remote_row(s, "choose-done".into(), vec!["choose-done".into()], None, None);
    let mut tiles = col().w(p.width).gap(gap);
    let mut groups: Vec<(&str, Vec<&SportInfo>)> = Vec::new();
    for i in &g.sport.sports { match groups.iter_mut().find(|x| x.0 == i.group) { Some(x) => x.1.push(i), None => groups.push((&i.group, vec![i])) } }
    for (group, chunk, first) in groups.iter().flat_map(|(name, all)| all.chunks(cols).enumerate().map(move |(n, x)| (*name, x, n == 0))) {
        if first && !group.is_empty() { tiles = tiles.child(heading(group, None).pt(10.0)); }
        remote_line(s, format!("sports-{group}-{}", chunk[0].key), chunk.iter().enumerate().map(|(n, i)| (format!("pick-sport-{}", i.key), (n as f32 + 0.5) * (tile + gap))).collect(), None);
        let at = |i: Option<&SportInfo>| format!("pick-sport-{}", i.map_or("", |i| i.key.as_str()));
        tiles = tiles.child(ends(row().gap(gap), at(chunk.first().copied()), at(chunk.last().copied())).children(chunk.iter().map(|i| {
            let on = d.sports.contains(&i.key);
            let k = i.key.clone();
            let name = label(i.label.clone(), if p.phone() { 13.0 } else if i.logo.is_some() { 14.0 } else { 17.0 }, 600.0, c(INK)).wrap().max_lines(2).align(Align::Center);
            let mut t = ring(col().key(format!("pick-sport-{}", i.key)).w(tile).h(h).px(6.0).radius(14.0).center().gap(10.0).cursor(Cursor::Pointer), on);
            if i.logo.is_some() { t = t.child(image(s, i.logo.as_deref(), tile * 0.6, h * 0.4)); }
            t = t.child(name);
            if on { t = t.child(el().pin(None, Some(10.0), Some(10.0), None).child(tick())); }
            grow(t.role("button").label(i.label.clone())).stop().on_press(move |s: &mut State| if let Some(d) = &mut s.live.draft { flip(&mut d.sports, &k); })
        })));
    }
    page = page.child(tiles);
    for i in g.sport.sports.iter().filter(|i| i.teams && d.sports.contains(&i.key)) {
        let key = i.key.clone();
        page = page.child(heading(&tf!("live.sportTeams", "sport" => &i.label), Some(t!("Their games come first").into())).pt(10.0).key(format!("teams-head-{key}"))
            .on_visible({ let key = key.clone(); move |s: &mut State, on: bool, _: &mut Tx| if on { s.load_teams(&key); } }));
        let Some(Some(teams)) = g.teams.get(&key) else { page = page.child(label(t!("Loading teams…"), 14.0, 400.0, c(DIM))); continue };
        let (cols, tile) = p.columns(p.width, 74.0, 10.0);
        let h = 62.0;
        let mut tiles = col().w(p.width).gap(10.0);
        for chunk in teams.chunks(cols) {
            remote_line(s, format!("teams-{}", chunk[0].id), chunk.iter().enumerate().map(|(n, t)| (format!("pick-team-{}", t.id), (n as f32 + 0.5) * (tile + 10.0))).collect(), None);
            let at = |t: Option<&Club>| format!("pick-team-{}", t.map_or("", |t| t.id.as_str()));
            tiles = tiles.child(ends(row().gap(10.0), at(chunk.first()), at(chunk.last())).children(chunk.iter().map(|t| {
                let id = t.id.clone();
                grow(ring(el().key(format!("pick-team-{}", t.id)).role("button").label(t.name.clone()).w(tile).h(h).radius(11.0).center().cursor(Cursor::Pointer).help(t.name.clone()), d.teams.contains(&t.id)))
                    .child(if t.logo.is_some() { image(s, t.logo.as_deref(), tile * 0.7, h * 0.7) } else { label(t.short.clone(), 11.0, 600.0, c(INK)).truncate() })
                    .stop().on_press(move |s: &mut State| if let Some(d) = &mut s.live.draft { flip(&mut d.teams, &id); })
            })));
        }
        page = page.child(tiles);
    }
    // Countries your channels are from, the usual ones first.
    let mut codes: Vec<String> = d.regions.clone();
    for r in ["GB", "US", "AU", "NZ", "CA", "IN"] { if !codes.iter().any(|x| x == r) { codes.push(r.into()); } }
    let others: Vec<String> = g.sport.countries.iter().filter(|r| r.len() == 2 && !codes.contains(r)).cloned().collect();
    let all = g.more.contains("countries");
    if all { codes.extend(others.iter().cloned()); }
    let stops = codes.iter().map(|r| format!("pick-region-{r}")).chain((!all && !others.is_empty()).then(|| "more-countries".to_string())).collect();
    remote_row(s, "countries".into(), stops, None, None);
    let mut list: Vec<El> = codes.into_iter().map(|r| {
        let on = d.regions.contains(&r);
        let k = r.clone();
        pick(format!("pick-region-{r}"), &region_name(&r), on).stop().on_press(move |s: &mut State| if let Some(d) = &mut s.live.draft { flip(&mut d.regions, &k); })
    }).collect();
    let next = others.first().map_or(String::new(), |r| format!("pick-region-{r}"));
    if !all && !others.is_empty() { list.push(pick("more-countries".into(), t!("More countries"), false).stop().on_press(move |s: &mut State, tx: &mut Tx| show_more(s, tx, "countries", &next))); }
    let hide = s.prefs.hide_scores;
    remote_row(s, "choose-scores".into(), vec!["choose-scores".into()], None, None);
    let scores = pick("choose-scores".into(), t!("Hide scores"), hide).stop().on_switch(hide, |s: &mut State, tx: &mut Tx| {
        s.prefs.hide_scores = !s.prefs.hide_scores;
        s.prefs.save();
        s.live.revealed.clear();
        s.conceal_scores();
        tx.instant();
    });
    page.child(heading(t!("Countries"), Some(t!("Their channels and streams come first").into())).pt(10.0)).child(row().w(p.width).gap(10.0).flex_wrap().children(list))
        .child(heading(t!("Scores"), Some(t!("On this device").into())).pt(10.0)).child(row().child(scores))
}

/// What a game with no stream or channel says: nothing final while the channel lists are still on their way.
fn not_there(s: &State) -> &'static str {
    if s.live.sport.streams_loading { t!("Checking your streams…") } else { t!("Not on your channels") }
}

#[cfg(test)]
mod slot_tests {
    use super::*;

    /// Games that start together share a time, however many lines they take; one on its own, or over, keeps its own.
    #[test]
    fn games_at_one_time_go_together() {
        let game = |start: i64, done: bool| Event { start, done, ..Default::default() };
        let day = [game(1, true), game(2, false), game(5, false), game(5, false), game(5, false), game(7, false)];
        let day: Vec<Ev> = day.iter().collect();
        let of = |n: usize| slots(&day, n).into_iter().map(|x| (x.at, match x.kind { Together::Own => 'o', Together::Head => 'h', Together::More => 'm' })).collect::<Vec<_>>();
        assert_eq!(of(2), [(0..2, 'o'), (2..4, 'h'), (4..5, 'm'), (5..6, 'o')]);
        assert_eq!(of(1), [(0..1, 'o'), (1..2, 'o'), (2..3, 'h'), (3..4, 'm'), (4..5, 'm'), (5..6, 'o')]);
        let over: Vec<Event> = (0..2).map(|_| game(1, true)).collect();
        assert_eq!(slots(&over.iter().collect::<Vec<_>>(), 2).len(), 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(live: bool, done: bool, stream: bool) -> Event {
        Event {
            id: "g".into(), sport: "nba".into(), title: "One at Two".into(), start: crate::net::wall_ms() - 5 * MIN, days: 1, live, done,
            ways: if stream { vec![Way { title: "Channel".into(), keys: vec!["p|1".into()], count: 1, ..Default::default() }] } else { vec![] },
            ..Default::default()
        }
    }

    fn runtime(size: (f32, f32), e: Event) -> rune::Runtime<State> {
        let app = rune::App::new(rune::AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.dest = crate::Dest::Live;
        s.live.now = crate::net::wall_ms();
        s.live.sport = SportFeed {
            loaded: true, followed: vec!["nba".into()],
            sports: vec![SportInfo { key: "nba".into(), label: "NBA".into(), teams: true, ..Default::default() }],
            events: vec![e], ..Default::default()
        };
        s.live.details.insert("g".into(), (f64::MAX, None));
        s.live.tables.insert("nba".into(), (f64::MAX, None));
        s.live.months.insert(month_first(day_of(crate::net::wall_ms()), 0), (f64::MAX, None));
        s.live.sport_at = f64::MAX;
        s.live.tv_at = f64::MAX;
        s.live.browse_at = f64::MAX;
        s.live.now_at = f64::MAX;
        s.live.refresh = f64::MAX;
        s.asked.at = f64::MAX;
        s.server_due = f64::MAX;
        s.live.view = View::Game("g".into());
        let mut rt = rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0));
        rt.hooks.on_key_capture = Some(crate::on_key);
        rt.hooks.on_key_up_capture = Some(crate::on_key_up);
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        rt
    }

    fn has(rt: &rune::Runtime<State>, key: &str) -> bool {
        rt.presented(key).is_some() || rt.elements().iter().any(|e| e.key.as_deref() == Some(key) || e.path.split('/').any(|p| p == key))
    }

    fn frames(rt: &mut rune::Runtime<State>, n: usize) { for _ in 0..n { rt.frame(1.0 / 60.0); } }

    fn focus_press(rt: &mut rune::Runtime<State>, key: &str) {
        let k = key.to_string();
        rt.update(|_, tx| tx.focus_when_shown(k, true));
        frames(rt, 10);
        assert_eq!(rt.core().focused_key().unwrap_or_default().to_string(), key, "focus reached {key}");
        let ev = rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() };
        rt.key(ev.clone());
        rt.key_up(ev);
        frames(rt, 14);
    }

    #[test]
    fn a_live_game_with_a_stream_offers_watch_alongside_and_ended_or_streamless_ones_do_not() {
        let size = if on_tv() { (960.0, 540.0) } else if phone_layout() { (412.0, 900.0) } else { (1400.0, 900.0) };
        for (live, done, stream, want) in [(true, false, true, true), (false, true, true, false), (true, false, false, false)] {
            let e = game(live, done, stream);
            assert_eq!(game_can_alongside(&e), want, "live={live} done={done} stream={stream} decides the predicate");
            let rt = runtime(size, e);
            assert_eq!(has(&rt, "game-alongside"), cfg!(engine) && want, "live={live} done={done} stream={stream}: only a live game with a stream shows Watch alongside");
            if !want { assert!(!has(&rt, "game-alongside"), "no dead row when there is no Watch"); }
        }
    }

    #[test]
    #[cfg(engine)]
    fn game_alongside_follows_watch_and_opens_the_chooser_without_playing() {
        // Narrow: beside Watch, after it. Wide: in the Watch panel's heading.
        for size in [(412.0, 900.0), (960.0, 540.0), (1400.0, 900.0)] {
            let mut rt = runtime(size, game(true, false, true));
            if let (Some(watch), Some(alongside)) = (rt.presented("game-watch"), rt.presented("game-alongside")) {
                let (watch, alongside) = (watch.0, alongside.0);
                assert!(alongside[0] >= watch[0] + watch[2] - 0.5, "{size:?}: Watch alongside follows Watch across the row: {watch:?} {alongside:?}");
                assert!((alongside[1] - watch[1]).abs() < 1.0, "{size:?}: beside Watch, not under it");
            }
            assert!(has(&rt, "game-alongside"), "{size:?}: live game with a stream has the entry");
            focus_press(&mut rt, "game-alongside");
            assert!(rt.state.mv_chooser && rt.state.multiview.is_some(), "{size:?}: pressing it opens the chooser");
            assert!(rt.state.play.is_none(), "{size:?}: nothing starts before the chooser picks a pane");
        }
    }

    #[cfg(not(engine))]
    #[test]
    fn game_alongside_is_hidden_without_an_engine() {
        let rt = runtime((412.0, 900.0), game(true, false, true));
        assert!(!has(&rt, "game-alongside"), "without an engine the entry is hidden instead of a dead button");
    }

    /// A game's page records the game and every game of each side with the pad shown.
    #[test]
    fn a_games_page_records_the_game_and_its_sides_by_remote() {
        let size = if on_tv() { (960.0, 540.0) } else if phone_layout() { (412.0, 900.0) } else { (1400.0, 900.0) };
        let mut e = game(false, false, true);
        let start = crate::net::wall_ms() + 60 * MIN;
        e.start = start;
        e.sides = vec![
            Club { id: "a".into(), name: "Alpha".into(), short: "A".into(), ..Default::default() },
            Club { id: "b".into(), name: "Beta".into(), short: "B".into(), ..Default::default() },
        ];
        let mut rt = runtime(size, e);
        rt.update(|s, _| s.rec.made_up = true);
        assert!(has(&rt, "rec-game"), "a game with a stream has Record");
        focus_press(&mut rt, "rec-game");
        assert!(rt.state.rec.rules.contains(&format!("game|p|1|{start}")), "the game rule was set: {:?}", rt.state.rec.rules);
        for side in ["a", "b"] {
            let key = format!("rec-team-{side}");
            assert!(has(&rt, &key), "{key}");
            focus_press(&mut rt, &key);
            assert!(rt.state.rec.rules.contains(&format!("team|{side}")), "every game of {side} is recorded: {:?}", rt.state.rec.rules);
        }
        assert!(rt.state.rec.note.is_some(), "the screen acknowledges the rule");
    }

}
