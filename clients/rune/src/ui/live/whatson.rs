//! Live TV's TV tab: your channels on one short timeline, good films elsewhere, last night's programmes to catch up on
//! and the channels that run one show all day. Pictures are the user's own catalogue's, matched by title.
use super::*;
use crate::{t, tf, tp};
use crate::{prefs::Reminder, TvContextAction, TvFocusContext};
use std::rc::Rc;

const KINDS: [&str; 6] = ["Everything", "Movies", "Shows", "News", "Documentary", "Kids"];

/// "1 h 40 min left, movie", "11:05 am, movie".
fn note(g: &Guide, x: &Prog, about: &About) -> String {
    let when = if x.1 <= g.now { return t!("Ended").to_owned() } else if x.0 <= g.now { tf!("live.left", "time" => length(x.1 - g.now)) } else { clock(x.0) };
    if about.film { tf!("live.movieAt", "time" => when) } else { when }
}

fn backdrop(a: &About) -> Option<String> { a.art.as_ref().and_then(|a| a.backdrop.clone().or(a.poster.clone())) }

fn frame(s: &State, src: Option<&str>, w: f32, h: f32, r: f32) -> El { art(s, src, if w > 260.0 { "w780" } else { "w500" }, el().size(w, h).radius(r).clip_rounded(r).fill(c(0x242424))) }

/// Whether a channel's logo is here to draw: some never load.
pub(super) fn has_mark(s: &State, logo: &Option<String>) -> bool { logo.as_ref().is_some_and(|u| s.images.get(&s.handle, &channel_logo(u)).is_some()) }
/// The one size a channel's logo is kept in, whatever shows it.
pub(super) fn channel_logo(url: &str) -> String { fitted(crate::net::url(url), 74.0) }

/// A channel's logo at its own shape within `w` by `h`, so what holds it can stand it at an edge or in the middle; its
/// name where it has none.
pub(super) fn mark(s: &State, logo: &Option<String>, name: &str, w: f32, h: f32, size: f32) -> El {
    match logo.as_ref().map(|u| channel_logo(u)).and_then(|u| Some((s.images.get(&s.handle, &u)?, u))) {
        Some((img, url)) => {
            let [iw, ih] = img.size().map_or([w, h], |[a, b]| [a.max(1) as f32, b.max(1) as f32]);
            let fit = (w / iw).min(h / ih);
            super::parts::logo(el().size(iw * fit, ih * fit), &url, &img)
        }
        None => label(name.to_string(), size, 700.0, c(INK)).wrap().max_lines(2).max_w(w),
    }
}

/// What stands where a picture is missing: the channel's logo or name in the middle.
fn stand_in(s: &State, face: El, logo: &Option<String>, name: &str, w: f32, h: f32, size: f32) -> El { face.center().child(mark(s, logo, name, w, h, size).align(Align::Center)) }

impl Guide {
    fn programmes(&self, card: usize) -> &[Prog] { self.tv.cards.get(card).map_or(&[], |c| &c.on) }

    pub(super) fn showing(&self, card: usize) -> Option<&Prog> { self.programmes(card).iter().find(|p| p.0 <= self.now && p.1 > self.now) }

    fn chosen_programme(&self, list: &[usize]) -> Option<(usize, &Prog)> {
        self.programme.as_ref().and_then(|(key, start)| {
            let card = self.tv.cards.iter().position(|c| c.key == *key)?;
            self.programmes(card).iter().find(|x| x.0 == *start && x.1 > self.now).map(|x| (card, x))
        }).or_else(|| list.iter().filter_map(|&i| self.showing(i).map(|x| (i, x))).max_by_key(|(_, x)| { let a = self.about(x); (x.1 - self.now > 10 * MIN, a.film, a.art.is_some()) }))
    }

    /// Films core found that are still on.
    fn good_films(&self) -> Vec<usize> { self.tv.films.iter().copied().filter(|&i| self.showing(i).is_some_and(|x| self.about(x).film)).collect() }

    /// "Australian": the country whose main channels are shown.
    fn home(&self) -> String { self.tv.regions.first().map_or_else(String::new, |r| of_country(r)) }
}

fn watch_card(s: &mut State, card: usize) {
    if let Some(key) = s.live.tv.cards.get(card).map(|c| c.key.clone()) { s.watch_tv(&key); }
}

/// The copy whose catch-up reaches back to `start`.
fn catch_up(g: &Guide, card: usize, start: i64) -> Option<String> {
    g.tv.cards.get(card)?.archive.as_ref().filter(|(_, days)| g.now - start < days * DAY).map(|(key, _)| key.clone())
}

fn film_reminder(g: &Guide, card: usize, x: &Prog) -> Reminder {
    let cd = &g.tv.cards[card];
    Reminder { id: format!("{}|{}", cd.key, x.0), title: tf!("live.titleOnChannel", "title" => &x.2, "channel" => &cd.name), at: x.0, keys: cd.keys.clone() }
}

/// A programme the viewer has as a film or a show of their own.
fn own_title(about: &About) -> Option<crate::model::Card> {
    let a = about.art.as_ref().filter(|a| a.have)?;
    Some(crate::model::Card { key: format!("{}:{}", if about.film { "movie" } else { "show" }, a.id), tmdb: Some(a.id), show: !about.film, title: a.title.clone(), year: a.year, poster: a.poster.clone(), backdrop: a.backdrop.clone(), ..Default::default() })
}

/// What there is to do with a programme, for a hold: what a wide page's panel has. `start`: which of the channel's it is;
/// without one, its streams.
fn programme_menu(s: &State, channel: &str, start: Option<i64>, me: &str) -> Option<TvFocusContext> {
    let g = &s.live;
    let card = g.tv.cards.iter().position(|c| c.key == channel)?;
    let cd = &g.tv.cards[card];
    let x = start.and_then(|at| g.programmes(card).iter().find(|x| x.0 == at));
    let live = x.is_none_or(|x| x.0 <= g.now);
    let mut actions = Vec::new();
    if live && x.is_some() { actions.push(TvContextAction::LiveChannel(cd.key.clone())); }
    if let Some((x, key)) = x.filter(|_| live).and_then(|x| Some((x, catch_up(g, card, x.0)?))) {
        actions.push(TvContextAction::LivePast { title: x.2.clone(), channel: cd.name.clone(), key, start: x.0, end: x.1 });
    }
    if live && (x.is_none() || cd.keys.len() > 1) { actions.push(TvContextAction::LiveStreams(Rc::new(Offer::channel(&cd.key, &cd.name, &cd.keys)))); }
    if let Some(x) = x {
        if !live { actions.push(TvContextAction::LiveRemind(Rc::new(film_reminder(g, card, x)))); }
        if let Some(own) = own_title(&g.about(x)) { actions.push(TvContextAction::OpenTitle(Rc::new(own))); }
        if let Some(n) = g.programmes(card).iter().find(|n| n.0 >= x.1 - MIN) { actions.push(TvContextAction::LiveRemind(Rc::new(film_reminder(g, card, n)))); }
    }
    Some(TvFocusContext { key: me.to_string(), title: x.map_or_else(|| cd.name.clone(), |x| x.2.clone()), subtitle: if x.is_some() { cd.name.clone() } else { String::new() }, actions })
}

pub(super) fn page(s: &State, w: f32) -> El {
    let p = Page::of(w);
    let g = &s.live;
    if g.tv.cards.is_empty() {
        let words = if g.tv.failed { t!("Couldn’t load channels. Retrying…") } else if g.tv.loaded && !g.tv.loading { t!("No channels yet. Check your playlists in Settings.") } else { t!("Loading channels…") };
        // No channels at all: the way to some is here, not in Settings.
        let bare = g.tv.loaded && !g.tv.loading && s.playlists.as_ref().is_some_and(|l| l.is_empty());
        let words = if bare { t!("No channels yet.") } else { words };
        let add = bare.then(|| { let b = pick("tv-add-source".into(), t!("Add a source"), true).stop(); if p.tv() { b.autofocus() } else { b } }
            .on_press(|s: &mut State, tx: &mut Tx| s.set_up(crate::ui::setup::Step::Choose, tx)));
        return scroll_page(p, 14.0).children(switch(s).map(|t| row().child(t))).child(blank(p, words)).children(add.map(|b| row().w(p.width).justify_center().child(b)));
    }
    match p.fit { Fit::Phone => phone_page(s, p), _ => wide_page(s, p) }
}

fn kind_name(i: usize) -> &'static str {
    match i { 0 => t!("Everything"), 1 => t!("Movies"), 2 => t!("Shows"), 3 => t!("News"), 4 => t!("Documentary"), _ => t!("Kids") }
}

fn kinds(s: &State) -> Vec<El> {
    KINDS.iter().enumerate().map(|(i, _)| pick(format!("tv-kind-{i}"), kind_name(i), s.live.kind as usize == i).stop().on_choose(move |s: &mut State, tx: &mut Tx| { s.live.kind = i as u8; tx.instant(); })).collect()
}

/// The rows the chosen kind asks for: (title, note, channels).
fn sections(g: &Guide) -> Vec<(String, Option<String>, Vec<usize>, bool)> {
    let (lead, mine) = (&g.tv.lead, g.tv.mine);
    let title = if mine { t!("Your channels").to_owned() } else { tf!("live.mainChannels", "country" => g.home()) };
    let main = |list: Vec<usize>| (tf!("live.mainChannels", "country" => g.home()), None, list, false);
    let mut out = match g.kind {
        1 => {
            let film = |i: &usize| g.programmes(*i).iter().any(|x| x.1 > g.now && x.0 < g.now + 3 * HOUR && g.about(x).film);
            vec![(title, None, lead.iter().copied().filter(film).collect(), mine), (t!("Good movies on other channels").to_owned(), Some(t!("Rated 7 or higher").to_owned()), g.good_films(), false)]
        }
        2 => vec![(title, None, lead.iter().copied().filter(|&i| g.programmes(i).iter().any(|x| x.1 > g.now && !g.about(x).film)).collect(), mine)],
        3 => vec![(t!("News").to_owned(), None, g.tv.news.clone(), false)],
        4 => vec![(t!("Documentary").to_owned(), None, g.tv.documentary.clone(), false)],
        5 => vec![(t!("Kids").to_owned(), None, g.tv.kids.clone(), false)],
        _ => vec![(title, None, lead.clone(), mine), main(g.tv.main.clone()), (t!("Good movies on other channels").to_owned(), Some(t!("Rated 7 or higher").to_owned()), g.good_films().into_iter().take(2).collect(), false)],
    };
    // The first stays even when it's empty: it's where channels are chosen.
    let mut n = 0;
    out.retain(|x| { n += 1; n == 1 || !x.2.is_empty() });
    out
}

fn open_picker(s: &mut State, tx: &mut Tx) {
    let g = &mut s.live;
    // A guess until core says (`load_browse`): the TV page's own, when they are the viewer's.
    g.order = g.tv.mine.then(|| g.tv.lead.iter().map(|&i| { let c = &g.tv.cards[i]; Mark { key: c.key.clone(), name: c.name.clone(), logo: c.logo.clone() } }).collect());
    g.region = None;
    g.channel_kind = None;
    s.live_view(View::Picker, tx);
}

/// Whose channels are shown, and the way to choose others.
fn whose(g: &Guide) -> El {
    let names = g.tv.regions.iter().map(|r| country(r)).collect::<Vec<_>>().join(", ");
    pick("tv-regions".into(), if names.is_empty() { t!("Countries") } else { &names }, false).stop().on_press(|s: &mut State, tx: &mut Tx| sport::open_choose(s, tx))
}

// ---- wide ------------------------------------------------------------------------------------------------------------------

const LEAD: f32 = 74.0;

/// A channel row's trailing Watch alongside button: reserved on every row, so the timelines stay in line.
fn row_action_w() -> f32 { if cfg!(engine) { 44.0 } else { 0.0 } }

/// A channel's Watch alongside button: opens the chooser without starting the channel.
fn alongside_button(key: String, size: f32) -> El {
    let from = key.clone();
    let button = el().key(key).role("button").label("Watch alongside").size(size, size).radius(size / 2.0).center().cursor(Cursor::Pointer)
        .fill(white(0.12)).hover_fill(white(0.2)).press_fill(white(0.28)).help("Watch alongside")
        .child(icon(&icons::PLUS, size * 0.45).color(c(INK))).stop();
    #[cfg(engine)]
    let button = button.on_press(move |s: &mut State, tx: &mut Tx| s.open_alongside(&from, tx));
    #[cfg(not(engine))]
    let _ = from;
    button
}

fn wide_page(s: &State, p: Page) -> El {
    let g = &s.live;
    let end = row().gap(10.0).child(whose(g))
        .child(pick("tv-all".into(), t!("All channels"), false).stop().on_press(|s: &mut State, tx: &mut Tx| s.live_view(View::Channels, tx)));
    let top = if p.wide() || tabs_above() { ends(row().w(p.width).gap(24.0).items_center().children(switch(s)).child(chips(p, "tv-kinds", kinds(s)).grow(1.0)).child(end), "live-tab-0".into(), "tv-all".into()) }
        else { col().gap(14.0).child(row().w(p.width).items_center().children(switch(s)).child(el().grow(1.0)).child(end)).child(chips(p, "tv-kinds", kinds(s))) };
    // The times stay at the top while the channels under them scroll.
    const TIMES: f32 = 32.0;
    let mut page = scroll_page(p, 16.0).scroll_margin(live_page_top() + if p.tv() { 16.0 } else { 8.0 } + TIMES).child(cover(p, 16.0)).child(top);
    let tops = (0..3).map(|i| format!("live-tab-{i}")).chain((0..KINDS.len()).map(|i| format!("tv-kind-{i}"))).chain(["tv-regions".to_string(), "tv-all".into()]).collect();
    sport::remote_row(s, "live-tabs-tv".into(), tops, Some("live-tab-1".into()), None);
    // Four and three quarter hours, from the half hour before last.
    let from = (g.now - 20 * MIN).div_euclid(30 * MIN) * 30 * MIN;
    let span_w = (p.width - LEAD - row_action_w()).max(1.0);
    let scale = span_w / if p.wide() { 285.0 } else { 200.0 };
    let x = |t: i64| ((t - from) as f32 / MIN as f32) * scale;
    let (at, half) = (x(g.now), 30.0 * scale);
    let mut ruler = el().w(span_w).h(26.0).ml(LEAD);
    for n in 0..(span_w / half) as i64 + 1 {
        let t = from + n * 30 * MIN;
        if x(t) + 60.0 < span_w && (x(t) + 28.0 - at).abs() > 58.0 { ruler = ruler.child(label(clock(t), 13.0, 500.0, c(DIM)).absolute(x(t), 4.0)); }
    }
    ruler = ruler.child(now_pill(g.now).absolute(at - 25.0, 1.0));
    let sections = sections(g);
    let shown: Vec<usize> = sections.iter().flat_map(|x| x.2.iter().copied()).collect();
    let focus = g.chosen_programme(&shown);
    let mut board = col().w(p.width).gap(8.0).child(held_strip(el().key("tv-times").w(p.width).h(TIMES)).sticky_top(live_page_top()).child(ruler));
    for (n, (title, sub, list, mine)) in sections.into_iter().enumerate() {
        if list.is_empty() && n > 0 { continue; }
        let key = format!("tv-rows-{title}");
        let most = if g.more.contains(&key) { usize::MAX } else if g.kind == 0 { 5 } else { 8 };
        let mut head = heading(&title, sub).key(format!("tv-head-{n}")).h(38.0);
        if g.kind == 0 && n == 0 { head = head.child(pick("tv-edit".into(), if mine { t!("Edit") } else { t!("Choose yours") }, false).h(30.0).fill(c(0x1D1D1D)).stop().on_press(|s: &mut State, tx: &mut Tx| open_picker(s, tx))); }
        if list.len() > most {
            let (k, cd) = (key.clone(), &g.tv.cards[list[most]].key);
            let next = g.showing(list[most]).map_or(format!("prog-none-{cd}"), |x| format!("prog-{cd}-{}", x.0));
            head = head.child(see_all(key.clone(), list.len()).stop().on_press(move |s: &mut State, tx: &mut Tx| show_more(s, tx, &k, &next)));
        }
        let buttons = [(g.kind == 0 && n == 0).then(|| "tv-edit".to_string()), (list.len() > most).then(|| format!("{key}-all"))].into_iter().flatten().collect();
        sport::remote_row(s, format!("head-{key}"), buttons, None, (n == 0).then_some("live-tab-1"));
        board = board.child(head);
        if list.is_empty() { board = board.child(label(t!("Nothing on your channels right now."), 14.0, 400.0, c(DIM)).wrap()); }
        // Now runs behind the rows, and stops short of the headings' words.
        let now = el().w(1.5).pin(Some(LEAD + at - 0.75), Some(0.0), None, Some(0.0)).fill(c(0xD0393F));
        board = board.child(col().w_full().gap(8.0).child(now).children(list.iter().take(most).map(|&card| channel_row(s, p, card, from, scale, focus.filter(|_| !p.tv()).map(|(c, x)| (c, x.0))))));
    }
    page = page.child(board);
    let room = p.main();
    let mut left = col().w(room).gap(12.0);
    if matches!(g.kind, 0..=2) { left = left.children(last_night(s, p, room)); }
    if matches!(g.kind, 0 | 2 | 5) { left = left.children(always_on(s, p, room)); }
    if g.kind == 0 { left = left.children(news(s, p, room)); }
    let mut body = row().w(p.width).items_start().gap(28.0).pt(8.0).child(left);
    if let Some((card, x)) = focus.filter(|_| p.beside()) { body = body.child(programme(s, p, card, x, &shown)); }
    page.child(body)
}

/// One channel's programmes across the timeline; what's on now is lighter, with a picture where the catalogue has one.
fn channel_row(s: &State, p: Page, card: usize, from: i64, scale: f32, focus: Option<(usize, i64)>) -> El {
    const H: f32 = 64.0;
    let g = &s.live;
    let cd = &g.tv.cards[card];
    let width = (p.width - LEAD - row_action_w()).max(1.0);
    let mut line = el().w(width).h(H).clip_rounded(0.0);
    let mut any = false;
    let mut stops = Vec::new();
    let list = g.programmes(card);
    let mut i = 0;
    while i < list.len() {
        // Short repeats run together: "2 episodes".
        let (start, mut stop, title) = (list[i].0, list[i].1, list[i].2.clone());
        let mut same = 1;
        while i + same < list.len() && list[i + same].2 == title && list[i + same].0 - stop < 10 * MIN && start > g.now && stop - start < 45 * MIN { stop = list[i + same].1; same += 1; }
        let x = &list[i];
        i += same;
        let (a, b) = (((start - from) as f32 / MIN as f32 * scale).max(0.0), ((stop - from) as f32 / MIN as f32 * scale).min(width));
        if b - a < 6.0 { continue; }
        any = true;
        let w = b - a - 5.0;
        let live = start <= g.now && stop > g.now;
        let about = g.about(x);
        let on = focus == Some((card, start));
        let mut sub = note(g, x, &about);
        if same > 1 { sub = tp!("live.episodes", same, "sub" => &sub); }
        let me = format!("prog-{}-{start}", cd.key);
        let mut tile = row().key(me.clone()).absolute(a, 0.0).size(w, H).radius(10.0).clip_rounded(10.0).cursor(Cursor::Pointer).role("button").label(format!("{title}, {sub}")).help(tf!("live.programmeTimes", "title" => &title, "start" => clock(start), "stop" => clock(stop)));
        tile = tile.fill(c(if live { 0x2C2C2C } else { 0x181818 })).hover_fill(c(if live { 0x363636 } else { 0x222222 })).press_fill(c(if live { 0x404040 } else { 0x2C2C2C }));
        if stop <= g.now { tile = tile.opacity(0.6); }
        if let Some(src) = backdrop(&about).filter(|_| w > 250.0) { tile = tile.child(art(s, Some(&src), "w300", el().w(108.0).h(H))); }
        if w > 70.0 { tile = tile.child(col().grow(1.0).shrink().px(14.0).justify_center().h_full().gap(4.0).child(lit_ink(label(title.clone(), 15.0, 600.0, c(INK)).wrap().min_w(0.0))).child(lit_ink(label(sub, 13.0, 400.0, c(DIM)).wrap().min_w(0.0)))); }
        if on { tile = tile.border(2.0, c(PAPER)); }
        // On a TV the panel is further down than the screen shows: a press plays it, or sets its reminder.
        let (wide, key) = (p.beside(), cd.key.clone());
        if stop > g.now {
            stops.push((me.clone(), (a + b) / 2.0));
            // The row clips a ring to its own edges, so the whole tile is white under the remote.
            tile = lit(tile, false);
            tile = tile.stop().on_press(move |s: &mut State, tx: &mut Tx| {
                // A press chooses it for the panel; where there's no panel, it plays what's on.
                if wide { s.live.programme = Some((key.clone(), start)); tx.instant(); }
                else if live { watch_card(s, card); }
                else if let Some(x) = s.live.programmes(card).iter().find(|x| x.0 == start) { let r = film_reminder(&s.live, card, x); s.toggle_reminder(r); }
            });
            let key = cd.key.clone();
            tile = menu(tile, move |s| programme_menu(s, &key, Some(start), &me));
        }
        line = line.child(tile);
    }
    if !any {
        let me = format!("prog-none-{}", cd.key);
        stops.push((me.clone(), 0.0));
        let words = if g.tv.guide_loading { t!("Loading guide…").to_owned() } else { tf!("live.watchName", "name" => &cd.name) };
        line = line.child(holds(row().key(me.clone()).label(words.clone()).w(width).h(H).px(16.0).radius(10.0).items_center().fill(c(0x181818)).hover_fill(c(0x222222)).press_fill(c(0x2C2C2C)).cursor(Cursor::Pointer)
            .child(label(words, 14.0, 500.0, c(DIM))).stop().on_press(move |s: &mut State| watch_card(s, card)), &me, Offer::channel(&cd.key, &cd.name, &cd.keys)));
    }
    // On a TV the trailing Watch alongside button is a stop after the programmes, so Right reaches it.
    if on_tv() && cfg!(engine) && !cd.keys.is_empty() { stops.push((format!("watch-alongside-{}", cd.key), width + row_action_w() / 2.0)); }
    sport::remote_line(s, format!("tvrow-{}", cd.key), stops, None);
    let name = |e: El| if p.tv() { e } else { e.stop() };
    let name = name(col().key("chan").role("button").label(tf!("live.watchName", "name" => &cd.name)).w(LEAD).h(H).justify_center().cursor(Cursor::Pointer).help(tf!("live.watchName", "name" => &cd.name)).child(mark(s, &cd.logo, &cd.name, if cd.logo.is_some() { 58.0 } else { 66.0 }, 40.0, 12.5))).on_press(move |s: &mut State| watch_card(s, card));
    let action_w = row_action_w();
    let action = (action_w > 0.0).then(|| row().w(action_w).h(H).justify_center().items_center()
        .children((!cd.keys.is_empty()).then(|| alongside_button(format!("watch-alongside-{}", cd.key), tall(38.0)))));
    row().key(format!("tvrow-{}", cd.key)).w(p.width).child(name).child(line).children(action)
}

/// What's chosen: its picture, and every way to see it.
fn programme(s: &State, p: Page, card: usize, x: &Prog, shown: &[usize]) -> El {
    let g = &s.live;
    let cd = &g.tv.cards[card];
    let about = g.about(x);
    let live = x.0 <= g.now;
    let wide = p.panel - 48.0;
    let mut b = panel(p);
    if let Some(src) = backdrop(&about) { b = b.child(frame(s, Some(&src), wide, (wide * 0.5625).floor(), 10.0)); }
    let year = about.art.as_ref().and_then(|a| a.year).filter(|_| about.film);
    let kinds = match (about.film, year) { (true, Some(y)) => Some(tf!("live.movieYear", "year" => y)), (true, None) => Some(t!("Movie").to_owned()), _ => None };
    let on = if live {
        match &kinds { Some(kind) => tf!("live.movieOnUntil", "kind" => kind, "channel" => &cd.name, "time" => clock(x.1)), None => tf!("live.onUntil", "channel" => &cd.name, "time" => clock(x.1)) }
    } else {
        match &kinds { Some(kind) => tf!("live.movieOnAt", "kind" => kind, "channel" => &cd.name, "time" => clock(x.0)), None => tf!("live.onAt", "channel" => &cd.name, "time" => clock(x.0)) }
    };
    b = b.child(row().w_full().gap(12.0).items_center().child(label(x.2.clone(), 25.0, 700.0, c(INK)).wrap().max_lines(3).grow(1.0).shrink()).children(cd.logo.is_some().then(|| mark(s, &cd.logo, &cd.name, 48.0, 42.0, 13.0))))
        .child(label(on, 14.0, 400.0, c(DIM)).wrap());
    if live { b = b.child(el().w_full().py(4.0).child(bar(done_bar(g.now, x), 4.0))); }
    if let Some(k) = cd.keys.first() {
        let (source, stream) = crate::recordings::stream_parts(k);
        b = b.child(row().w_full().pt(4.0).child(crate::ui::recordings::programme_button(s, "prog-record", &x.2, source, stream, &cd.name, x.0, x.1)));
    }
    let mut first = true;
    let mut add = |b: El, key: &str, title: String, sub: String, f: Box<dyn Fn(&mut State, &mut Tx)>| {
        let l = line(Line { key: key.to_string(), title: title.clone(), sub, note: None, first, play: true }).role("button").label(title);
        first = false;
        b.child(l.stop().on_press(move |s: &mut State, tx: &mut Tx| f(s, tx)))
    };
    if live {
        if let Some(key) = catch_up(g, card, x.0) {
            let (t, ch, start, end) = (x.2.clone(), cd.name.clone(), x.0, x.1);
            b = add(b, "prog-start", t!("Start from the beginning").into(), tf!("live.catchUp", "channel" => &cd.name), Box::new(move |s, _| s.watch_past(&t, &ch, &key, start, end)));
        }
        b = add(b, "prog-live", t!("Watch live").into(), tf!("live.left", "time" => length(x.1 - g.now)), Box::new(move |s, _| watch_card(s, card)));
        #[cfg(engine)]
        if !cd.keys.is_empty() {
            // The same Plus icon as Watch alongside on the player and channel cards; the page's line look.
            b = b.child(row().key("watch-alongside").role("button").label("Watch alongside").w_full().min_h(58.0).py(9.0).px(16.0).gap(14.0).radius(11.0).items_center()
                .fill(c(ROW_FILL)).hover_fill(c(0x303030)).press_fill(c(0x3A3A3A)).cursor(Cursor::Pointer)
                .child(icon(&icons::PLUS, 16.0).color(c(INK))).child(col().grow(1.0).shrink().child(label("Watch alongside", 15.0, 600.0, c(INK))))
                .stop().on_press(|s: &mut State, tx: &mut Tx| s.open_alongside("watch-alongside", tx)));
        }
        if cd.keys.len() > 1 {
            let offer = Offer::channel(&cd.key, &cd.name, &cd.keys);
            b = add(b, "prog-streams", t!("Choose a stream").into(), String::new(), Box::new(move |s, tx| s.choose_stream(offer.clone(), tx)));
        }
    } else {
        let r = film_reminder(g, card, x);
        let set = s.reminded(&r.id);
        b = add(b, "prog-remind", if set { t!("Reminder set").into() } else { t!("Remind me").into() }, tf!("live.atWhere", "time" => clock(x.0), "where" => crate::notices::told_where(s, true)), Box::new(move |s, tx| { s.toggle_reminder(r.clone()); tx.instant(); }));
    }
    if let Some(open) = own_title(&about) {
        let (title, sub) = if about.film { (t!("Play from Movies"), t!("You have this movie")) } else { (t!("Open in Shows"), t!("You have this show")) };
        b = add(b, "prog-have", title.into(), sub.into(), Box::new(move |s, tx| s.open_card(open.clone(), tx)));
    }
    if let Some(n) = g.programmes(card).iter().find(|n| n.0 >= x.1 - MIN) {
        let r = film_reminder(g, card, n);
        let set = s.reminded(&r.id);
        b = b.child(subheading(&tf!("live.nextOn", "name" => &cd.name))).child(line(Line { key: "prog-next".into(), title: n.2.clone(), sub: clock(n.0), note: Some(if set { t!("Reminder set").into() } else { t!("Remind me").into() }), first: false, play: false })
            .stop().on_press(move |s: &mut State, tx: &mut Tx| { s.toggle_reminder(r.clone()); tx.instant(); }));
    }
    let also: Vec<(usize, &Prog)> = shown.iter().filter(|&&i| i != card).filter_map(|&i| g.showing(i).map(|x| (i, x))).filter(|(_, y)| g.about(y).film == about.film && y.2 != x.2).take(2).collect();
    if !also.is_empty() {
        b = b.child(subheading(t!("Also showing")));
        for (i, y) in also {
            let (start, key) = (y.0, g.tv.cards[i].key.clone());
            b = b.child(line(Line { key: format!("also-{i}"), title: y.2.clone(), sub: tf!("live.programmeLeft", "title" => &g.tv.cards[i].name, "time" => length(y.1 - g.now)), note: None, first: false, play: true })
                .stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.programme = Some((key.clone(), start)); tx.instant(); }));
        }
    }
    b
}

// ---- shelves ---------------------------------------------------------------------------------------------------------------

/// One of a shelf's pictures: its title, a line under it, the picture, and whose logo stands in for a missing one.
struct Pic<'a> { title: &'a str, sub: String, src: Option<&'a str>, channel: &'a str, logo: &'a Option<String> }

/// The two shelves of pictures. A card is made from its place on the shelf, so only those drawn are made.
#[derive(Clone, Copy, PartialEq)]
enum Shelf { Night, Loops }

impl Shelf {
    fn key(self) -> &'static str { if self == Shelf::Night { "night" } else { "loops" } }
    fn count(self, g: &Guide) -> usize { if self == Shelf::Night { g.tv.past.as_ref().map_or(0, |p| p.items.len()) } else { g.tv.loops.len() } }
    fn title(self, g: &Guide) -> String {
        match &g.tv.past { Some(p) if self == Shelf::Night => tf!("live.lastNight", "country" => of_country(p.region.as_deref().unwrap_or(""))), _ => t!("Always on").into() }
    }
    fn sub(self, g: &Guide) -> String {
        match &g.tv.past { Some(p) if self == Shelf::Night => tf!("live.catchUpFor", "days" => plural(p.days.max(1) as usize, Count::Day)), _ => t!("One show, all day").into() }
    }
    fn pic(self, g: &Guide, n: usize) -> Option<Pic<'_>> {
        Some(if self == Shelf::Night {
            let x = g.tv.past.as_ref()?.items.get(n)?;
            Pic { title: &x.title, sub: format!("{}, {}", x.channel, clock(x.start)), src: x.art.as_deref().or(x.poster.as_deref()), channel: &x.channel, logo: &x.logo }
        } else {
            let x = g.tv.loops.get(n)?;
            Pic { title: &x.name, sub: String::new(), src: x.art.as_deref().or(x.poster.as_deref()), channel: &x.name, logo: &x.logo }
        })
    }
    fn play(self, s: &mut State, n: usize) {
        let g = &s.live.tv;
        if self == Shelf::Night {
            if let Some(x) = g.past.as_ref().and_then(|p| p.items.get(n)).cloned() { s.watch_past(&x.title, &x.channel, &x.key, x.start, x.end); }
        } else if let Some(x) = g.loops.get(n).cloned() { s.watch_keys(&x.name, "", std::slice::from_ref(&x.key)); }
    }
    fn card(self, s: &State, n: usize, w: f32, h: f32, small: bool) -> El {
        let Some(x) = self.pic(&s.live, n) else { return el().w(w) };
        poster_card(s, format!("{}-{n}", self.key()), w, h, &x, small).role("button").label(x.title.to_string()).stop().on_press(move |s: &mut State| self.play(s, n))
    }
}

/// A row of cards that swipes, building only those near the screen as the app's other shelves do. `room`: above each
/// card, for it to grow into.
pub(super) fn cards_row(s: &State, line: &str, inset: f32, keys: Vec<String>, w: f32, room: f32, card: impl Fn(&State, usize) -> El + 'static) -> El {
    let slots = keys.clone();
    crate::components::carousel_keys_virtual(s, format!("{line}-cards"), inset, keys, w, move |s, n| el().key(format!("{}-slot", slots[n])).w(w).pt(room).pb(4.0).child(card(s, n)))
}

/// A picture with a title under it; the channel's logo on a plain tile where there's no picture.
fn poster_card(s: &State, key: String, w: f32, h: f32, x: &Pic, small: bool) -> El {
    let (title, sub) = (&x.title, &x.sub);
    let mut face = frame(s, x.src, w, h, if small { 9.0 } else { 11.0 });
    if x.src.is_none() {
        let size = if small { 13.0 } else { 16.0 };
        face = stand_in(s, face, x.logo, x.channel, w * 0.6, h * 0.5, size);
    }
    let mut b = grows(col().key(key).w(w).gap(if small { 3.0 } else { 4.0 }).cursor(Cursor::Pointer)).child(grow_face(face, if small { 9.0 } else { 11.0 })).child(label(title.to_string(), if small { 12.0 } else { 15.0 }, 600.0, c(INK)).wrap().min_w(0.0).pt(if small { 7.0 } else { 5.0 }));
    if !sub.is_empty() { b = b.child(label(sub.to_string(), if small { 11.0 } else { 13.0 }, 400.0, c(DIM)).wrap().min_w(0.0)); }
    b
}

fn shelf_grid(s: &State, p: Page, x: Shelf, w: f32) -> Vec<El> {
    let g = &s.live;
    let n = x.count(g);
    if n == 0 { return vec![]; }
    let (cols, each) = p.columns(w, 170.0, 12.0);
    let most = if g.more.contains(x.key()) { n } else { n.min(cols * if x == Shelf::Night { 2 } else { 1 }) };
    let mut head = heading(&x.title(g), Some(x.sub(g)));
    // Where a card's middle is, by the timeline's measure.
    let middle = |i: usize| i as f32 * (each + 12.0) + each / 2.0 - LEAD;
    if n > most {
        sport::remote_row(s, format!("head-{}", x.key()), vec![format!("shelf-{}-all", x.key())], None, None);
        head = head.child(see_all(format!("shelf-{}", x.key()), n).stop().on_press(move |s: &mut State, tx: &mut Tx| show_more(s, tx, x.key(), &format!("{}-{most}", x.key()))));
    }
    let mut out = vec![head.w(w).h(38.0)];
    for at in (0..most).step_by(cols) {
        sport::remote_line(s, format!("shelf-{}-{at}", x.key()), (at..(at + cols).min(most)).map(|n| (format!("{}-{n}", x.key()), middle(n - at))).collect(), None);
        out.push(row().gap(12.0).children((at..(at + cols).min(most)).map(|n| x.card(s, n, each, (each * 0.5625).floor(), false))));
    }
    out
}

fn last_night(s: &State, p: Page, w: f32) -> Vec<El> { shelf_grid(s, p, Shelf::Night, w) }
fn always_on(s: &State, p: Page, w: f32) -> Vec<El> { shelf_grid(s, p, Shelf::Loops, w) }

fn news(s: &State, p: Page, w: f32) -> Vec<El> {
    let list = &s.live.tv.news;
    if list.is_empty() { return vec![]; }
    let (cols, each) = p.columns(w, 170.0, 12.0);
    sport::remote_line(s, "live-news".into(), list.iter().take(cols).enumerate().map(|(n, i)| (format!("news-{i}"), n as f32 * (each + 12.0) + each / 2.0 - LEAD)).collect(), None);
    vec![heading(t!("News"), None).h(38.0), row().gap(12.0).children(list.iter().take(cols).map(|&i| {
        grow(el().key(format!("news-{i}")).role("button").label(s.live.tv.cards[i].name.clone()).w(each).h(84.0).radius(12.0).center().fill(c(TILE_FILL)).hover_fill(c(0x222222)).press_fill(c(0x2B2B2B)).cursor(Cursor::Pointer).help(s.live.tv.cards[i].name.clone()))
            .child({ let cd = &s.live.tv.cards[i]; mark(s, &cd.logo, &cd.name, if cd.logo.is_some() { each * 0.5 } else { each - 28.0 }, 44.0, 15.0).align(Align::Center) })
            .stop().on_press(move |s: &mut State| watch_card(s, i))
    }))]
}

// ---- a phone --------------------------------------------------------------------------------------------------------------------

fn phone_page(s: &State, p: Page) -> El {
    let g = &s.live;
    let mut page = scroll_page(p, 14.0).children(switch(s)).child(chips(p, "tv-kinds", kinds(s)));
    for (n, (title, sub, list, mine)) in sections(g).into_iter().enumerate() {
        if list.is_empty() && n > 0 { continue; }
        let key = format!("tv-rows-{title}");
        let most = if g.more.contains(&key) { usize::MAX } else if n == 0 { 6 } else { 4 };
        let mut head = heading(if mine { t!("On your channels") } else { &title }, sub).key(format!("tv-head-{n}")).w(p.width).child(el().grow(1.0));
        if n == 0 && g.kind == 0 { head = head.child(pick("tv-edit".into(), if mine { t!("Edit") } else { t!("Choose yours") }, false).stop().on_press(|s: &mut State, tx: &mut Tx| open_picker(s, tx))); }
        page = page.child(head);
        if list.is_empty() { page = page.child(label(t!("Nothing on your channels right now."), 14.0, 400.0, c(DIM)).wrap()); }
        for &card in list.iter().take(most) {
            let cd = &g.tv.cards[card];
            let now = g.showing(card);
            let about = now.map(|x| g.about(x)).unwrap_or_default();
            let src = backdrop(&about);
            let mut face = frame(s, src.as_deref(), 132.0, 75.0, 10.0);
            if src.is_none() { face = stand_in(s, face, &cd.logo, &cd.name, 84.0, 46.0, 13.0); }
            let mut words = col().grow(1.0).shrink().gap(4.0).child(label(now.map(|x| x.2.clone()).unwrap_or_else(|| cd.name.clone()), 16.0, 600.0, c(INK)).wrap().min_w(0.0));
            words = words.child(label(now.map(|x| tf!("live.programmeLeft", "title" => &cd.name, "time" => length(x.1 - g.now))).unwrap_or_else(|| t!("Watch live").to_owned()), 13.0, 400.0, c(DIM)).wrap().min_w(0.0));
            if let Some(x) = now { words = words.child(el().w_full().pt(3.0).child(bar(done_bar(g.now, x), 4.0))); }
            if let (Some(x), Some(k)) = (now, cd.keys.first()) {
                let (source, stream) = crate::recordings::stream_parts(k);
                words = words.child(crate::ui::recordings::programme_button(s, &format!("rec-tv-{}", cd.key), &x.2, source, stream, &cd.name, x.0, x.1));
            }
            let (me, start) = (format!("phone-{}", cd.key), now.map(|x| x.0));
            let options = { let (key, me) = (cd.key.clone(), me.clone()); move |s: &State| programme_menu(s, &key, start, &me) };
            let held = options.clone();
            // The same menu for a tap: nothing else says a hold has one.
            let more = el().key(format!("phone-more-{}", cd.key)).role("button").label(t!("Options")).size(TOUCH, TOUCH).center().radius(12.0).cursor(Cursor::Pointer).press_fill(white(0.14)).help(t!("Options")).child(icon(&icons::MENU, 17.0).color(c(DIM)))
                .stop().on_press(move |s: &mut State, tx: &mut Tx| { let ctx = options(&*s); open_menu(s, ctx, tx); });
            let alongside = (cfg!(engine) && !cd.keys.is_empty()).then(|| alongside_button(format!("watch-alongside-{}", cd.key), TOUCH));
            let card_row = row().key(me.clone()).role("button").label(now.map(|x| x.2.clone()).unwrap_or_else(|| cd.name.clone())).w(p.width).gap(12.0).items_center()
                .cursor(Cursor::Pointer).press_scale(0.98).child(face).child(words).children(alongside).child(more).stop();
            page = page.child(menu(card_row.on_press(move |s: &mut State| watch_card(s, card)), held));
        }
        if list.len() > most { page = page.child(row().child(pick(format!("{key}-all"), &tf!("live.seeAll", "n" => list.len()), false).stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.more.insert(key.clone()); tx.instant(); }))); }
    }
    for x in [Shelf::Night, Shelf::Loops] {
        let n = x.count(g);
        if n == 0 || !(if x == Shelf::Night { g.kind <= 2 } else { matches!(g.kind, 0 | 2 | 5) }) { continue; }
        let keys = (0..n).map(|n| format!("{}-{n}", x.key())).collect();
        // Edge to edge: the page's own inset is the row's.
        page = page.child(heading(&x.title(g), None).pt(6.0)).child(cards_row(s, &format!("shelf-{}", x.key()), p.inset, keys, 168.0, 0.0, move |s, n| x.card(s, n, 168.0, 95.0, false)).w(p.width + 2.0 * p.inset).ml(-p.inset));
    }
    // Whose channels these are, and the rest of them: over the timeline on a wide page.
    page.child(row().pt(6.0).gap(10.0).flex_wrap().child(whose(g)).child(pick("tv-all".into(), t!("All channels"), false).stop().on_press(|s: &mut State, tx: &mut Tx| s.live_view(View::Channels, tx))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_tv(s: &mut State, keys: Vec<String>, start: i64, end: i64) {
        let card = Card { key: "GB:one".into(), name: "One".into(), keys, on: vec![(start, end, "A programme".into())], ..Default::default() };
        s.live.tv = TvFeed { regions: vec!["GB".into()], mine: true, cards: vec![card], lead: vec![0], ..Default::default() };
        s.live.tv.loaded = true;
    }

    fn runtime(size: (f32, f32), fill: impl FnOnce(&mut State)) -> rune::Runtime<State> {
        let app = rune::App::new(rune::AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.dest = crate::Dest::Live;
        s.live.now = crate::net::wall_ms();
        fill(&mut s);
        s.live.view = View::Tv;
        s.live.sport_at = f64::MAX;
        s.live.tv_at = f64::MAX;
        s.live.browse_at = f64::MAX;
        s.live.now_at = f64::MAX;
        s.live.refresh = f64::MAX;
        s.asked.at = f64::MAX;
        s.server_due = f64::MAX;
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
    fn watch_alongside_appears_only_on_a_live_channel_with_streams() {
        let engine = cfg!(engine);
        for size in [(412.0, 900.0), (960.0, 540.0), (1400.0, 900.0)] {
            let rt = runtime(size, |s| { let t = s.live.now; with_tv(s, vec!["p|1".into(), "p|2".into()], t - 10 * MIN, t + 50 * MIN); });
            assert_eq!(has(&rt, "watch-alongside-GB:one"), engine, "{size:?}: a channel with streams has Watch alongside");
            if has(&rt, "prog-live") { assert_eq!(has(&rt, "watch-alongside"), engine, "{size:?}: the channel page offers it beside Watch live"); }
        }
        // No streams: no dead entry, on a card or on the channel page.
        let rt = runtime((1400.0, 900.0), |s| { let t = s.live.now; with_tv(s, vec![], t - 10 * MIN, t + 50 * MIN); });
        assert!(!has(&rt, "watch-alongside-GB:one"), "a streamless channel card has no Watch alongside");
        if has(&rt, "prog-live") { assert!(!has(&rt, "watch-alongside"), "a streamless channel page has no Watch alongside"); }
        // A programme that hasn't started: its page cannot watch it live alongside.
        let rt = runtime((1400.0, 900.0), |s| { let t = s.live.now; with_tv(s, vec!["p|1".into()], t + 10 * MIN, t + 50 * MIN); });
        assert!(!has(&rt, "watch-alongside"), "an upcoming programme's page has no Watch alongside");
    }

    #[cfg(engine)]
    #[test]
    fn watch_alongside_follows_watch_in_focus_order_and_opens_the_chooser_without_playback() {
        // A phone's channel card: the button opens the chooser, not the channel.
        let mut rt = runtime((412.0, 900.0), |s| { let t = s.live.now; with_tv(s, vec!["p|1".into(), "p|2".into()], t - 10 * MIN, t + 50 * MIN); });
        assert!(has(&rt, "watch-alongside-GB:one"), "the phone card has Watch alongside");
        focus_press(&mut rt, "watch-alongside-GB:one");
        assert!(rt.state.mv_chooser && rt.state.multiview.is_some(), "pressing the card's button opens the chooser");
        assert!(rt.state.play.is_none(), "nothing plays before a chooser row is picked");
        // The channel page: below Watch live, before Choose a stream; the same press opens the chooser.
        let mut rt = runtime((1400.0, 900.0), |s| { let t = s.live.now; with_tv(s, vec!["p|1".into(), "p|2".into()], t - 10 * MIN, t + 50 * MIN); });
        if has(&rt, "prog-live") && has(&rt, "watch-alongside") {
            let live = rt.presented("prog-live").unwrap().0;
            let alongside = rt.presented("watch-alongside").unwrap().0;
            let streams = rt.presented("prog-streams").unwrap().0;
            assert!(live[1] < alongside[1] && alongside[1] < streams[1], "Watch alongside follows Watch live: {live:?} {alongside:?} {streams:?}");
            focus_press(&mut rt, "watch-alongside");
            assert!(rt.state.mv_chooser && rt.state.multiview.is_some(), "the page action opens the chooser");
            assert!(rt.state.play.is_none(), "the page action starts nothing");
        } else if !on_tv() {
            assert!(has(&rt, "watch-alongside"), "the wide channel page has Watch alongside");
        }
    }

    #[cfg(not(engine))]
    #[test]
    fn watch_alongside_is_hidden_without_an_engine() {
        let rt = runtime((412.0, 900.0), |s| { let t = s.live.now; with_tv(s, vec!["p|1".into()], t - 10 * MIN, t + 50 * MIN); });
        assert!(!has(&rt, "watch-alongside-GB:one"), "without an engine the card entry is hidden instead of a dead button");
    }

    #[cfg(engine)]
    #[test]
    fn a_tv_reaches_watch_alongside_from_the_last_programme_tile_with_right() {
        if !on_tv() { return; }
        let start = crate::net::wall_ms() - 10 * MIN;
        let mut rt = runtime((960.0, 540.0), move |s| with_tv(s, vec!["p|1".into()], start, start + 50 * MIN));
        rt.hooks.on_key_capture = Some(crate::on_key);
        rt.hooks.on_key_up_capture = Some(crate::on_key_up);
        let tile = format!("prog-GB:one-{start}");
        assert!(has(&rt, &tile), "the live programme tile is drawn");
        let k = tile.clone();
        rt.update(move |_, tx| tx.focus_when_shown(k, true));
        frames(&mut rt, 10);
        assert_eq!(rt.core().focused_key().unwrap_or_default().to_string(), tile, "focus starts on the last tile");
        let right = rune::KeyEvent { key: rune::Key::Right, mods: Default::default() };
        rt.key(right.clone());
        rt.key_up(right);
        frames(&mut rt, 20);
        assert!(has(&rt, "watch-alongside-GB:one"), "the row's Watch alongside button is drawn");
        assert_eq!(rt.core().focused_key().unwrap_or_default().to_string(), "watch-alongside-GB:one", "Right from the last tile reaches the row's Watch alongside");
        let enter = rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() };
        rt.key(enter.clone());
        rt.key_up(enter);
        frames(&mut rt, 20);
        assert!(rt.state.mv_chooser && rt.state.multiview.is_some(), "OK opens the chooser");
        assert!(rt.state.play.is_none(), "OK starts nothing before a chooser row is picked");
    }

    fn programme_panel_view(s: &State, _: &mut rune::Cx<State>) -> El {
        let t = s.live.now;
        let x = (t - 10 * MIN, t + 50 * MIN, "News".to_string());
        programme(s, Page::of(1400.0), 0, &x, &[0])
    }

    /// The TV page's programme panel records with the channel's stream and shows the default pad.
    #[test]
    fn a_programme_panel_records_with_its_stream_and_pad() {
        let size = if on_tv() { (960.0, 540.0) } else if crate::ui::forced_phone() { (412.0, 900.0) } else { (1400.0, 900.0) };
        let app = rune::App::new(rune::AppSpec::without_init("t", size, programme_panel_view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.rec.made_up = true;
        let t = crate::net::wall_ms();
        s.live.now = t;
        s.live.tv.cards = vec![Card { key: "GB:one".into(), name: "One".into(), keys: vec!["p|1".into()], on: vec![(t - 10 * MIN, t + 50 * MIN, "News".into())], ..Default::default() }];
        let mut rt = rune::Runtime::new(s, programme_panel_view, size, rune::Env::new(true, 1.0));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert!(has(&rt, "prog-record"), "the programme panel has Record");
        assert!(rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("Starts 2 min early · Ends 5 min late"))), "the pad is shown");
        rt.update(|_, tx| tx.focus("prog-record", true));
        frames(&mut rt, 4);
        let ev = rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() };
        rt.key(ev.clone());
        rt.key_up(ev);
        frames(&mut rt, 6);
        assert!(rt.state.rec.rules.contains(&format!("programme|p|1|{}", t - 10 * MIN)), "the programme rule was set: {:?}", rt.state.rec.rules);
    }

}
