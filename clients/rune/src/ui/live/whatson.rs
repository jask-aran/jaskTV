//! Live TV's TV tab: your channels on one short timeline, good films elsewhere, last night's programmes to catch up on
//! and the channels that run one show all day. Pictures are the user's own catalogue's, matched by title.
use super::*;
use crate::prefs::Reminder;

const KINDS: [&str; 6] = ["Everything", "Films", "Shows", "News", "Documentary", "Kids"];

/// "1 h 40 min left, film", "11:05 am, film".
fn note(g: &Guide, x: &Prog, about: &About) -> String {
    let t = if x.1 <= g.now { return "Ended".into() } else if x.0 <= g.now { format!("{} left", length(x.1 - g.now)) } else { clock(x.0) };
    if about.film { format!("{t}, film") } else { t }
}

fn backdrop(a: &About) -> Option<String> { a.art.as_ref().and_then(|a| a.backdrop.clone().or(a.poster.clone())) }

fn frame(s: &State, src: Option<&str>, w: f32, h: f32, r: f32) -> El { art(s, src, if w > 260.0 { "w780" } else { "w500" }, el().size(w, h).radius(r).clip_rounded(r).fill(c(0x242424))) }

/// Whether a channel's logo is here to draw: some never load.
pub(super) fn has_mark(s: &State, logo: &Option<String>) -> bool { logo.as_ref().is_some_and(|u| s.images.get(&s.handle, u).is_some()) }

/// A channel's logo at its own shape within `w` by `h`, so what holds it can stand it at an edge or in the middle; its
/// name where it has none.
pub(super) fn mark(s: &State, logo: &Option<String>, name: &str, w: f32, h: f32, size: f32) -> El {
    match logo.as_ref().and_then(|u| s.images.get(&s.handle, u)) {
        Some(img) => {
            let [iw, ih] = img.size().map_or([w, h], |[a, b]| [a.max(1) as f32, b.max(1) as f32]);
            let fit = (w / iw).min(h / ih);
            super::parts::logo(el().size(iw * fit, ih * fit), logo.as_deref().unwrap_or(""), &img)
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
    fn home(&self) -> &str { self.tv.regions.first().map_or("", |r| of_country(r)) }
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
    Reminder { id: format!("{}|{}", cd.key, x.0), title: format!("{} on {}", x.2, cd.name), at: x.0, keys: cd.keys.clone() }
}

pub(super) fn page(s: &State, w: f32, h: f32) -> El {
    let p = Page::of(w);
    let g = &s.live;
    if g.tv.cards.is_empty() {
        let words = if g.tv.failed { "Couldn’t load channels. Retrying…" } else if g.tv.loaded && !g.tv.loading { "No channels yet. Check your playlists in Settings." } else { "Loading channels…" };
        return scroll_page(p, 14.0).child(row().child(switch(s, p))).child(blank(p, words));
    }
    match p.fit { Fit::Tv => tv_page(s, p, h), Fit::Phone => phone_page(s, p), _ => wide_page(s, p) }
}

fn kinds(s: &State) -> Vec<El> {
    KINDS.iter().enumerate().map(|(i, name)| pick(format!("tv-kind-{i}"), name, s.live.kind as usize == i).stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.kind = i as u8; tx.instant(); })).collect()
}

/// The rows the chosen kind asks for: (title, note, channels).
fn sections(g: &Guide) -> Vec<(String, Option<String>, Vec<usize>, bool)> {
    let (lead, mine) = (&g.tv.lead, g.tv.mine);
    let title = if mine { "Your channels".to_string() } else { format!("Main {} channels", g.home()) };
    let main = |list: Vec<usize>| (format!("Main {} channels", g.home()), None, list, false);
    let mut out = match g.kind {
        1 => {
            let film = |i: &usize| g.programmes(*i).iter().any(|x| x.1 > g.now && x.0 < g.now + 3 * HOUR && g.about(x).film);
            vec![(title, None, lead.iter().copied().filter(film).collect(), mine), ("Good films on other channels".into(), Some("Rated 7 or higher".into()), g.good_films(), false)]
        }
        2 => vec![(title, None, lead.iter().copied().filter(|&i| g.programmes(i).iter().any(|x| x.1 > g.now && !g.about(x).film)).collect(), mine)],
        3 => vec![("News".into(), None, g.tv.news.clone(), false)],
        4 => vec![("Documentary".into(), None, g.tv.documentary.clone(), false)],
        5 => vec![("Kids".into(), None, g.tv.kids.clone(), false)],
        _ => vec![(title, None, lead.clone(), mine), main(g.tv.main.clone()), ("Good films on other channels".into(), Some("Rated 7 or higher".into()), g.good_films().into_iter().take(2).collect(), false)],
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

// ---- wide ------------------------------------------------------------------------------------------------------------------

const LEAD: f32 = 74.0;

fn wide_page(s: &State, p: Page) -> El {
    let g = &s.live;
    let end = row().gap(10.0).child(pick("tv-regions".into(), &g.tv.regions.iter().map(|r| country(r)).collect::<Vec<_>>().join(", "), false).stop().on_press(|s: &mut State, tx: &mut Tx| sport::open_choose(s, tx)))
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
    let cd = &g.tv.cards[card];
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
        let (wide, key) = (p.wide(), cd.key.clone());
        if stop > g.now {
            tile = tile.stop().on_press(move |s: &mut State, tx: &mut Tx| {
                // A press chooses it for the panel; where there's no panel, it plays what's on.
                if wide { s.live.programme = Some((key.clone(), start)); tx.instant(); }
                else if live { watch_card(s, card); }
                else if let Some(x) = s.live.programmes(card).iter().find(|x| x.0 == start) { let r = film_reminder(&s.live, card, x); s.toggle_reminder(r); }
            });
        }
        line = line.child(tile);
    }
    if !any {
        line = line.child(row().key("prog-none").w(width).h(H).px(16.0).radius(10.0).items_center().fill(c(0x181818)).hover_fill(c(0x222222)).press_fill(c(0x2C2C2C)).cursor(Cursor::Pointer)
            .child(label(if g.tv.guide_loading { "Loading guide…".to_string() } else { format!("Watch {}", cd.name) }, 14.0, 500.0, c(DIM))).stop().on_press(move |s: &mut State| watch_card(s, card)));
    }
    let name = col().key("chan").w(LEAD).h(H).justify_center().cursor(Cursor::Pointer).help(format!("Watch {}", cd.name)).child(mark(s, &cd.logo, &cd.name, if cd.logo.is_some() { 58.0 } else { 66.0 }, 40.0, 12.5)).stop().on_press(move |s: &mut State| watch_card(s, card));
    row().key(format!("tvrow-{}", cd.key)).w(p.width).child(name).child(line)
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
    let kind = match (about.film, year) { (true, Some(y)) => format!("Film, {y}. "), (true, None) => "Film. ".into(), _ => String::new() };
    let on = if live { format!("{kind}On {} until {}", cd.name, clock(x.1)) } else { format!("{kind}On {} at {}", cd.name, clock(x.0)) };
    b = b.child(row().w_full().gap(12.0).items_center().child(label(x.2.clone(), 25.0, 700.0, c(INK)).wrap().max_lines(3).grow(1.0).shrink()).children(cd.logo.is_some().then(|| mark(s, &cd.logo, &cd.name, 48.0, 42.0, 13.0))))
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
            let (start, key) = (y.0, g.tv.cards[i].key.clone());
            b = b.child(line(Line { key: format!("also-{i}"), title: y.2.clone(), sub: format!("{}, {} left", g.tv.cards[i].name, length(y.1 - g.now)), note: None, first: false, play: true })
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
        match &g.tv.past { Some(p) if self == Shelf::Night => format!("Last night on {} TV", of_country(p.region.as_deref().unwrap_or(""))), _ => "Always on".into() }
    }
    fn sub(self, g: &Guide) -> String {
        match &g.tv.past { Some(p) if self == Shelf::Night => format!("Catch up for {}", plural(p.days.max(1) as usize, "day")), _ => "One show, all day".into() }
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
        poster_card(s, format!("{}-{n}", self.key()), w, h, &x, small).stop().on_press(move |s: &mut State| self.play(s, n))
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
    let mut b = grows(col().key(key).w(w).gap(if small { 3.0 } else { 4.0 }).cursor(Cursor::Pointer)).child(grow_face(face, if small { 9.0 } else { 11.0 })).child(label(title.to_string(), if small { 12.0 } else { 15.0 }, 600.0, c(INK)).truncate().pt(if small { 7.0 } else { 5.0 }));
    if !sub.is_empty() { b = b.child(label(sub.to_string(), if small { 11.0 } else { 13.0 }, 400.0, c(DIM)).truncate()); }
    b
}

fn shelf_grid(s: &State, p: Page, x: Shelf, w: f32) -> Vec<El> {
    let g = &s.live;
    let n = x.count(g);
    if n == 0 { return vec![]; }
    let (cols, each) = p.columns(w, 170.0, 12.0);
    let most = if g.more.contains(x.key()) { n } else { n.min(cols * if x == Shelf::Night { 2 } else { 1 }) };
    let mut head = heading(&x.title(g), Some(x.sub(g)));
    if n > most {
        head = head.child(see_all(format!("shelf-{}", x.key()), n).stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.more.insert(x.key().to_string()); tx.instant(); }));
    }
    let mut out = vec![head.w(w).h(38.0)];
    for at in (0..most).step_by(cols) { out.push(row().gap(12.0).children((at..(at + cols).min(most)).map(|n| x.card(s, n, each, (each * 0.5625).floor(), false)))); }
    out
}

fn last_night(s: &State, p: Page, w: f32) -> Vec<El> { shelf_grid(s, p, Shelf::Night, w) }
fn always_on(s: &State, p: Page, w: f32) -> Vec<El> { shelf_grid(s, p, Shelf::Loops, w) }

fn news(s: &State, p: Page, w: f32) -> Vec<El> {
    let list = &s.live.tv.news;
    if list.is_empty() { return vec![]; }
    let (cols, each) = p.columns(w, 170.0, 12.0);
    vec![heading("News", None).h(38.0), row().gap(12.0).children(list.iter().take(cols).map(|&i| {
        grow(el().key(format!("news-{i}")).w(each).h(84.0).radius(12.0).center().fill(c(TILE_FILL)).hover_fill(c(0x222222)).press_fill(c(0x2B2B2B)).cursor(Cursor::Pointer).help(s.live.tv.cards[i].name.clone()))
            .child({ let cd = &s.live.tv.cards[i]; mark(s, &cd.logo, &cd.name, if cd.logo.is_some() { each * 0.5 } else { each - 28.0 }, 44.0, 15.0).align(Align::Center) })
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
            let cd = &g.tv.cards[card];
            let now = g.showing(card);
            let about = now.map(|x| g.about(x)).unwrap_or_default();
            let src = backdrop(&about);
            let mut face = frame(s, src.as_deref(), 132.0, 75.0, 10.0);
            if src.is_none() { face = stand_in(s, face, &cd.logo, &cd.name, 84.0, 46.0, 13.0); }
            let mut words = col().grow(1.0).shrink().gap(4.0).child(label(now.map(|x| x.2.clone()).unwrap_or_else(|| cd.name.clone()), 16.0, 600.0, c(INK)).truncate());
            words = words.child(label(now.map(|x| format!("{}, {} left", cd.name, length(x.1 - g.now))).unwrap_or_else(|| "Watch live".into()), 13.0, 400.0, c(DIM)).truncate());
            if let Some(x) = now { words = words.child(el().w_full().pt(3.0).child(bar(done_bar(g.now, x), 4.0))); }
            page = page.child(row().key(format!("phone-{}", cd.key)).w(p.width).gap(12.0).items_center().cursor(Cursor::Pointer).press_scale(0.98).child(face).child(words).stop().on_press(move |s: &mut State| watch_card(s, card)));
        }
        if list.len() > most { page = page.child(row().child(pick(format!("{key}-all"), &format!("See all {}", list.len()), false).stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.more.insert(key.clone()); tx.instant(); }))); }
    }
    for x in [Shelf::Night, Shelf::Loops] {
        let n = x.count(g);
        if n == 0 || !(if x == Shelf::Night { g.kind <= 2 } else { matches!(g.kind, 0 | 2 | 5) }) { continue; }
        let keys = (0..n).map(|n| format!("{}-{n}", x.key())).collect();
        // Edge to edge: the page's own inset is the row's.
        page = page.child(heading(&x.title(g), None).pt(6.0)).child(cards_row(s, &format!("shelf-{}", x.key()), p.inset, keys, 168.0, 0.0, move |s, n| x.card(s, n, 168.0, 95.0, false)).w(p.width + 2.0 * p.inset).ml(-p.inset));
    }
    page.child(row().pt(6.0).child(pick("tv-all".into(), "All channels", false).stop().on_press(|s: &mut State, tx: &mut Tx| s.live_view(View::Channels, tx))))
}

// ---- a TV ---------------------------------------------------------------------------------------------------------------------------

fn tv_page(s: &State, p: Page, h: f32) -> El {
    let g = &s.live;
    let (lead, mine) = (&g.tv.lead, g.tv.mine);
    let focus = g.chosen_programme(if g.tv.main.is_empty() { lead } else { &g.tv.main });
    let tabs = row().w(p.width).items_center().gap(8.0).child(switch(s, p)).child(el().grow(1.0))
        .child(pick("tv-edit".into(), if mine { "Edit your channels" } else { "Choose your channels" }, false).stop().on_press(|s: &mut State, tx: &mut Tx| open_picker(s, tx)))
        .child(pick("tv-all".into(), "All channels", false).stop().on_press(|s: &mut State, tx: &mut Tx| s.live_view(View::Channels, tx)));
    let hero_h = 160.0;
    let above = if focus.is_some() { hero_h + 9.0 } else { 0.0 };
    let mut rows = col().key("live-rows").w_full().h((h - 8.0 - 24.0 - 9.0 - above - 3.0).max(120.0)).scroll(ScrollSpec { stick_bottom: false }).scroll_margin(32.0).gap(4.0).pb(20.0);
    let shelf = |title: String, line: &str, cards: El| col().key(line.to_string()).w_full().child(label(title, 14.0, 700.0, c(INK)).pl(p.inset)).child(cards);
    if !lead.is_empty() {
        let keys = lead.iter().map(|&i| format!("mine-{}", g.tv.cards[i].key)).collect();
        let title = if mine { "On your channels".into() } else { format!("Main {} channels", g.home()) };
        rows = rows.child(shelf(title, "line-tv-mine", cards_row(s, "line-tv-mine", p.inset, keys, 165.0, 9.0, |s, n| tv_channel(s, "line-tv-mine", s.live.tv.lead.get(n)))));
    }
    if !g.tv.main.is_empty() {
        let keys = g.tv.main.iter().map(|&i| format!("mine-{}", g.tv.cards[i].key)).collect();
        rows = rows.child(shelf(format!("Main {} channels", g.home()), "line-tv-main", cards_row(s, "line-tv-main", p.inset, keys, 165.0, 9.0, |s, n| tv_channel(s, "line-tv-main", s.live.tv.main.get(n)))));
    }
    for x in [Shelf::Night, Shelf::Loops] {
        let n = x.count(g);
        if n == 0 { continue; }
        let line = format!("line-tv-{}", x.key());
        let keys = (0..n).map(|n| format!("{}-{n}", x.key())).collect();
        let to = line.clone();
        let cards = cards_row(s, &line, p.inset, keys, 165.0, 9.0, move |s, n| follow(x.card(s, n, 165.0, 93.0, true), &to, &format!("{}-{n}", x.key()), None));
        rows = rows.child(shelf(x.title(g), &line, cards));
    }
    col().key("page").w_full().h_full().pt(8.0).gap(9.0).child(ends(tabs, "live-tab-0".into(), "tv-all".into()).ml(p.inset)).children(focus.map(|(card, x)| tv_hero(s, p, card, x, hero_h).ml(p.inset))).child(rows)
}

/// One of the viewer's channels on a TV: what's on, and the big picture follows it.
fn tv_channel(s: &State, line: &'static str, at: Option<&usize>) -> El {
    let g = &s.live;
    let Some(&i) = at else { return el().w(165.0) };
    let cd = &g.tv.cards[i];
    let now = g.showing(i);
    let src = now.and_then(|x| backdrop(&g.about(x)));
    let me = format!("mine-{}", cd.key);
    let mut face = frame(s, src.as_deref(), 165.0, 93.0, 9.0);
    if src.is_none() { face = stand_in(s, face, &cd.logo, &cd.name, 90.0, 46.0, 14.0); }
    if let Some(x) = now { face = face.child(el().pin(Some(7.0), None, Some(7.0), Some(7.0)).child(bar(done_bar(g.now, x), 2.0))); }
    let b = grows(col().key(me.clone()).w(165.0).gap(2.0).cursor(Cursor::Pointer)).child(grow_face(face, 9.0)).child(label(now.map(|x| x.2.clone()).unwrap_or_else(|| cd.name.clone()), 12.0, 600.0, c(INK)).truncate().pt(8.0))
        .child(label(if now.is_some() { cd.name.clone() } else { "Watch live".into() }, 11.0, 400.0, c(DIM)).truncate());
    let (start, key) = (now.map_or(0, |x| x.0), cd.key.clone());
    follow(b, line, &me, Some(Shown::Programme(key, start))).stop().on_press(move |s: &mut State| watch_card(s, i))
}

fn tv_hero(s: &State, p: Page, card: usize, x: &Prog, h: f32) -> El {
    let g = &s.live;
    let cd = &g.tv.cards[card];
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
    if src.is_none() { face = stand_in(s, face, &cd.logo, &cd.name, 170.0, 70.0, 20.0); }
    row().w(p.width).h(h).gap(28.0).child(face).child(col().grow(1.0).shrink().justify_center().gap(8.0).child(row().child(mark(s, &cd.logo, &cd.name, if cd.logo.is_some() { 60.0 } else { 300.0 }, 34.0, 13.0)))
        .child(label(x.2.clone(), 27.0, 700.0, c(INK)).truncate()).child(label(words, 12.5, 400.0, c(DIM)).truncate()).child(actions))
}
