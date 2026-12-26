//! Live TV's TV tab: your channels on one short timeline, good films elsewhere, last night's programmes to catch up on
//! and the channels that run one show all day. Pictures are the user's own catalogue's, matched by title.
use super::*;
use crate::prefs::Reminder;

type Prog = (i64, i64, String);

const KINDS: [&str; 6] = ["Everything", "Films", "Shows", "News", "Documentary", "Kids"];

/// "1 h 40 min left, film", "11:05 am, film".
fn note(g: &Guide, x: &Prog, about: &About) -> String {
    let t = if x.1 <= g.now { return "Ended".into() } else if x.0 <= g.now { format!("{} left", length(x.1 - g.now)) } else { clock(x.0) };
    if about.film { format!("{t}, film") } else { t }
}

fn backdrop(a: &About) -> Option<String> { a.art.as_ref().and_then(|a| a.backdrop.clone().or(a.poster.clone())) }

fn frame(s: &State, src: Option<&str>, w: f32, h: f32, r: f32) -> El { art(s, src, if w > 260.0 { "w780" } else { "w500" }, el().size(w, h).radius(r).clip_rounded(r).fill(c(0x242424))) }

/// Whether the channel's logo is here to draw: some never load.
pub(super) fn has_mark(s: &State, card: &Card) -> bool { card.logo.as_ref().is_some_and(|u| s.images.get(&s.handle, u).is_some()) }

/// A channel's logo at its own shape within `w` by `h`, so what holds it can stand it at an edge or in the middle; its
/// name where it has none.
pub(super) fn mark(s: &State, card: &Card, w: f32, h: f32, size: f32) -> El {
    match card.logo.as_ref().and_then(|u| s.images.get(&s.handle, u)) {
        Some(img) => {
            let [iw, ih] = img.size().map_or([w, h], |[a, b]| [a.max(1) as f32, b.max(1) as f32]);
            let fit = (w / iw).min(h / ih);
            el().size(iw * fit, ih * fit).pixels_fit(img.pixels(), SurfaceFit::Fit)
        }
        None => label(card.name.clone(), size, 700.0, c(INK)).wrap().max_lines(2).max_w(w),
    }
}

/// What stands where a picture is missing: the channel's logo or name in the middle.
fn stand_in(s: &State, face: El, card: &Card, w: f32, h: f32, size: f32) -> El { face.center().child(mark(s, card, w, h, size).align(Align::Center)) }

impl Guide {
    /// The channels the TV tab leads with: My TV, else the main ones where the account's channels are from.
    fn lead(&self) -> (Vec<usize>, bool) {
        if !self.mine.is_empty() { return (self.mine.clone(), true); }
        let Some(home) = self.home_regions().into_iter().next() else { return (vec![], false) };
        let mut list: Vec<usize> = (0..self.data.cards.len()).filter(|&i| self.data.cards[i].region == home && self.data.cards[i].main.is_some() && !self.data.cards[i].copies.is_empty()).collect();
        list.sort_by_key(|&i| self.data.cards[i].main);
        (list, false)
    }

    /// Channels of a kind in the account's countries, known ones and those with a guide first.
    fn of_kind(&self, genre: &str) -> Vec<usize> {
        let homes = self.home_regions();
        let mut list: Vec<usize> = (0..self.data.cards.len()).filter(|&i| { let c = &self.data.cards[i]; c.genre == genre && !c.copies.is_empty() && homes.contains(&c.region) }).collect();
        list.sort_by_key(|&i| { let c = &self.data.cards[i]; (homes.iter().position(|r| *r == c.region), c.main.is_none(), self.showing(i).is_none(), c.logo.is_none()) });
        // The same channel from two countries is one here.
        let mut names = std::collections::HashSet::new();
        list.retain(|&i| names.insert(self.data.cards[i].name.to_lowercase()));
        list
    }

    /// Films on now (or next hour) on channels that aren't among `but`, rated 7 or higher.
    fn good_films(&self, but: &[usize]) -> Vec<usize> {
        let homes = self.home_regions();
        let mut names = std::collections::HashSet::new();
        let mut list: Vec<(i64, usize)> = (0..self.data.cards.len()).filter(|i| !but.contains(i) && homes.contains(&self.data.cards[*i].region) && !self.data.cards[*i].copies.is_empty())
            .filter_map(|i| {
                let x = self.showing(i)?;
                let a = self.about(x);
                (a.film && a.art.as_ref().and_then(|a| a.rating).unwrap_or(0.0) >= 7.0 && x.1 - self.now > 20 * MIN).then_some((x.0, i))
            }).collect();
        list.sort_by_key(|x| std::cmp::Reverse(x.0));
        list.retain(|(_, i)| self.showing(*i).is_some_and(|x| names.insert(x.2.clone())));
        list.into_iter().map(|x| x.1).collect()
    }

    fn chosen_programme(&self, list: &[usize]) -> Option<(usize, &Prog)> {
        self.programme.and_then(|(card, start)| self.programmes(card).iter().find(|x| x.0 == start && x.1 > self.now).map(|x| (card, x)))
            .or_else(|| list.iter().filter_map(|&i| self.showing(i).map(|x| (i, x))).max_by_key(|(_, x)| { let a = self.about(x); (a.film, a.art.is_some()) }))
    }
}

fn watch_card(s: &mut State, card: usize) {
    let g = &s.live;
    let Some(cd) = g.data.cards.get(card) else { return };
    let title = g.showing(card).map(|x| x.2.clone()).unwrap_or_else(|| cd.name.clone());
    let keys: Vec<String> = cd.copies.iter().map(|&i| g.data.channels[i].key.clone()).collect();
    s.watch_keys(&title, &keys);
}

/// The copy whose catch-up reaches back to `start`.
fn catch_up(g: &Guide, card: usize, start: i64) -> Option<String> {
    g.data.cards.get(card)?.archive.as_ref().filter(|(_, days)| g.now - start < days * DAY).map(|(key, _)| key.clone())
}

fn film_reminder(g: &Guide, card: usize, x: &Prog) -> Reminder {
    let cd = &g.data.cards[card];
    Reminder { id: format!("{}|{}", cd.key, x.0), title: format!("{} on {}", x.2, cd.name), at: x.0, keys: cd.copies.iter().take(6).map(|&i| g.data.channels[i].key.clone()).collect() }
}

pub(super) fn page(s: &State, w: f32, h: f32) -> El {
    let p = Page::of(w);
    let g = &s.live;
    if g.data.channels.is_empty() {
        let words = if g.error.is_some() { "Couldn’t load channels. Retrying…" } else if g.loaded { "No channels yet. Check your playlists in Settings." } else { "Loading channels…" };
        return scroll_page(p, 14.0).child(row().child(switch(s, p))).child(blank(p, words));
    }
    match p.fit { Fit::Tv => tv_page(s, p, h), Fit::Phone => phone_page(s, p), _ => wide_page(s, p) }
}

fn kinds(s: &State) -> Vec<El> {
    KINDS.iter().enumerate().map(|(i, name)| pick(format!("tv-kind-{i}"), name, s.live.kind as usize == i).stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.kind = i as u8; tx.instant(); })).collect()
}

/// The rows the chosen kind asks for: (title, note, channels).
fn sections(g: &Guide) -> Vec<(String, Option<String>, Vec<usize>, bool)> {
    let (lead, mine) = g.lead();
    let title = if mine { "Your channels".to_string() } else { format!("Main {} channels", g.home_regions().first().map(|r| country(r).to_string()).unwrap_or_default()) };
    match g.kind {
        1 => {
            let film = |i: &usize| g.programmes(*i).iter().any(|x| x.1 > g.now && x.0 < g.now + 3 * HOUR && g.about(x).film);
            vec![(title, None, lead.iter().copied().filter(film).collect(), mine), ("Good films on other channels".into(), Some("Rated 7 or higher".into()), g.good_films(&lead), false)]
        }
        2 => vec![(title, None, lead.iter().copied().filter(|&i| g.programmes(i).iter().any(|x| x.1 > g.now && !g.about(x).film)).collect(), mine)],
        3 => vec![("News".into(), None, g.of_kind("news"), false)],
        4 => vec![("Documentary".into(), None, g.of_kind("documentary"), false)],
        5 => vec![("Kids".into(), None, g.of_kind("kids"), false)],
        _ => vec![(title, None, lead.clone(), mine), ("Good films on other channels".into(), Some("Rated 7 or higher".into()), g.good_films(&lead).into_iter().take(2).collect(), false)],
    }
}

fn open_picker(s: &mut State, tx: &mut Tx) {
    let g = &mut s.live;
    g.order = Some(g.mine.iter().map(|&i| g.data.cards[i].key.clone()).collect());
    g.region = None;
    g.channel_kind = None;
    s.live_view(View::Picker, tx);
}

// ---- wide ------------------------------------------------------------------------------------------------------------------

const LEAD: f32 = 74.0;

fn wide_page(s: &State, p: Page) -> El {
    let g = &s.live;
    let homes = g.home_regions();
    let end = row().gap(10.0).child(pick("tv-regions".into(), &homes.iter().map(|r| country(r)).collect::<Vec<_>>().join(", "), false).stop().on_press(|s: &mut State, tx: &mut Tx| sport::open_choose(s, tx)))
        .child(pick("tv-all".into(), "All channels", false).stop().on_press(|s: &mut State, tx: &mut Tx| s.live_view(View::Channels, tx)));
    let top = if p.wide() { row().w(p.width).gap(24.0).items_center().child(switch(s, p)).child(chips(p, "tv-kinds", kinds(s)).grow(1.0)).child(end) }
        else { col().gap(14.0).child(row().w(p.width).items_center().child(switch(s, p)).child(el().grow(1.0)).child(end)).child(chips(p, "tv-kinds", kinds(s))) };
    let mut page = scroll_page(p, 16.0).child(top);
    // Four and three quarter hours, from the half hour before last.
    let from = (g.now - 20 * MIN).div_euclid(30 * MIN) * 30 * MIN;
    let scale = (p.width - LEAD) / if p.wide() { 285.0 } else { 200.0 };
    let x = |t: i64| ((t - from) as f32 / MIN as f32) * scale;
    let (at, half) = (x(g.now), 30.0 * scale);
    let mut ruler = el().w(p.width - LEAD).h(26.0).ml(LEAD);
    for n in 0..((p.width - LEAD) / half) as i64 + 1 {
        let t = from + n * 30 * MIN;
        if x(t) + 60.0 < p.width - LEAD && (x(t) + 28.0 - at).abs() > 58.0 { ruler = ruler.child(label(clock(t), 13.0, 500.0, c(DIM)).absolute(x(t), 4.0)); }
    }
    ruler = ruler.child(now_pill(g.now).absolute(at - 25.0, 1.0));
    let sections = sections(g);
    let shown: Vec<usize> = sections.iter().flat_map(|x| x.2.iter().copied()).collect();
    let focus = g.chosen_programme(&shown);
    let mut board = col().w(p.width).gap(8.0).child(ruler);
    for (n, (title, sub, list, mine)) in sections.into_iter().enumerate() {
        if list.is_empty() && n > 0 { continue; }
        let key = format!("tv-rows-{title}");
        let most = if g.more.contains(&key) { usize::MAX } else if g.kind == 0 { 5 } else { 8 };
        let mut head = heading(&title, sub).h(38.0);
        if g.kind == 0 && n == 0 { head = head.child(pick("tv-edit".into(), if mine { "Edit" } else { "Choose yours" }, false).h(30.0).fill(c(0x1D1D1D)).stop().on_press(|s: &mut State, tx: &mut Tx| open_picker(s, tx))); }
        if list.len() > most {
            let k = key.clone();
            head = head.child(see_all(key.clone(), list.len()).stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.more.insert(k.clone()); tx.instant(); }));
        }
        board = board.child(head);
        if list.is_empty() { board = board.child(label("Nothing on your channels right now.", 14.0, 400.0, c(DIM))); }
        // Now runs behind the rows, and stops short of the headings' words.
        let now = el().w(1.5).pin(Some(LEAD + at - 0.75), Some(0.0), None, Some(0.0)).fill(c(0xD0393F));
        board = board.child(col().w_full().gap(8.0).child(now).children(list.iter().take(most).map(|&card| channel_row(s, p, card, from, scale, focus.map(|(c, x)| (c, x.0))))));
    }
    page = page.child(board);
    let mut left = col().w(p.main()).gap(12.0);
    if matches!(g.kind, 0..=2) { left = left.children(last_night(s, p, p.main())); }
    if matches!(g.kind, 0 | 2 | 5) { left = left.children(always_on(s, p, p.main())); }
    if g.kind == 0 { left = left.children(news(s, p, p.main())); }
    let mut body = row().w(p.width).items_start().gap(28.0).pt(8.0).child(left);
    if let Some((card, x)) = focus.filter(|_| p.wide()) { body = body.child(programme(s, p, card, x, &shown)); }
    page.child(body)
}

/// One channel's programmes across the timeline; what's on now is lighter, with a picture where the catalogue has one.
fn channel_row(s: &State, p: Page, card: usize, from: i64, scale: f32, focus: Option<(usize, i64)>) -> El {
    const H: f32 = 64.0;
    let g = &s.live;
    let cd = &g.data.cards[card];
    let width = p.width - LEAD;
    let mut line = el().w(width).h(H).clip_rounded(0.0);
    let mut any = false;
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
        if same > 1 { sub = format!("{sub}, {same} episodes"); }
        let mut tile = row().key(format!("prog-{start}")).absolute(a, 0.0).size(w, H).radius(10.0).clip_rounded(10.0).cursor(Cursor::Pointer).help(format!("{title}, {} to {}", clock(start), clock(stop)));
        tile = tile.fill(c(if live { 0x2C2C2C } else { 0x181818 })).hover_fill(c(if live { 0x363636 } else { 0x222222 })).press_fill(c(if live { 0x404040 } else { 0x2C2C2C }));
        if stop <= g.now { tile = tile.opacity(0.6); }
        if let Some(src) = backdrop(&about).filter(|_| w > 250.0) { tile = tile.child(art(s, Some(&src), "w300", el().w(108.0).h(H))); }
        if w > 70.0 { tile = tile.child(col().grow(1.0).shrink().px(14.0).justify_center().h_full().gap(4.0).child(label(title.clone(), 15.0, 600.0, c(INK)).truncate()).child(label(sub, 13.0, 400.0, c(DIM)).truncate())); }
        if on { tile = tile.border(2.0, c(PAPER)); }
        let wide = p.wide();
        if stop > g.now {
            tile = tile.stop().on_press(move |s: &mut State, tx: &mut Tx| {
                // A press chooses it for the panel; where there's no panel, it plays what's on.
                if wide { s.live.programme = Some((card, start)); tx.instant(); }
                else if live { watch_card(s, card); }
                else if let Some(x) = s.live.programmes(card).iter().find(|x| x.0 == start) { let r = film_reminder(&s.live, card, x); s.toggle_reminder(r); }
            });
        }
        line = line.child(tile);
    }
    if !any {
        line = line.child(row().key("prog-none").w(width).h(H).px(16.0).radius(10.0).items_center().fill(c(0x181818)).hover_fill(c(0x222222)).press_fill(c(0x2C2C2C)).cursor(Cursor::Pointer)
            .child(label(if g.data.guide_loading { "Loading guide…".to_string() } else { format!("Watch {}", cd.name) }, 14.0, 500.0, c(DIM))).stop().on_press(move |s: &mut State| watch_card(s, card)));
    }
    let name = col().key("chan").w(LEAD).h(H).justify_center().cursor(Cursor::Pointer).help(format!("Watch {}", cd.name)).child(mark(s, cd, if cd.logo.is_some() { 58.0 } else { 66.0 }, 40.0, 12.5)).stop().on_press(move |s: &mut State| watch_card(s, card));
    row().key(format!("tvrow-{}", cd.key)).w(p.width).child(name).child(line)
}

/// What's chosen: its picture, and every way to see it.
fn programme(s: &State, p: Page, card: usize, x: &Prog, shown: &[usize]) -> El {
    let g = &s.live;
    let cd = &g.data.cards[card];
    let about = g.about(x);
    let live = x.0 <= g.now;
    let wide = p.panel - 48.0;
    let mut b = panel(p);
    if let Some(src) = backdrop(&about) { b = b.child(frame(s, Some(&src), wide, (wide * 0.5625).floor(), 10.0)); }
    let year = about.art.as_ref().and_then(|a| a.year).filter(|_| about.film);
    let kind = match (about.film, year) { (true, Some(y)) => format!("Film, {y}. "), (true, None) => "Film. ".into(), _ => String::new() };
    let on = if live { format!("{kind}On {} until {}", cd.name, clock(x.1)) } else { format!("{kind}On {} at {}", cd.name, clock(x.0)) };
    b = b.child(row().w_full().gap(12.0).items_center().child(label(x.2.clone(), 25.0, 700.0, c(INK)).wrap().max_lines(3).grow(1.0).shrink()).children(cd.logo.is_some().then(|| mark(s, cd, 48.0, 42.0, 13.0))))
        .child(label(on, 14.0, 400.0, c(DIM)).wrap());
    if live { b = b.child(el().w_full().py(4.0).child(bar(done_bar(g.now, x), 4.0))); }
    let mut first = true;
    let mut add = |b: El, key: &str, title: String, sub: String, f: Box<dyn Fn(&mut State, &mut Tx)>| {
        let l = line(Line { key: key.to_string(), title, sub, note: None, first, play: true });
        first = false;
        b.child(l.stop().on_press(move |s: &mut State, tx: &mut Tx| f(s, tx)))
    };
    if live {
        if let Some(key) = catch_up(g, card, x.0) {
            let (t, ch, start, end) = (x.2.clone(), cd.name.clone(), x.0, x.1);
            b = add(b, "prog-start", "Start from the beginning".into(), format!("{} catch-up", cd.name), Box::new(move |s, _| s.watch_past(&t, &ch, &key, start, end)));
        }
        b = add(b, "prog-live", "Watch live".into(), format!("{} left", length(x.1 - g.now)), Box::new(move |s, _| watch_card(s, card)));
    } else {
        let r = film_reminder(g, card, x);
        let set = s.reminded(&r.id);
        b = add(b, "prog-remind", if set { "Reminder set".into() } else { "Remind me".into() }, format!("At {}, if jaskTV is open", clock(x.0)), Box::new(move |s, tx| { s.toggle_reminder(r.clone()); tx.instant(); }));
    }
    if let Some(a) = about.art.as_ref().filter(|a| a.have) {
        let open = crate::model::Card { key: format!("{}:{}", if about.film { "movie" } else { "show" }, a.id), tmdb: Some(a.id), show: !about.film, title: a.title.clone(), year: a.year, poster: a.poster.clone(), backdrop: a.backdrop.clone(), ..Default::default() };
        let (title, sub) = if about.film { ("Play from Movies", "You have this film") } else { ("Open in Shows", "You have this show") };
        b = add(b, "prog-have", title.into(), sub.into(), Box::new(move |s, tx| s.open_card(open.clone(), tx)));
    }
    if let Some(n) = g.programmes(card).iter().find(|n| n.0 >= x.1 - MIN) {
        let r = film_reminder(g, card, n);
        let set = s.reminded(&r.id);
        b = b.child(subheading(&format!("Next on {}", cd.name))).child(line(Line { key: "prog-next".into(), title: n.2.clone(), sub: clock(n.0), note: Some(if set { "Reminder set".into() } else { "Remind me".into() }), first: false, play: false })
            .stop().on_press(move |s: &mut State, tx: &mut Tx| { s.toggle_reminder(r.clone()); tx.instant(); }));
    }
    let also: Vec<(usize, &Prog)> = shown.iter().filter(|&&i| i != card).filter_map(|&i| g.showing(i).map(|x| (i, x))).filter(|(_, y)| g.about(y).film == about.film && y.2 != x.2).take(2).collect();
    if !also.is_empty() {
        b = b.child(subheading("Also showing"));
        for (i, y) in also {
            let start = y.0;
            b = b.child(line(Line { key: format!("also-{i}"), title: y.2.clone(), sub: format!("{}, {} left", g.data.cards[i].name, length(y.1 - g.now)), note: None, first: false, play: true })
                .stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.programme = Some((i, start)); tx.instant(); }));
        }
    }
    b
}

// ---- shelves ---------------------------------------------------------------------------------------------------------------

/// One of a shelf's pictures: its title, a line under it, the picture, and whose logo stands in for a missing one.
struct Pic { title: String, sub: String, src: Option<String>, card: Option<usize>, open: Box<dyn Fn(&mut State)> }
struct Shelf { key: &'static str, title: String, sub: Option<String>, cards: Vec<Pic> }

impl Guide {
    /// The card a stream belongs to.
    fn card_of(&self, key: &str) -> Option<usize> { let ch = self.data.channels.iter().position(|c| c.key == key)?; self.data.cards.iter().position(|c| c.copies.contains(&ch)) }
}

fn past_shelf(g: &Guide) -> Option<Shelf> {
    let p = &g.tv.past;
    if p.items.is_empty() { return None; }
    Some(Shelf { key: "night", title: format!("Last night on {} TV", country(p.region.as_deref().unwrap_or(""))), sub: Some(format!("Catch up for {}", plural(p.days.max(1) as usize, "day"))),
        cards: p.items.iter().filter(|x| g.data.channels.is_empty() || g.find(&x.key).is_some()).map(|x| {
            let y = x.clone();
            Pic { title: x.title.clone(), sub: format!("{}, {}", x.channel, clock(x.start)), src: x.art.clone().or(x.poster.clone()), card: g.card_of(&x.key), open: Box::new(move |s: &mut State| s.watch_past(&y.title, &y.channel, &y.key, y.start, y.end)) }
        }).collect() })
}

fn loop_shelf(g: &Guide) -> Option<Shelf> {
    let cards: Vec<_> = g.tv.loops.iter().filter(|x| g.data.channels.is_empty() || g.find(&x.key).is_some()).map(|x| {
        let y = x.clone();
        Pic { title: x.name.clone(), sub: String::new(), src: x.art.clone().or(x.poster.clone()), card: g.card_of(&x.key), open: Box::new(move |s: &mut State| s.watch_keys(&y.name, std::slice::from_ref(&y.key))) }
    }).collect();
    (!cards.is_empty()).then(|| Shelf { key: "loops", title: "Always on".into(), sub: Some("One show, all day".into()), cards })
}

/// A picture with a title under it; the channel's logo on a plain tile where there's no picture.
fn poster_card(s: &State, key: String, w: f32, h: f32, x: &Pic, small: bool) -> El {
    let (title, sub) = (&x.title, &x.sub);
    let mut face = frame(s, x.src.as_deref(), w, h, if small { 9.0 } else { 11.0 });
    if x.src.is_none() {
        let size = if small { 13.0 } else { 16.0 };
        face = match x.card.map(|i| &s.live.data.cards[i]) {
            Some(cd) => stand_in(s, face, cd, w * 0.55, h * 0.45, size),
            None => face.center().child(label(title.to_string(), size, 700.0, white(0.85)).wrap().max_lines(2).align(Align::Center).max_w(w - 24.0)),
        };
    }
    let mut b = grows(col().key(key).w(w).gap(if small { 3.0 } else { 4.0 }).cursor(Cursor::Pointer)).child(grow_face(face, if small { 9.0 } else { 11.0 })).child(label(title.to_string(), if small { 12.0 } else { 15.0 }, 600.0, c(INK)).truncate().pt(if small { 7.0 } else { 5.0 }));
    if !sub.is_empty() { b = b.child(label(sub.to_string(), if small { 11.0 } else { 13.0 }, 400.0, c(DIM)).truncate()); }
    b
}

fn shelf_grid(s: &State, p: Page, x: Shelf, w: f32) -> Vec<El> {
    let (cols, each) = p.columns(w, 170.0, 12.0);
    let most = if s.live.more.contains(x.key) { x.cards.len() } else { cols * if x.key == "night" { 2 } else { 1 } };
    let mut head = heading(&x.title, x.sub);
    if x.cards.len() > most {
        let k = x.key;
        head = head.child(see_all(format!("shelf-{k}"), x.cards.len()).stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.more.insert(k.to_string()); tx.instant(); }));
    }
    let mut out = vec![head.w(w).h(38.0)];
    let cards: Vec<El> = x.cards.into_iter().take(most).enumerate().map(|(n, x1)| poster_card(s, format!("{}-{n}", x.key), each, (each * 0.5625).floor(), &x1, false).stop().on_press(move |s: &mut State| (x1.open)(s))).collect();
    let mut cards = cards.into_iter().peekable();
    while cards.peek().is_some() { out.push(row().gap(12.0).children(cards.by_ref().take(cols).collect::<Vec<_>>())); }
    out
}

fn last_night(s: &State, p: Page, w: f32) -> Vec<El> { past_shelf(&s.live).map(|x| shelf_grid(s, p, x, w)).unwrap_or_default() }
fn always_on(s: &State, p: Page, w: f32) -> Vec<El> { loop_shelf(&s.live).map(|x| shelf_grid(s, p, x, w)).unwrap_or_default() }

fn news(s: &State, p: Page, w: f32) -> Vec<El> {
    let list = s.live.of_kind("news");
    if list.is_empty() { return vec![]; }
    let (cols, each) = p.columns(w, 170.0, 12.0);
    vec![heading("News", None).h(38.0), row().gap(12.0).children(list.into_iter().take(cols).map(|i| {
        grow(el().key(format!("news-{i}")).w(each).h(84.0).radius(12.0).center().fill(c(TILE_FILL)).hover_fill(c(0x222222)).press_fill(c(0x2B2B2B)).cursor(Cursor::Pointer).help(s.live.data.cards[i].name.clone()))
            .child({ let cd = &s.live.data.cards[i]; mark(s, cd, if cd.logo.is_some() { each * 0.5 } else { each - 28.0 }, 44.0, 15.0).align(Align::Center) })
            .stop().on_press(move |s: &mut State| watch_card(s, i))
    }))]
}

// ---- a phone --------------------------------------------------------------------------------------------------------------------

fn phone_page(s: &State, p: Page) -> El {
    let g = &s.live;
    let mut page = scroll_page(p, 14.0).child(switch(s, p)).child(chips(p, "tv-kinds", kinds(s)));
    for (n, (title, sub, list, mine)) in sections(g).into_iter().enumerate() {
        if list.is_empty() { continue; }
        let key = format!("tv-rows-{title}");
        let most = if g.more.contains(&key) { usize::MAX } else if n == 0 { 6 } else { 4 };
        let mut head = heading(if mine { "On your channels" } else { &title }, sub).w(p.width).child(el().grow(1.0));
        if n == 0 && g.kind == 0 { head = head.child(pick("tv-edit".into(), if mine { "Edit" } else { "Choose yours" }, false).h(30.0).stop().on_press(|s: &mut State, tx: &mut Tx| open_picker(s, tx))); }
        page = page.child(head);
        for &card in list.iter().take(most) {
            let cd = &g.data.cards[card];
            let now = g.showing(card);
            let about = now.map(|x| g.about(x)).unwrap_or_default();
            let src = backdrop(&about);
            let mut face = frame(s, src.as_deref(), 132.0, 75.0, 10.0);
            if src.is_none() { face = stand_in(s, face, cd, 84.0, 46.0, 13.0); }
            let mut words = col().grow(1.0).shrink().gap(4.0).child(label(now.map(|x| x.2.clone()).unwrap_or_else(|| cd.name.clone()), 16.0, 600.0, c(INK)).truncate());
            words = words.child(label(now.map(|x| format!("{}, {} left", cd.name, length(x.1 - g.now))).unwrap_or_else(|| "Watch live".into()), 13.0, 400.0, c(DIM)).truncate());
            if let Some(x) = now { words = words.child(el().w_full().pt(3.0).child(bar(done_bar(g.now, x), 4.0))); }
            page = page.child(row().key(format!("phone-{}", cd.key)).w(p.width).gap(12.0).items_center().cursor(Cursor::Pointer).press_scale(0.98).child(face).child(words).stop().on_press(move |s: &mut State| watch_card(s, card)));
        }
        if list.len() > most { page = page.child(row().child(pick(format!("{key}-all"), &format!("See all {}", list.len()), false).stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.more.insert(key.clone()); tx.instant(); }))); }
    }
    let shelves = [past_shelf(g).filter(|_| g.kind <= 2), loop_shelf(g).filter(|_| matches!(g.kind, 0 | 2 | 5))];
    for x in shelves.into_iter().flatten() {
        let cards: Vec<El> = x.cards.into_iter().take(24).enumerate().map(|(n, x1)| poster_card(s, format!("{}-{n}", x.key), 168.0, 95.0, &x1, false).stop().on_press(move |s: &mut State| (x1.open)(s))).collect();
        page = page.child(heading(&x.title, None).pt(6.0)).child(row().key(format!("shelf-{}", x.key)).w(p.width + 16.0).scroll_x().gap(10.0).pr(16.0).children(cards));
    }
    page.child(row().pt(6.0).child(pick("tv-all".into(), "All channels", false).stop().on_press(|s: &mut State, tx: &mut Tx| s.live_view(View::Channels, tx))))
}

// ---- a TV ---------------------------------------------------------------------------------------------------------------------------

fn tv_page(s: &State, p: Page, h: f32) -> El {
    let g = &s.live;
    let (lead, mine) = g.lead();
    let focus = g.chosen_programme(&lead);
    let tabs = row().w(p.width).items_center().gap(8.0).child(switch(s, p)).child(el().grow(1.0))
        .child(pick("tv-edit".into(), if mine { "Edit your channels" } else { "Choose your channels" }, false).stop().on_press(|s: &mut State, tx: &mut Tx| open_picker(s, tx)))
        .child(pick("tv-all".into(), "All channels", false).stop().on_press(|s: &mut State, tx: &mut Tx| s.live_view(View::Channels, tx)));
    let hero_h = 160.0;
    let above = if focus.is_some() { hero_h + 9.0 } else { 0.0 };
    let mut rows = col().key("live-rows").w_full().h((h - 8.0 - 24.0 - 9.0 - above - 3.0).max(120.0)).scroll(ScrollSpec { stick_bottom: false }).scroll_margin(32.0).gap(4.0).pb(20.0);
    let shelf = |title: String, line: String, (first, last): (String, String), cards: Vec<El>| col().key(line.clone()).w_full().child(label(title, 14.0, 700.0, c(INK)).pl(p.inset)).child(ends(row().key(format!("{line}-cards")).w_full().scroll_x().scroll_margin(p.inset).gap(11.0).pt(9.0).pb(4.0).pl(p.inset).pr(48.0).children(cards), first, last));
    let cards: Vec<El> = lead.iter().take(40).map(|&i| {
        let cd = &g.data.cards[i];
        let now = g.showing(i);
        let src = now.and_then(|x| backdrop(&g.about(x)));
        let me = format!("mine-{}", cd.key);
        let mut face = frame(s, src.as_deref(), 165.0, 93.0, 9.0);
        if src.is_none() { face = stand_in(s, face, cd, 90.0, 46.0, 14.0); }
        if let Some(x) = now { face = face.child(el().pin(Some(7.0), None, Some(7.0), Some(7.0)).child(bar(done_bar(g.now, x), 2.0))); }
        let b = grows(col().key(me.clone()).w(165.0).gap(2.0).cursor(Cursor::Pointer)).child(grow_face(face, 9.0)).child(label(now.map(|x| x.2.clone()).unwrap_or_else(|| cd.name.clone()), 12.0, 600.0, c(INK)).truncate().pt(8.0))
            .child(label(if now.is_some() { cd.name.clone() } else { "Watch live".into() }, 11.0, 400.0, c(DIM)).truncate());
        let start = now.map_or(0, |x| x.0);
        follow(b, "line-tv-mine", &me, move |s| s.live.programme = Some((i, start))).stop().on_press(move |s: &mut State| watch_card(s, i))
    }).collect();
    let at = |i: Option<&usize>| i.map(|&i| format!("mine-{}", g.data.cards[i].key)).unwrap_or_default();
    if !cards.is_empty() { rows = rows.child(shelf(if mine { "On your channels".into() } else { format!("Main {} channels", g.home_regions().first().map(|r| country(r).to_string()).unwrap_or_default()) }, "line-tv-mine".into(), (at(lead.first()), at(lead.iter().take(40).last())), cards)); }
    for x in [past_shelf(g), loop_shelf(g)].into_iter().flatten() {
        let line = format!("line-tv-{}", x.key);
        let last = x.cards.len().min(40).saturating_sub(1);
        let stops = (format!("{}-0", x.key), format!("{}-{last}", x.key));
        let cards = x.cards.into_iter().take(40).enumerate().map(|(n, x1)| {
            let me = format!("{}-{n}", x.key);
            follow(poster_card(s, me.clone(), 165.0, 93.0, &x1, true), &line, &me, |_| {}).stop().on_press(move |s: &mut State| (x1.open)(s))
        }).collect();
        rows = rows.child(shelf(x.title, line, stops, cards));
    }
    col().key("page").w_full().h_full().pt(8.0).gap(9.0).child(ends(tabs, "live-tab-0".into(), "tv-all".into()).ml(p.inset)).children(focus.map(|(card, x)| tv_hero(s, p, card, x, hero_h).ml(p.inset))).child(rows)
}

fn tv_hero(s: &State, p: Page, card: usize, x: &Prog, h: f32) -> El {
    let g = &s.live;
    let cd = &g.data.cards[card];
    let about = g.about(x);
    let next = g.programmes(card).iter().find(|n| n.0 >= x.1 - MIN);
    let year = about.art.as_ref().and_then(|a| a.year).filter(|_| about.film);
    let mut words = match (about.film, year) { (true, Some(y)) => format!("Film, {y}. "), (true, None) => "Film. ".into(), _ => String::new() };
    words.push_str(&format!("{} left", length(x.1 - g.now)));
    if let Some(n) = next { words.push_str(&format!(", then {} at {}", n.2, clock(n.0))); }
    let button = |key: &str, t: String| el().key(key.to_string()).h(28.0).px(14.0).radius(14.0).center().fill(white(0.13)).press_fill(white(0.26)).cursor(Cursor::Pointer).child(label(t, 12.0, 600.0, c(INK)).truncate()).stop();
    let mut actions = row().gap(8.0);
    if let Some(key) = catch_up(g, card, x.0) {
        let (t, ch, start, end) = (x.2.clone(), cd.name.clone(), x.0, x.1);
        actions = actions.child(button("hero-start", "Start from the beginning".into()).on_press(move |s: &mut State| s.watch_past(&t, &ch, &key, start, end)));
    }
    if let Some(n) = next {
        let r = film_reminder(g, card, n);
        let set = s.reminded(&r.id);
        actions = actions.child(button("hero-remind", if set { format!("Reminder set for {}", n.2) } else { format!("Remind me about {}", n.2) }).max_w(300.0).on_press(move |s: &mut State| s.toggle_reminder(r.clone())));
    }
    let src = backdrop(&about);
    let mut face = frame(s, src.as_deref(), 284.0, h, 12.0);
    if src.is_none() { face = stand_in(s, face, cd, 170.0, 70.0, 20.0); }
    row().w(p.width).h(h).gap(28.0).child(face).child(col().grow(1.0).shrink().justify_center().gap(8.0).child(row().child(mark(s, cd, if cd.logo.is_some() { 60.0 } else { 300.0 }, 34.0, 13.0)))
        .child(label(x.2.clone(), 27.0, 700.0, c(INK)).truncate()).child(label(words, 12.5, 400.0, c(DIM)).truncate()).child(actions))
}
