//! All of the account's channels by kind, with every copy of the one chosen, and picking which make up My TV and in
//! what order.
use super::whatson::{has_mark, mark};
use super::*;

/// The kinds a page groups channels into: title, and the genres core sorts names into.
const KINDS: [(&str, &[&str]); 10] = [("Main channels", &[]), ("News", &["news"]), ("Entertainment", &["entertainment"]), ("Movies", &["movies"]), ("Documentary", &["documentary"]), ("Kids", &["kids"]),
    ("Sports", &["sports"]), ("Music", &["music"]), ("Lifestyle", &["lifestyle"]), ("Everything else", &["other", "religious", "local"])];

impl Guide {
    /// A country's channels of a kind; the main ones first, then those with a logo or a guide.
    fn kind_of(&self, region: &str, kind: &str) -> Vec<usize> {
        let genres = KINDS.iter().find(|k| k.0 == kind).map(|k| k.1).unwrap_or(&[]);
        let mut list: Vec<usize> = (0..self.data.cards.len()).filter(|&i| {
            let cd = &self.data.cards[i];
            cd.region == region && !cd.copies.is_empty() && if kind == "Main channels" { cd.main.is_some() } else { genres.contains(&cd.genre.as_str()) && (kind != "Entertainment" || cd.main.is_none()) }
        }).collect();
        list.sort_by_key(|&i| { let cd = &self.data.cards[i]; (cd.main.unwrap_or(99), cd.logo.is_none(), self.showing(i).is_none(), cd.name.to_lowercase()) });
        list
    }

    fn regions(&self) -> Vec<String> {
        let homes = self.home_regions();
        let mut n: HashMap<&str, usize> = HashMap::new();
        for cd in self.data.cards.iter().filter(|cd| !cd.copies.is_empty()) { *n.entry(cd.region.as_str()).or_default() += 1; }
        let mut rest: Vec<(&str, usize)> = n.into_iter().filter(|(r, _)| !r.is_empty() && !homes.iter().any(|h| h == r)).collect();
        rest.sort_by_key(|(r, k)| (std::cmp::Reverse(*k), *r));
        homes.into_iter().chain(rest.into_iter().map(|(r, _)| r.to_string())).collect()
    }
    fn at_region(&self) -> String { self.region.clone().or_else(|| self.home_regions().into_iter().next()).unwrap_or_default() }
}

fn region_chips(s: &State, first: usize) -> Vec<El> {
    let g = &s.live;
    let all = g.regions();
    let now = g.at_region();
    let most = if g.more.contains("regions") { all.len() } else { first.max(g.home_regions().len()) };
    let mut list: Vec<El> = all.iter().enumerate().filter(|(i, r)| *i < most || **r == now).map(|(_, r)| {
        let k = r.clone();
        pick(format!("region-{r}"), country(r), *r == now).stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.region = Some(k.clone()); tx.instant(); })
    }).collect();
    if all.len() > most { list.push(pick("region-more".into(), "More countries", false).stop().on_press(|s: &mut State, tx: &mut Tx| { s.live.more.insert("regions".into()); tx.instant(); })); }
    list
}

// ---- all channels ------------------------------------------------------------------------------------------------------------

pub(super) fn channels_page(s: &State, w: f32) -> El {
    let p = Page::of(w);
    let g = &s.live;
    let region = g.at_region();
    let kinds = || [None, Some("News"), Some("Movies"), Some("Kids"), Some("Documentary")].into_iter().map(|k| {
        pick(format!("kind-{}", k.unwrap_or("all")), k.unwrap_or("Everything"), g.channel_kind == k).stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.channel_kind = k; tx.instant(); })
    }).collect::<Vec<_>>();
    let mut page = scroll_page(p, if p.tv() { 10.0 } else { 16.0 });
    page = if p.phone() || p.fit == Fit::Medium { page.child(row().child(switch(s, p))).child(chips(p, "channel-regions", region_chips(s, 3))).child(chips(p, "channel-kinds", kinds())) }
        else { page.child(row().w(p.width).gap(24.0).items_center().child(switch(s, p)).child(chips(p, "channel-regions", region_chips(s, 3)).grow(1.0)).child(row().gap(10.0).children(kinds()))) };
    let main = p.main();
    let (cols, each) = p.columns(main, if p.tv() { 150.0 } else if p.phone() { 160.0 } else { 178.0 }, 10.0);
    let focus = g.channel.as_deref().and_then(|k| g.data.cards.iter().position(|cd| cd.key == k));
    let mut left = col().w(main).gap(10.0);
    let mut any = None;
    for (title, _) in KINDS {
        if g.channel_kind.is_some_and(|k| k != title) { continue; }
        let list = g.kind_of(&region, title);
        if list.is_empty() { continue; }
        any = any.or(list.first().copied());
        let key = format!("all-{title}");
        let most = if g.more.contains(&key) || g.channel_kind.is_some() { list.len().min(400) } else { cols };
        let mut head = heading(title, None).h(if p.tv() { 26.0 } else { 34.0 });
        if list.len() > most {
            head = head.child(see_all(key.clone(), list.len()).stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.more.insert(key.clone()); tx.instant(); }));
        }
        left = left.child(head);
        for chunk in list[..most.min(list.len())].chunks(cols) {
            // A row is as tall as its fullest card: a logo takes a line, and so does what's on.
            let on_now = chunk.iter().any(|&i| g.showing(i).is_some());
            let logos = chunk.iter().any(|&i| g.data.cards[i].logo.is_some());
            let h = match (p.tv(), on_now, logos) { (true, true, true) => 88.0, (true, true, _) => 64.0, (true, false, true) => 62.0, (true, ..) => 44.0, (_, true, true) => 123.0, (_, true, _) => 90.0, (_, false, true) => 88.0, _ => 60.0 };
            left = left.child(row().gap(10.0).children(chunk.iter().map(|&i| channel_card(s, p, i, each, h, p.wide() && focus.or(any) == Some(i)))));
        }
    }
    if any.is_none() { left = left.child(label("No channels of this kind here.", 15.0, 400.0, c(DIM)).pt(20.0)); }
    let mut body = row().w(p.width).items_start().gap(28.0).child(left);
    if let Some(i) = focus.or(any).filter(|_| p.wide()) { body = body.child(copies_panel(s, p, i)); }
    page.child(body)
}

fn channel_card(s: &State, p: Page, i: usize, w: f32, h: f32, on: bool) -> El {
    let g = &s.live;
    let cd = &g.data.cards[i];
    let now = g.showing(i);
    let tv = p.tv();
    let mut b = ring(col().key(format!("chan-{}", cd.key)).w(w).h(h).px(if tv { 10.0 } else { 14.0 }).py(if tv { 8.0 } else { 12.0 }).gap(5.0).radius(12.0).cursor(Cursor::Pointer), on);
    if has_mark(s, cd) { b = b.child(row().h(if tv { 24.0 } else { 34.0 }).items_center().child(mark(s, cd, 64.0, if tv { 24.0 } else { 34.0 }, 14.0))).child(label(cd.name.clone(), if tv { 12.0 } else { 14.0 }, 600.0, c(INK)).truncate()); }
    else { b = b.child(label(cd.name.clone(), if tv { 14.0 } else { 17.0 }, 600.0, c(INK)).truncate()); }
    if let Some(x) = now {
        b = b.child(label(x.2.clone(), if tv { 10.5 } else { 13.0 }, 400.0, c(DIM)).truncate()).child(el().grow(1.0)).child(bar(done_bar(g.now, x), if tv { 2.0 } else { 3.0 }));
    }
    let (wide, key) = (p.wide(), cd.key.clone());
    grow(b).stop().on_press(move |s: &mut State, tx: &mut Tx| {
        if wide { s.live.channel = Some(key.clone()); tx.instant(); return; }
        // Without a panel: straight on where there's one copy, else the list of them.
        let g = &s.live;
        let (name, keys) = (g.data.cards[i].name.clone(), keys_of(g, i));
        if keys.len() == 1 { s.watch_keys(&name, &keys); return; }
        let mut rows = vec![(format!("Watch {name}"), "Starts with the best stream that works".to_string(), keys)];
        rows.extend(copy_rows(g, i));
        s.open_sheet(name, rows, tx);
    })
}

fn keys_of(g: &Guide, card: usize) -> Vec<String> { g.data.cards[card].copies.iter().map(|&i| g.data.channels[i].key.clone()).collect() }

/// A channel's name without its country, the same in every country it's listed in.
fn same_name(a: &Card, b: &Card) -> bool { a.name.eq_ignore_ascii_case(&b.name) }

/// Every stream of a channel, the chosen country's first: "4K", "US, AT&T".
fn copy_rows(g: &Guide, card: usize) -> Vec<(String, String, Vec<String>)> {
    let cd = &g.data.cards[card];
    let mut others: Vec<usize> = (0..g.data.cards.len()).filter(|&i| i != card && same_name(&g.data.cards[i], cd)).collect();
    let homes = g.home_regions();
    others.sort_by_key(|&i| homes.iter().position(|r| *r == g.data.cards[i].region).unwrap_or(99));
    std::iter::once(card).chain(others).flat_map(|i| { let cd = &g.data.cards[i]; cd.copies.iter().map(move |&ch| (cd, ch)) }).map(|(cd, ch)| {
        let ch = &g.data.channels[ch];
        let q = super::super::quality(ch.quality).unwrap_or("Standard").to_string();
        let from = [Some(country(&cd.region).to_string()).filter(|r| !r.is_empty()), cd.service.clone()].into_iter().flatten().collect::<Vec<_>>().join(", ");
        (q, from, vec![ch.key.clone()])
    }).collect()
}

fn copies_panel(s: &State, p: Page, card: usize) -> El {
    let g = &s.live;
    let cd = &g.data.cards[card];
    let places: std::collections::HashSet<&str> = g.data.cards.iter().filter(|x| same_name(x, cd) && !x.copies.is_empty()).map(|x| x.region.as_str()).collect();
    let mut b = panel(p).child(label(cd.name.clone(), 24.0, 700.0, c(INK)).wrap());
    if places.len() > 1 { b = b.child(label(format!("In {} countries on your playlist", places.len()), 14.0, 400.0, c(DIM))); }
    if let Some(x) = g.showing(card) { b = b.child(label(format!("{}, {} left", x.2, length(x.1 - g.now)), 14.0, 400.0, c(DIM)).truncate()); }
    let (name, keys) = (cd.name.clone(), keys_of(g, card));
    let best = cd.copies.first().and_then(|&i| super::super::quality(g.data.channels[i].quality)).map(str::to_string);
    b = b.child(line(Line { key: "copy-watch".into(), title: format!("Watch {name}"), sub: "Starts with the best stream that works".into(), note: best, first: true, play: true }).stop().on_press(move |s: &mut State| s.watch_keys(&name, &keys)));
    let rows = copy_rows(g, card);
    if rows.len() > 1 {
        b = b.child(subheading("Streams of this channel"));
        let most = if g.more.contains("copies") { rows.len().min(60) } else { 5 };
        let n = rows.len();
        for (i, (q, from, keys)) in rows.into_iter().take(most).enumerate() {
            let t = cd.name.clone();
            b = b.child(line(Line { key: format!("copy-{i}"), title: q, sub: from, note: None, first: false, play: true }).stop().on_press(move |s: &mut State| s.watch_keys(&t, &keys)));
        }
        if n > most { b = b.child(row().child(pick("copies-more".into(), &format!("{} more", n - most), false).stop().on_press(|s: &mut State, tx: &mut Tx| { s.live.more.insert("copies".into()); tx.instant(); }))); }
    }
    // Its sisters: "CNN International" beside "CNN".
    let word = cd.name.split(' ').next().unwrap_or("").to_lowercase();
    let mut names = std::collections::HashSet::from([cd.name.to_lowercase()]);
    let sisters: Vec<usize> = (0..g.data.cards.len()).filter(|&i| { let x = &g.data.cards[i]; !x.copies.is_empty() && x.genre == cd.genre && word.len() > 2 && x.name.to_lowercase().split(' ').next() == Some(&word) && names.insert(x.name.to_lowercase()) }).take(6).collect();
    if !sisters.is_empty() {
        b = b.child(subheading(&format!("Other {} channels", cd.name.split(' ').next().unwrap_or(""))));
        for i in sisters {
            let (t, keys) = (g.data.cards[i].name.clone(), keys_of(g, i));
            b = b.child(line(Line { key: format!("sister-{i}"), title: t.clone(), sub: String::new(), note: None, first: false, play: true }).stop().on_press(move |s: &mut State| s.watch_keys(&t, &keys)));
        }
    }
    b
}

// ---- My TV ------------------------------------------------------------------------------------------------------------------------

/// A channel being dragged up or down the order.
struct Moved(String);

fn move_to(s: &mut State, key: &str, to: usize) {
    let Some(order) = &mut s.live.order else { return };
    let Some(at) = order.iter().position(|k| k == key) else { return };
    let k = order.remove(at);
    order.insert(to.min(order.len()), k);
}

fn save_order(s: &mut State, tx: &mut Tx) {
    if let Some(order) = s.live.order.take() {
        // Shown at once; the next read of the channels confirms it.
        let g = &mut s.live;
        g.mine = order.iter().filter_map(|k| g.data.cards.iter().position(|cd| cd.key == *k)).collect();
        net::post_then(&s.handle, "/api/live/mytv", serde_json::json!({ "cards": order }).to_string(), |s, r, _| {
            s.live.error = r.is_err().then_some("Couldn’t save your channels. Check your connection.");
            s.live.refresh = 0.0;
        });
    }
    s.live_back(tx);
    tx.scroll_to_y("page", 0.0);
}

pub(super) fn picker_page(s: &State, w: f32) -> El {
    let p = Page::of(w);
    let g = &s.live;
    let tv = p.tv();
    let order = g.order.clone().unwrap_or_default();
    let region = g.at_region();
    let kind = g.channel_kind.unwrap_or("Main channels");
    let done = pick("picker-done".into(), "Done", true).stop().on_press(|s: &mut State, tx: &mut Tx| save_order(s, tx));
    let mut page = scroll_page(p, if tv { 10.0 } else { 16.0 }).child(row().w(p.width).items_center().child(label("Your channels", if tv { 18.0 } else { 30.0 }, 700.0, c(INK)).grow(1.0)).child(done));
    let kinds: Vec<El> = KINDS.iter().filter(|(k, _)| *k == kind || !g.kind_of(&region, k).is_empty()).map(|(k, _)| {
        pick(format!("pick-kind-{k}"), k, *k == kind).stop().on_press(move |s: &mut State, tx: &mut Tx| { s.live.channel_kind = Some(k); tx.instant(); })
    }).collect();
    page = if p.phone() || p.fit == Fit::Medium { page.child(chips(p, "pick-regions", region_chips(s, 3))).child(chips(p, "pick-kinds", kinds)) } else { page.child(row().w(p.width).gap(28.0).child(row().gap(8.0).children(region_chips(s, 3))).child(chips(p, "pick-kinds", kinds).grow(1.0))) };
    // Beside the grid on a wide page; above it, shorter, elsewhere.
    let side = if p.wide() { (p.width * 0.27).clamp(290.0, 360.0) } else { p.width };
    let main = if p.wide() { p.width - side - 28.0 } else { p.width };
    let list = g.kind_of(&region, kind);
    let (cols, each) = p.columns(main, if tv { 118.0 } else if p.phone() { 104.0 } else { 140.0 }, if tv { 11.0 } else { 12.0 });
    let h = if tv { 82.0 } else { 118.0 };
    let mut tiles = col().w(main).gap(if tv { 11.0 } else { 12.0 });
    let most = if g.more.contains("picker") { list.len().min(600) } else { cols * 8 };
    for chunk in list[..most.min(list.len())].chunks(cols) {
        tiles = tiles.child(row().gap(if tv { 11.0 } else { 12.0 }).children(chunk.iter().map(|&i| {
            let cd = &g.data.cards[i];
            let on = order.contains(&cd.key);
            let key = cd.key.clone();
            let mut t = ring(col().key(format!("mine-{}", cd.key)).w(each).h(h).px(if tv { 8.0 } else { 12.0 }).py(if tv { 7.0 } else { 11.0 }).gap(4.0).radius(12.0).justify_end().cursor(Cursor::Pointer), on);
            if has_mark(s, cd) { t = t.child(row().h(if tv { 24.0 } else { 38.0 }).items_center().child(mark(s, cd, (each - 24.0).min(74.0), if tv { 24.0 } else { 38.0 }, 13.0))).child(label(cd.name.clone(), if tv { 11.5 } else { 14.0 }, 600.0, c(INK)).truncate()); }
            else { t = t.child(label(cd.name.clone(), if tv { 13.0 } else if p.phone() { 14.0 } else { 16.0 }, 600.0, c(INK)).wrap().max_lines(3)); }
            t = t.child(label(plural(cd.copies.len(), "stream"), if tv { 10.0 } else { 12.0 }, 400.0, c(DIM)));
            if on { t = t.child(el().pin(None, Some(9.0), Some(9.0), None).child(tick())); }
            grow(t).stop().on_press(move |s: &mut State| if let Some(o) = &mut s.live.order { if let Some(at) = o.iter().position(|k| *k == key) { o.remove(at); } else { o.push(key.clone()); } })
        })));
    }
    if list.is_empty() { tiles = tiles.child(label("No channels of this kind here.", 15.0, 400.0, c(DIM))); }
    if list.len() > most { tiles = tiles.child(row().child(pick("picker-more".into(), &format!("{} more in this list", list.len() - most), false).stop().on_press(|s: &mut State, tx: &mut Tx| { s.live.more.insert("picker".into()); tx.instant(); }))); }
    let panel = order_panel(s, p, &order, side);
    if p.wide() { page.child(row().w(p.width).items_start().gap(28.0).child(tiles).child(panel)) } else { page.child(tiles).child(panel) }
}

/// My TV's order: drag a row, or move it with its arrows (the only way with a remote).
fn order_panel(s: &State, p: Page, order: &[String], w: f32) -> El {
    let g = &s.live;
    let tv = p.tv();
    let mut b = col().key("order").w(w).px(16.0).py(18.0).gap(8.0).radius(18.0).fill(c(TILE_FILL).alpha(0.96))
        .child(row().w_full().px(4.0).pb(4.0).items_center().child(label("In this order", if tv { 13.0 } else { 17.0 }, 700.0, c(INK)).grow(1.0)).children((!order.is_empty() && !tv).then(|| label("Drag to move", 13.0, 400.0, c(DIM)))));
    if order.is_empty() { return b.child(label("Choose channels and they line up here.", 14.0, 400.0, c(DIM)).wrap()); }
    for (n, key) in order.iter().enumerate() {
        let cd = g.data.cards.iter().find(|cd| cd.key == *key);
        let round = |id: String, i: &'static rune::Icon, help: &str| el().key(id).size(30.0, 30.0).radius(15.0).center().hover_fill(white(0.14)).cursor(Cursor::Pointer).help(help).child(icon(i, 15.0).color(white(0.75))).stop();
        let name = cd.map(|cd| cd.name.clone()).unwrap_or_else(|| key.split(':').next_back().unwrap_or("").to_string());
        let (up, down, off, drag) = (key.clone(), key.clone(), key.clone(), key.clone());
        let mut r = row().key(format!("order-{key}")).w_full().h(if tv { 38.0 } else { 50.0 }).pl(12.0).pr(6.0).gap(8.0).radius(10.0).items_center().fill(c(ROW_FILL)).hover_fill(c(0x2B2B2B)).cursor(Cursor::Grab)
            .child(label((n + 1).to_string(), 13.0, 400.0, c(DIM)).w(20.0));
        if let Some(cd) = cd.filter(|cd| has_mark(s, cd)) { r = r.child(row().w(46.0).child(mark(s, cd, 46.0, 30.0, 12.0))); }
        r = r.child(label(name, if tv { 12.0 } else { 15.0 }, 600.0, c(INK)).truncate().grow(1.0).shrink());
        if n > 0 { r = r.child(round(format!("up-{key}"), &icons::CHEVRON_LEFT, "Move up").icon_turn().on_press(move |s: &mut State| move_to(s, &up, n - 1))); }
        if n + 1 < order.len() { r = r.child(round(format!("down-{key}"), &icons::CHEVRON_RIGHT, "Move down").icon_turn().on_press(move |s: &mut State| move_to(s, &down, n + 1))); }
        r = r.child(round(format!("off-{key}"), &icons::CLOSE, "Remove").on_press(move |s: &mut State| if let Some(o) = &mut s.live.order { o.retain(|k| *k != off); }));
        b = b.child(r.drag_payload(Moved(drag)).accepts_payload(|_: &State, x| x.is::<Moved>())
            .on_payload_drop(move |s: &mut State, x, _, _: &mut Tx| if let Some(Moved(k)) = x.downcast_ref::<Moved>() { move_to(s, k, n); }));
    }
    b
}

/// The left and right chevrons, turned to point up and down.
trait Turn { fn icon_turn(self) -> Self; }
impl Turn for El { fn icon_turn(self) -> El { self.rotate(std::f32::consts::FRAC_PI_2) } }
