//! A country's channels by kind, with every stream of the one chosen, and picking which make up My TV and in what order.
use super::whatson::{has_mark, mark};
use super::*;
use crate::{t, tf};

/// The kinds a page groups channels into: title, and the genres core sorts names into.
const KINDS: [(&str, &[&str]); 10] = [("Main channels", &[]), ("News", &["news"]), ("Entertainment", &["entertainment"]), ("Movies", &["movies"]), ("Documentary", &["documentary"]), ("Kids", &["kids"]),
    ("Sports", &["sports"]), ("Music", &["music"]), ("Lifestyle", &["lifestyle"]), ("Everything else", &["other", "religious", "local"])];
fn kind_name(kind: &str) -> String {
    match kind {
        "Main channels" => t!("Main channels"), "News" => t!("News"), "Entertainment" => t!("Entertainment"),
        "Movies" => t!("Movies"), "Documentary" => t!("Documentary"), "Kids" => t!("Kids"),
        "Sports" => t!("Sports"), "Music" => t!("Music"), "Lifestyle" => t!("Lifestyle"),
        "Everything" => t!("Everything"), _ => t!("Everything else"),
    }.to_owned()
}

impl Browse {
    /// Sorts the channels into kinds, once per answer: a page only looks them up. A main channel is among its kind too,
    /// but for entertainment, which would only say it twice.
    pub(super) fn sort(&mut self) {
        self.kinds = KINDS.iter().map(|(kind, genres)| (0..self.cards.len()).filter(|&i| {
            let cd = &self.cards[i];
            if *kind == "Main channels" { cd.main } else { genres.contains(&cd.genre.as_str()) && !(*kind == "Entertainment" && cd.main) }
        }).collect()).collect();
    }
    fn of(&self, kind: &str) -> &[usize] { KINDS.iter().position(|k| k.0 == kind).and_then(|n| self.kinds.get(n)).map_or(&[], Vec::as_slice) }
    /// The first channel a page of this kind shows.
    fn first(&self, kind: Option<&str>) -> Option<&Listed> {
        let list = kind.map_or_else(|| self.kinds.iter().find(|l| !l.is_empty()).map_or(&[][..], Vec::as_slice), |k| self.of(k));
        list.first().map(|&i| &self.cards[i])
    }
}

impl State {
    /// Asks for the channels of the country chosen.
    pub(super) fn load_browse(&mut self) {
        let g = &mut self.live;
        g.browse_pending = true;
        let region = g.region.clone();
        let path = region.as_ref().map_or("/api/live/channels".to_string(), |r| format!("/api/live/channels?region={r}"));
        net::get(&self.handle, &path, move |s, r: Result<Browse, String>, tx| {
            let g = &mut s.live;
            g.browse_pending = false;
            // Another country was chosen meanwhile: ask for that one.
            if g.region != region { g.browse_at = 0.0; s.poll_live(tx); return; }
            match r {
                Ok(mut b) => {
                    g.browse_at = s.clock + if b.loading { 2.0 } else if b.guide_loading { 20.0 } else { 300.0 };
                    b.sort();
                    b.loaded = !b.loading;
                    // My TV as it stands, for a picker opened before this came.
                    if g.view == View::Picker && g.order.is_none() && b.loaded { g.order = Some(b.mine.clone()); }
                    g.browse = b;
                }
                Err(_) => { g.browse_at = s.clock + 15.0; g.browse.failed = !g.browse.loaded; }
            }
            s.show_first();
            tx.instant();
        });
    }

    fn choose_region(&mut self, region: String, tx: &mut Tx) {
        self.live.region = Some(region);
        self.live.browse_at = 0.0;
        self.live.detail = None;
        self.poll_live(tx);
        tx.instant();
    }

    /// The panel opens on the first channel until one is chosen.
    fn show_first(&mut self) {
        let g = &self.live;
        if g.view != View::Channels || g.detail.is_some() || !self.live_width().beside() { return; }
        if let Some(key) = g.browse.first(g.channel_kind).map(|c| c.mark.key.clone()) { self.load_channel(key, |_, _| {}); }
    }

    /// Asks for a channel's streams, then does `then` with them there.
    fn load_channel(&mut self, key: String, then: impl FnOnce(&mut State, &mut Tx) + Send + 'static) {
        self.live.detail_for = key.clone();
        self.live.more.remove("copies");
        net::get(&self.handle, &format!("/api/live/channel?key={}", crate::enc(&key)), move |s, r: Result<Detail, String>, tx| {
            if s.live.detail_for != key { return; }
            if let Ok(d) = r { s.live.detail = Some(d); then(s, tx); }
            tx.instant();
        });
    }

    /// Without a panel: straight on where there's one stream, else the list of them.
    fn open_channel(&mut self, tx: &mut Tx) {
        let Some(d) = self.live.detail.clone() else { return };
        let (name, keys) = (d.card.name.clone(), d.card.keys.clone());
        let offer = Offer::channel(&d.card.key, &name, &keys);
        if d.streams.len() <= 1 { self.watch_offer(&offer); } else { self.choose_stream(offer, tx); }
    }
}

fn region_chips(s: &State, first: usize) -> Vec<El> {
    let g = &s.live;
    let all = &g.browse.countries;
    let now = g.region.as_deref().unwrap_or(&g.browse.region);
    let most = if g.more.contains("regions") { all.len() } else { first.max(g.browse.homes) };
    let shown: Vec<_> = all.iter().enumerate().filter(|(i, r)| *i < most || r.code == now).map(|(_, r)| r).collect();
    let next = all.iter().enumerate().find(|(i, r)| *i >= most && r.code != now).map_or(String::new(), |(_, r)| format!("region-{}", r.code));
    let mut list: Vec<El> = shown.into_iter().map(|r| {
        let k = r.code.clone();
        // Core names every group; the page's own short names ("UK") where it has one.
        let name = match country(&r.code) { short if short != r.code || r.code == "US" => short, _ => r.name.clone() };
        pick(format!("region-{}", r.code), &name, r.code == now).stop().on_choose(move |s: &mut State, tx: &mut Tx| s.choose_region(k.clone(), tx))
    }).collect();
    if all.len() > most { list.push(pick("region-more".into(), t!("More countries"), false).stop().on_press(move |s: &mut State, tx: &mut Tx| show_more(s, tx, "regions", &next))); }
    list
}

/// The keys of `region_chips`, for a remote's rows.
fn region_stops(g: &Guide, first: usize) -> Vec<String> {
    let (all, now) = (&g.browse.countries, g.region.as_deref().unwrap_or(&g.browse.region));
    let most = if g.more.contains("regions") { all.len() } else { first.max(g.browse.homes) };
    all.iter().enumerate().filter(|(i, r)| *i < most || r.code == now).map(|(_, r)| format!("region-{}", r.code)).chain((all.len() > most).then(|| "region-more".to_string())).collect()
}

/// Tiles in rows. A long list builds only the rows near the screen.
fn tile_rows(key: String, list: &[usize], cols: usize, gap: f32, h: f32, tile: impl Fn(&State, usize) -> El + 'static) -> El {
    let list: std::rc::Rc<[usize]> = list.into();
    // A list of another length is another list to Rune, which keeps the old one's heights.
    let key = format!("{key}-{}-{cols}", list.len());
    let inner = key.clone();
    col().key(key).w_full().growth(GrowthSpec::default()).virtual_rows(list.len().div_ceil(cols), h + gap,
        move |_: &State, r| Cow::Owned(format!("{inner}-{r}")),
        move |s: &State, r| el().w_full().h(h + gap).child(row().gap(gap).children(list[r * cols..((r + 1) * cols).min(list.len())].iter().map(|&i| tile(s, i)))))
}

/// What stands in for a country's channels while they load, or when they can't.
fn waiting(g: &Guide) -> Option<&'static str> {
    if g.browse.loaded && g.region.as_ref().is_none_or(|r| *r == g.browse.region) { return None; }
    Some(if g.browse.failed { t!("Couldn’t load channels. Retrying…") } else { t!("Loading channels…") })
}

// ---- all channels ------------------------------------------------------------------------------------------------------------

pub(super) fn channels_page(s: &State, w: f32) -> El {
    let p = Page::of(w);
    let g = &s.live;
    let b = &g.browse;
    let kinds = || [None, Some("News"), Some("Movies"), Some("Kids"), Some("Documentary")].into_iter().map(|k| {
        pick(format!("kind-{}", k.unwrap_or("all")), &kind_name(k.unwrap_or("Everything")), g.channel_kind == k).stop().on_choose(move |s: &mut State, tx: &mut Tx| { s.live.channel_kind = k; s.live.detail = None; s.show_first(); tx.instant(); })
    }).collect::<Vec<_>>();
    let mut page = scroll_page(p, 16.0);
    // On a TV too the kinds have a line of their own: beside the countries both wrapped.
    page = if !p.wide() { page.children(switch(s).map(|t| row().child(t))).child(chips(p, "channel-regions", region_chips(s, 3))).child(chips(p, "channel-kinds", kinds())) }
        else { page.child(row().w(p.width).gap(24.0).items_center().children(switch(s)).child(chips(p, "channel-regions", region_chips(s, 3)).grow(1.0)).child(row().gap(10.0).children(kinds()))) };
    let tops = (0..3).map(|i| format!("live-tab-{i}")).chain(region_stops(g, 3)).chain(["all", "News", "Movies", "Kids", "Documentary"].map(|k| format!("kind-{k}"))).collect();
    sport::remote_row(s, "live-tabs-all".into(), tops, Some("live-tab-1".into()), None);
    if let Some(words) = waiting(g) { return page.child(blank(p, words)); }
    let main = p.main();
    let (cols, each) = p.columns(main, if p.phone() { 160.0 } else { 178.0 }, 10.0);
    let focus = g.detail.as_ref().filter(|_| p.beside()).map(|d| d.card.key.clone());
    let mut left = col().w(main).gap(10.0);
    let mut any = false;
    for (title, _) in KINDS {
        if g.channel_kind.is_some_and(|k| k != title) { continue; }
        let list = b.of(title);
        if list.is_empty() { continue; }
        any = true;
        let key = format!("all-{title}");
        let most = if g.more.contains(&key) || g.channel_kind.is_some() { list.len() } else { cols.min(list.len()) };
        let mut head = heading(&kind_name(title), None).h(34.0);
        if list.len() > most {
            sport::remote_row(s, format!("head-{key}"), vec![format!("{key}-all")], None, None);
            let (k, next) = (key.clone(), b.cards.get(list[most]).map_or(String::new(), |x| format!("chan-{}", x.mark.key)));
            head = head.child(see_all(key.clone(), list.len()).stop().on_press(move |s: &mut State, tx: &mut Tx| show_more(s, tx, &k, &next)));
        }
        // Rows are as tall as the fullest card needs: a logo takes a line, and so does what's on.
        let on_now = list[..most].iter().any(|&i| b.cards[i].now.is_some());
        let logos = list[..most].iter().any(|&i| b.cards[i].mark.logo.is_some());
        let h = match (on_now, logos) { (true, true) => 123.0, (true, _) => 90.0, (false, true) => 88.0, _ => 60.0 };
        // Rows far down aren't built yet: a remote's step brings the row in by its own key (`tile_rows`).
        for (n, line) in list[..most].chunks(cols).enumerate().filter(|_| p.tv()) {
            let row = format!("{}-{key}-{most}-{cols}-{n}", b.region);
            let stops = line.iter().enumerate().filter_map(|(x, &i)| Some((format!("chan-{}", b.cards.get(i)?.mark.key), (x as f32 + 0.5) * (each + 10.0)))).collect();
            sport::remote_line(s, row.clone(), stops, None);
            if let Some(r) = s.nav_rows.borrow_mut().last_mut().filter(|r| r.line == row) { r.reveal = Some(row); }
        }
        let on = focus.clone();
        left = left.child(head).child(tile_rows(format!("{}-{key}", b.region), &list[..most], cols, 10.0, h, move |s, i| channel_card(s, p, i, each, h, on.as_deref())));
    }
    if !any { left = left.child(label(t!("No channels of this kind here."), 15.0, 400.0, c(DIM)).pt(20.0).wrap()); }
    let mut body = row().w(p.width).items_start().gap(28.0).child(left);
    if let Some(d) = g.detail.as_ref().filter(|_| p.beside()) { body = body.child(copies_panel(s, p, d)); }
    page.child(body)
}

fn channel_card(s: &State, p: Page, i: usize, w: f32, h: f32, focus: Option<&str>) -> El {
    let g = &s.live;
    let Some(cd) = g.browse.cards.get(i) else { return el().size(w, h) };
    let m = &cd.mark;
    let mut b = ring(col().key(format!("chan-{}", m.key)).w(w).h(h).px(14.0).py(12.0).gap(5.0).radius(12.0).cursor(Cursor::Pointer), focus == Some(&m.key));
    if has_mark(s, &m.logo) { b = b.child(row().h(34.0).items_center().child(mark(s, &m.logo, &m.name, 64.0, 34.0, 14.0))).child(label(m.name.clone(), 14.0, 600.0, c(INK)).truncate()); }
    else { b = b.child(label(m.name.clone(), 17.0, 600.0, c(INK)).truncate()); }
    if let Some(x) = cd.now.as_ref().filter(|x| x.1 > g.now) {
        b = b.child(label(x.2.clone(), 13.0, 400.0, c(DIM)).truncate()).child(el().grow(1.0)).child(bar(done_bar(g.now, x), 3.0));
    }
    let (wide, key) = (p.beside(), m.key.clone());
    grow(b.role("button").label(m.name.clone())).stop().on_press(move |s: &mut State, _: &mut Tx| {
        if wide { s.load_channel(key.clone(), |_, _| {}); } else { s.load_channel(key.clone(), |s, tx| s.open_channel(tx)); }
    })
}

fn copies_panel(s: &State, p: Page, d: &Detail) -> El {
    let g = &s.live;
    let cd = &d.card;
    let mut b = panel(p).child(label(cd.name.clone(), 24.0, 700.0, c(INK)).wrap());
    if d.countries > 1 { b = b.child(label(tf!("live.inCountries", "n" => d.countries), 14.0, 400.0, c(DIM)).wrap()); }
    if let Some(x) = cd.on.iter().find(|x| x.0 <= g.now && x.1 > g.now) { b = b.child(label(tf!("live.programmeLeft", "title" => &x.2, "time" => length(x.1 - g.now)), 14.0, 400.0, c(DIM)).wrap()); }
    let offer = Offer::channel(&cd.key, &cd.name, &cd.keys);
    let best = d.streams.first().map(streams::sharp).filter(|q| !q.is_empty());
    b = b.child(line(Line { key: "copy-watch".into(), title: tf!("live.watchName", "name" => &cd.name), sub: t!("Starts with the best stream that works").into(), note: best, first: true, play: true }).stop().on_press({ let offer = offer.clone(); move |s: &mut State| s.watch_offer(&offer) }));
    if d.streams.len() > 1 {
        b = b.child(subheading(t!("Streams of this channel")));
        let (most, n) = (if g.more.contains("copies") { 60 } else { 5 }, d.streams.len().min(60));
        for (i, x) in d.streams.iter().take(most).enumerate() {
            let (offer, key, sharp) = (offer.clone(), x.key.clone(), streams::sharp(x));
            let others: Vec<(String, String)> = d.streams.iter().filter(|o| o.key != key).map(|o| (cd.name.clone(), o.key.clone())).collect();
            let mut words = streams::about_stream(x);
            let title = if words.is_empty() { tf!("live.streamNumber", "n" => i + 1) } else { words.remove(0) };
            let trouble = streams::trouble(x);
            if !trouble.is_empty() { words.push(streams::note_text(trouble)); }
            b = b.child(line(Line { key: format!("copy-{i}"), title, sub: words.join(", "), note: Some(sharp).filter(|q| !q.is_empty()), first: false, play: true }).stop().on_press(move |s: &mut State| {
                s.watch_keys(&offer.title, "", std::slice::from_ref(&key));
                s.live.or_else(others.clone());
                s.keep_offer(offer.clone());
            }));
        }
        if n > most { b = b.child(row().child(pick("copies-more".into(), &tf!("live.moreCount", "n" => n - most), false).stop().on_press(|s: &mut State, tx: &mut Tx| show_more(s, tx, "copies", "copy-5")))); }
    }
    // Its sisters: "CNN International" beside "CNN".
    if !d.sisters.is_empty() {
        b = b.child(subheading(&tf!("live.otherChannels", "name" => cd.name.split(' ').next().unwrap_or(""))));
        for (i, x) in d.sisters.iter().enumerate() {
            let key = x.key.clone();
            b = b.child(line(Line { key: format!("sister-{i}"), title: x.name.clone(), sub: String::new(), note: None, first: false, play: false }).stop().on_press(move |s: &mut State, _: &mut Tx| s.load_channel(key.clone(), |_, _| {})));
        }
    }
    b
}

// ---- My TV ------------------------------------------------------------------------------------------------------------------------

/// A channel being dragged up or down the order.
struct Moved(String);

fn move_to(s: &mut State, key: &str, to: usize) {
    let Some(order) = &mut s.live.order else { return };
    let Some(at) = order.iter().position(|m| m.key == key) else { return };
    let k = order.remove(at);
    order.insert(to.min(order.len()), k);
}

fn save_order(s: &mut State, tx: &mut Tx) {
    if let Some(order) = s.live.order.take() {
        let keys: Vec<&String> = order.iter().map(|m| &m.key).collect();
        net::post_then(&s.handle, "/api/live/mytv", serde_json::json!({ "cards": keys }).to_string(), move |s, r, tx| {
            // Back to the order as it was made, to press Done again.
            if r.is_err() && s.play.is_none() && s.dest.is_live_page() && s.live.order.is_none() {
                s.live.order = Some(order);
                s.live_view(View::Picker, tx);
            }
            s.live.error = r.is_err().then_some(t!("Couldn’t save your channels. Check your connection."));
            if r.is_err() { tx.announce(t!("Couldn’t save your channels. Check your connection."), rune::LiveRegion::Assertive); }
            (s.live.refresh, s.live.tv_at) = (0.0, 0.0);
            s.poll_live(tx);
        });
    }
    s.live_back(tx);
    tx.scroll_to_y("page", 0.0);
}

pub(super) fn picker_page(s: &State, w: f32) -> El {
    let p = Page::of(w);
    let g = &s.live;
    let order = g.order.as_deref().unwrap_or_default();
    let kind = g.channel_kind.unwrap_or("Main channels");
    let done = pick("picker-done".into(), t!("Done"), true).stop().on_act(|s: &mut State, tx: &mut Tx| save_order(s, tx));
    let mut page = scroll_page(p, 16.0).child(row().w(p.width).items_center().child(label(t!("Your channels"), 30.0, 700.0, c(INK)).grow(1.0)).child(done))
        .children(g.error.map(|e| label(e, 14.0, 400.0, c(0xFF9A8A)).wrap()));
    let kinds: Vec<El> = KINDS.iter().filter(|(k, _)| *k == kind || !g.browse.of(k).is_empty()).map(|(k, _)| {
        pick(format!("pick-kind-{k}"), &kind_name(k), *k == kind).stop().on_choose(move |s: &mut State, tx: &mut Tx| { s.live.channel_kind = Some(k); tx.instant(); })
    }).collect();
    page = if !p.wide() { page.child(chips(p, "pick-regions", region_chips(s, 3))).child(chips(p, "pick-kinds", kinds)) } else { page.child(row().w(p.width).gap(28.0).child(row().gap(8.0).children(region_chips(s, 3))).child(chips(p, "pick-kinds", kinds).grow(1.0))) };
    // Beside the grid on a wide page; above it, shorter, elsewhere.
    let side = if p.wide() { (p.width * 0.27).clamp(290.0, 360.0) } else { p.width };
    let main = if p.wide() { p.width - side - 28.0 } else { p.width };
    if let Some(words) = waiting(g) { return page.child(blank(p, words)); }
    let list = g.browse.of(kind);
    let gap = 12.0;
    let (cols, each) = p.columns(main, if p.phone() { 104.0 } else { 140.0 }, gap);
    let h = 118.0;
    // On a narrow page the order comes after the channels, so a long list is cut short of it.
    let most = if p.wide() || g.more.contains("picker") { list.len() } else { (cols * 8).min(list.len()) };
    let mut tiles = col().w(main).child(tile_rows(format!("pick-{}-{kind}", g.browse.region), &list[..most], cols, gap, h, move |s, i| pick_tile(s, p, i, each, h)));
    if list.is_empty() { tiles = tiles.child(label(t!("No channels of this kind here."), 15.0, 400.0, c(DIM)).wrap()); }
    let next = list.get(most).and_then(|&i| g.browse.cards.get(i)).map_or(String::new(), |x| format!("mine-{}", x.mark.key));
    if list.len() > most { tiles = tiles.child(row().child(pick("picker-more".into(), &tf!("live.moreInList", "n" => list.len() - most), false).stop().on_press(move |s: &mut State, tx: &mut Tx| show_more(s, tx, "picker", &next)))); }
    let panel = order_panel(s, p, order, side);
    if p.wide() { page.child(row().w(p.width).items_start().gap(28.0).child(tiles).child(panel)) } else { page.child(tiles).child(panel) }
}

fn pick_tile(s: &State, p: Page, i: usize, w: f32, h: f32) -> El {
    let g = &s.live;
    let Some(cd) = g.browse.cards.get(i) else { return el().size(w, h) };
    let m = &cd.mark;
    let on = g.order.as_ref().is_some_and(|o| o.iter().any(|x| x.key == m.key));
    let mut t = ring(col().key(format!("mine-{}", m.key)).w(w).h(h).px(12.0).py(11.0).gap(4.0).radius(12.0).justify_end().cursor(Cursor::Pointer), on);
    if has_mark(s, &m.logo) { t = t.child(row().h(38.0).items_center().child(mark(s, &m.logo, &m.name, (w - 24.0).min(74.0), 38.0, 13.0))).child(label(m.name.clone(), 14.0, 600.0, c(INK)).truncate()); }
    else { t = t.child(label(m.name.clone(), if p.phone() { 14.0 } else { 16.0 }, 600.0, c(INK)).wrap().max_lines(3)); }
    t = t.child(label(plural(cd.streams, Count::Stream), 12.0, 400.0, c(DIM)));
    if on { t = t.child(el().pin(None, Some(9.0), Some(9.0), None).child(tick())); }
    let m = m.clone();
    grow(t.role("button").label(m.name.clone())).stop().on_switch(on, move |s: &mut State| if let Some(o) = &mut s.live.order { if let Some(at) = o.iter().position(|x| x.key == m.key) { o.remove(at); } else { o.push(m.clone()); } })
}

/// My TV's order: drag a row, or move it with its arrows (the only way with a remote).
fn order_panel(s: &State, p: Page, order: &[Mark], w: f32) -> El {
    let mut b = col().key("order").w(w).px(16.0).py(18.0).gap(8.0).radius(18.0).fill(c(TILE_FILL).alpha(0.96))
        .child(row().w_full().px(4.0).pb(4.0).items_center().child(label(t!("In this order"), 17.0, 700.0, c(INK)).wrap().grow(1.0).min_w(0.0)).children((!order.is_empty() && !p.tv()).then(|| label(t!("Drag to move"), 13.0, 400.0, c(DIM)))));
    if order.is_empty() { return b.child(label(t!("Choose channels and they line up here."), 14.0, 400.0, c(DIM)).wrap()); }
    for (n, m) in order.iter().enumerate() {
        let key = &m.key;
        let size = tall(30.0);
        let round = |id: String, i: &'static rune::Icon, help: &str| el().key(id).role("button").label(help.to_owned()).size(size, size).radius(size / 2.0).center().hover_fill(white(0.14)).cursor(Cursor::Pointer).help(help.to_owned()).child(icon(i, 15.0).color(white(0.75))).stop();
        let (up, down, off, drag) = (key.clone(), key.clone(), key.clone(), key.clone());
        let mut r = row().key(format!("order-{key}")).w_full().h(50.0).pl(12.0).pr(6.0).gap(8.0).radius(10.0).items_center().fill(c(ROW_FILL)).hover_fill(c(0x2B2B2B)).cursor(Cursor::Grab)
            .child(label((n + 1).to_string(), 13.0, 400.0, c(DIM)).w(20.0));
        if has_mark(s, &m.logo) { r = r.child(row().w(46.0).child(mark(s, &m.logo, &m.name, 46.0, 30.0, 12.0))); }
        r = r.child(label(m.name.clone(), 15.0, 600.0, c(INK)).truncate().grow(1.0).shrink());
        if n > 0 { r = r.child(round(format!("up-{key}"), &icons::CHEVRON_LEFT, t!("live.moveUp")).icon_turn().on_choose(move |s: &mut State| move_to(s, &up, n - 1))); }
        if n + 1 < order.len() { r = r.child(round(format!("down-{key}"), &icons::CHEVRON_RIGHT, t!("live.moveDown")).icon_turn().on_choose(move |s: &mut State| move_to(s, &down, n + 1))); }
        r = r.child(round(format!("off-{key}"), &icons::CLOSE, t!("Remove")).on_switch(true, move |s: &mut State| if let Some(o) = &mut s.live.order { o.retain(|x| x.key != off); }));
        b = b.child(r.drag_payload(Moved(drag)).accepts_payload(|_: &State, x| x.is::<Moved>())
            .on_payload_drag_start(|_: &mut State, _, _: &mut Tx| haptics::say(Feel::Hold))
            .on_payload_drop(move |s: &mut State, x, _, _: &mut Tx| if let Some(Moved(k)) = x.downcast_ref::<Moved>() { move_to(s, k, n); }));
    }
    b
}

/// The left and right chevrons, turned to point up and down.
trait Turn { fn icon_turn(self) -> Self; }
impl Turn for El { fn icon_turn(self) -> El { self.rotate(std::f32::consts::FRAC_PI_2) } }
