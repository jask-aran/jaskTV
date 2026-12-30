//! Discovery for someone who has added nothing: the banner (`hero`, the one Movies and Shows have), On now, and the
//! shelves core made of what is free (its discovery.rs). On Home, and on Movies without the channels. With a source of
//! one's own, Movies and Shows have the Discovery of `home_page`, and Home one row of free films (`free::home_row`).
use super::*;
use crate::FREE_HERO;

/// How long what is on now is believed.
const NOW_FOR: f64 = 300.0;

/// Whether the free titles are all there is, so Discovery is made of them.
pub(super) fn full(s: &State) -> bool { s.free.as_ref().is_some_and(|f| f.full) }

/// Buttons above the shelves, one under the other or side by side, as a row the remote can step to.
pub(super) fn stops(s: &State, line: &str, keys: &[&str]) {
    if on_tv() { s.nav_rows.borrow_mut().push(crate::nav_grid::Row { line: line.into(), stops: keys.iter().map(|k| k.to_string()).collect(), ..Default::default() }); }
}

/// The banner and the rows; `channels`: On now as well.
pub(super) fn section(s: &State, w: f32, h: f32, channels: bool) -> Option<El> {
    let f = s.free.as_ref().filter(|f| f.full)?;
    // Another key on each page: the banner of one isn't the other's gone on.
    let mut out = col().key(if channels { "free-discovery-home" } else { "free-discovery-movies" }).w_full().gap(12.0);
    if !f.discovery.featured.is_empty() {
        if on_tv() {
            let stops = [format!("hero-{FREE_HERO}"), "hero-prev".into(), "hero-details".into(), "hero-next".into()].into();
            s.nav_rows.borrow_mut().push(crate::nav_grid::Row { line: format!("hero-{FREE_HERO}"), stops, own_sideways: true, ..Default::default() });
        }
        out = out.child(hero(s, &f.discovery, FREE_HERO, w, h));
    }
    if channels && !f.channels.is_empty() { out = out.child(free::on_now(s, f)); }
    let shelves = f.discovery.shelves.iter().filter(|x| !x.items.is_empty());
    Some(out.children(shelves.map(|x| free::films(s, &format!("free-{}", x.id), &x.title, &x.items, w)).collect::<Vec<_>>()))
}

/// Puts what is live in front of the featured films, in place of what was live before.
pub(crate) fn feature(featured: &mut Vec<Card>, event: Option<&Card>) {
    featured.retain(|c| !c.key.starts_with("live|"));
    if let Some(e) = event { featured.insert(0, e.clone()); }
}

impl State {
    /// What the banner `i` shows: Movies' (0), Shows' (1) or the free titles' ([`FREE_HERO`]).
    pub(crate) fn hero_home(&self, i: usize) -> Option<&Home> {
        if i == FREE_HERO { self.free.as_ref().filter(|f| f.full).map(|f| &f.discovery) } else { self.homes[i].as_ref() }
    }

    /// The title it is turned to.
    pub(crate) fn hero_card(&self, i: usize) -> Option<&Card> {
        let all = &self.hero_home(i)?.featured;
        all.get(self.hero[i] % all.len().max(1))
    }

    /// The banner of the page that is open.
    pub(crate) fn hero_page(&self) -> Option<usize> {
        let any = |i: &usize| self.hero_home(*i).is_some_and(|h| !h.featured.is_empty());
        let own = self.dest.home_index().filter(|i| self.scope[*i] == 0).filter(any);
        own.or_else(|| Some(FREE_HERO).filter(|i| matches!(self.dest, Dest::Home | Dest::Movies) && any(i)))
    }

    /// Core's answer about what is free. What is on now is asked for after it, and only where it is shown.
    pub(crate) fn take_free(&mut self, f: Free) {
        let ask = f.full && !f.channels.is_empty() && self.clock >= self.free_now_due;
        self.change_free(|s| s.free = Some(f));
        if ask { self.load_free_now(); }
    }

    /// May take seconds: it waits for the channel's owner.
    pub(crate) fn load_free_now(&mut self) {
        self.free_now_due = self.clock + NOW_FOR;
        net::get(&self.handle, "/api/free/now", |s: &mut State, r: Result<FreeNow, String>, _| if let Ok(n) = r { s.change_free(|s| s.free_now = n); });
    }

    /// Whoever turned the banner, or is on it with a remote, keeps the title they see. Else a live event is the first.
    fn change_free(&mut self, change: impl FnOnce(&mut Self)) {
        let stays = self.hero[FREE_HERO] > 0 || self.last_focus_key.as_deref().is_some_and(|k| k.starts_with("hero-"));
        let seen = self.hero_card(FREE_HERO).filter(|_| stays).map(|c| c.key.clone());
        change(self);
        let Some(f) = &mut self.free else { return };
        if f.full { feature(&mut f.discovery.featured, self.free_now.event.as_ref()); }
        self.hero[FREE_HERO] = seen.and_then(|k| f.discovery.featured.iter().position(|c| c.key == k)).unwrap_or(0);
    }

    /// The banner's title was pressed: a film's page, or what is live.
    pub(crate) fn open_featured(&mut self, card: Card, tx: &mut Tx) {
        match card.key.strip_prefix("live|") {
            Some(key) => self.watch_key(&card.title, key),
            None => self.open_card(card, tx),
        }
    }

    /// The banner's Play. Core says what of the film to play and from where, as for its page: started without asking, a
    /// film half seen would lose its place. With nothing to play its page says why.
    pub(crate) fn play_featured(&mut self, card: Card, tx: &mut Tx) {
        let Some(id) = card.tmdb.filter(|_| !card.key.starts_with("live|")) else { return self.open_featured(card, tx) };
        let from = self.dest;
        net::get(&self.handle, &format!("/api/title/movie/{id}?{}{}", self.source_query(), net::AT_HAND), move |s: &mut State, r: Result<TitlePage, String>, tx| {
            // Gone elsewhere since.
            if s.play.is_some() || !s.open.is_empty() || s.dest != from { return; }
            let item = r.ok().and_then(|page| { let eps = page.merged(); let item = to_play(&page, &card, &eps).map(|t| t.item); item });
            let Some(mut item) = item else { return s.open_card(card, tx) };
            stamp_identity(&mut item, &card, None);
            let next = item.next.clone();
            s.play(item, next);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec};

    type Rt = rune::Runtime<State>;

    fn film(n: i64) -> Card { Card { key: format!("movie:{n}"), title: format!("Film {n}"), tmdb: Some(n), backdrop: Some("/b.jpg".into()), ..Default::default() } }
    fn event() -> Card { Card { key: "live|free|a".into(), title: "Spacewalk".into(), status: Some("Live now".into()), ..Default::default() } }

    fn all() -> Free {
        let row = |id: &str, from: i64| Shelf { id: id.into(), title: id.into(), style: "posters".into(), items: (from..from + 5).map(film).collect::<Vec<_>>().into() };
        let channel = |k: &str| FreeChannel { key: format!("live|free|{k}"), name: k.into(), about: format!("About {k}"), ..Default::default() };
        Free { on: true, full: true, channels_on: true, channels: vec![channel("a"), channel("b")], films: (1..11).map(film).collect::<Vec<_>>().into(),
            discovery: Home { featured: vec![film(1), film(2), film(6)], shelves: vec![row("one", 1), row("two", 6)], ..Default::default() }, ..Default::default() }
    }

    fn runtime(fill: impl FnOnce(&mut State)) -> Rt {
        let size = if on_tv() { (960.0, 540.0) } else if phone_layout() { (412.0, 1400.0) } else { (1440.0, 1000.0) };
        let app = App::new(AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.account = Some(crate::Account { account: "signing_in".into(), ..Default::default() });
        (s.playlists, s.library, s.homes) = (Some(Vec::new()), Some(Default::default()), [Some(Home::default()), Some(Home::default())]);
        // Nothing here asks for what is on.
        s.free_now_due = f64::MAX;
        fill(&mut s);
        let mut rt = rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0));
        rt.hooks.on_key_capture = Some(crate::on_key);
        settle(&mut rt);
        rt
    }
    fn settle(rt: &mut Rt) { for _ in 0..30 { rt.frame(1.0 / 60.0); } }
    fn there(rt: &Rt, keys: &[&str]) -> Vec<bool> { keys.iter().map(|k| rt.presented(k).is_some()).collect() }

    #[test]
    fn what_is_live_comes_first_once() {
        let mut list = vec![film(1), film(2)];
        feature(&mut list, Some(&event()));
        feature(&mut list, Some(&event()));
        assert_eq!(list.iter().map(|c| c.key.as_str()).collect::<Vec<_>>(), ["live|free|a", "movie:1", "movie:2"]);
        feature(&mut list, None);
        assert_eq!(list.len(), 2);
    }

    /// Nothing added: the banner with its Play is on Home and Movies, the channels on Home; Shows leads there.
    #[test]
    fn with_nothing_added_there_is_all_of_it() {
        let mut rt = runtime(|s| s.take_free(all()));
        assert_eq!(there(&rt, &["hero-2", "hero-details", "home-add-source"]), [true, true, true]);
        if !on_tv() { assert_eq!(there(&rt, &["free-live|free|a"]), [true]); }
        assert_eq!(rt.state.hero_page(), Some(FREE_HERO));
        rt.update(|s, tx| s.select(Dest::Movies, tx));
        settle(&mut rt);
        assert_eq!(there(&rt, &["hero-2", "free-live|free|a", "browse-add-source-0"]), [true, false, true]);
        rt.update(|s, tx| s.select(Dest::Shows, tx));
        settle(&mut rt);
        assert_eq!((there(&rt, &["hero-2", "browse-add-source-1", "browse-free"]), rt.state.hero_page()), (vec![false, true, true], None));
    }

    /// With a source of one's own there is one row of films, no banner and no channels; turned off, nothing.
    #[test]
    fn beside_a_source_it_is_one_row() {
        let one = Free { on: true, films: vec![film(1)].into(), ..Default::default() };
        let mut rt = runtime(|s| { s.playlists = Some(vec![PlaylistRow { uid: "u".into(), enabled: true, ..Default::default() }]); s.take_free(one); });
        assert_eq!(there(&rt, &["free-movie:1", "hero-2", "home-add-source"]), [true, false, false]);
        assert_eq!(rt.state.hero_page(), None);
        rt.update(|s, _| s.take_free(Free::default()));
        settle(&mut rt);
        assert_eq!(there(&rt, &["free-movie:1"]), [false]);
    }

    /// What is live goes in front, unless someone has turned the banner: the title they see stays.
    #[test]
    fn the_banner_does_not_change_under_someone() {
        let mut rt = runtime(|s| s.take_free(all()));
        let live = || FreeNow { event: Some(event()), ..Default::default() };
        let seen = |rt: &Rt| rt.state.hero_card(FREE_HERO).unwrap().key.clone();
        rt.update(|s, _| s.change_free(|s| s.free_now = live()));
        assert_eq!(seen(&rt), "live|free|a");
        // Asked for again, as on each visit to Home.
        rt.update(|s, _| s.take_free(all()));
        assert_eq!((seen(&rt).as_str(), rt.state.hero_home(FREE_HERO).unwrap().featured.len()), ("live|free|a", 4));
        rt.update(|s, _| { s.hero[FREE_HERO] = 2; s.change_free(|s| s.free_now = FreeNow::default()); });
        assert_eq!(seen(&rt), "movie:2");
        rt.update(|s, _| s.change_free(|s| s.free_now = live()));
        assert_eq!(seen(&rt), "movie:2");
        // Its own menu is about a film, never about the event.
        rt.update(|s, _| { s.set_card_context("hero-2", &film(2), None); s.set_card_context("hero-2", &event(), None); });
        assert!(rt.state.tv_focus_ctx.is_none());
    }

    fn press(rt: &mut Rt, key: &str) {
        let r = rt.presented(key).unwrap_or_else(|| panic!("{key} isn't shown")).0;
        let (x, y) = (r[0] + r[2] / 2.0, r[1] + r[3] * 0.4);
        rt.pointer_move(x, y);
        rt.frame(1.0 / 60.0);
        rt.pointer_down(x, y);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(x, y);
        settle(rt);
    }

    /// A pressed card opens its page and nothing else: the focus it leaves behind isn't the search's. The search field
    /// opens the search when it is what was pressed.
    #[test]
    fn a_pressed_card_opens_its_page_and_not_the_search() {
        if on_tv() { return; }
        for (key, opens) in [("hero-2", "movie:1"), ("free-movie:3", "movie:3")] {
            for on in [Dest::Home, Dest::Movies] {
                // A short banner, so that the first row is on the screen under it.
                let mut rt = runtime(|s| { let mut f = all(); if key != "hero-2" { f.discovery.featured.clear(); } s.take_free(f); });
                rt.update(|s, tx| s.select(on, tx));
                settle(&mut rt);
                press(&mut rt, key);
                assert_eq!(rt.state.open.iter().map(|o| o.card.key.as_str()).collect::<Vec<_>>(), [opens], "{on:?} {key}");
                assert!(rt.state.search_closed() && !rt.state.search_focus, "{on:?} {key}: the search came up over it");
                rt.update(|s, tx| s.back(tx));
                settle(&mut rt);
                assert!(rt.state.open.is_empty() && rt.state.search_closed(), "{on:?} {key}: back again");
            }
        }
        if !desktop_layout() { return; }
        let mut rt = runtime(|s| s.take_free(all()));
        press(&mut rt, "search");
        assert!(rt.state.search_open && rt.state.search_focus);
    }

    /// What core says of a title while the search is over its page is there when the search is closed again.
    #[test]
    fn a_page_under_the_search_gets_its_details() {
        let mut rt = runtime(|s| s.take_free(all()));
        rt.update(|s, tx| {
            let card = Card { key: "movie:9".into(), title: "Runner".into(), tmdb: Some(9), ..Default::default() };
            let open = crate::Open { card, page: None, season: 1, downloaded_only: false, guide: Vec::new(), late: true, sources: None, person: None };
            s.titles.push_back((5.0, open.clone()));
            s.open = vec![open];
            s.begin_search();
            assert!(s.open.is_empty());
            let page = crate::model::TitlePage { details: Some(crate::model::Details { runtime: Some(98), ..Default::default() }), ..Default::default() };
            s.take_title(5.0, false, 9, false, Ok(page));
            s.close_search(tx);
            assert_eq!(s.open.last().and_then(|o| o.page.as_ref()).and_then(|p| p.details.as_ref()).and_then(|d| d.runtime), Some(98));
        });
    }

    /// A long name in the banner is set smaller and whole, and a title page with nothing more to say has no About.
    #[test]
    fn a_long_title_is_read_whole() {
        let (short, long) = (title_size("Sintel", 600.0), title_size("The Flight of Apollo 11: Eagle Has Landed and Comes Home", 320.0));
        assert_eq!(short, (44.0, 2));
        assert!(long.0 < 36.0 && long.1 > 2, "{long:?}");
        assert!(about(&crate::model::Details::default(), None).is_none());
        assert!(about(&crate::model::Details { genres: vec!["Drama".into()], ..Default::default() }, None).is_some());
    }

    /// Beside a source: nothing says that there is nothing to watch over what there is, and nothing is headed "Your
    /// Movies" with none of them.
    #[test]
    fn no_heading_stands_over_nothing() {
        let said = |rt: &Rt, key: &str| rt.presented(key).is_some();
        let one = || Free { on: true, films: vec![film(1)].into(), ..Default::default() };
        let mut rt = runtime(|s| {
            s.playlists = Some(vec![PlaylistRow { uid: "u".into(), enabled: true, ..Default::default() }]);
            let home = Home { shelves: vec![Shelf { id: "popular".into(), title: "Popular".into(), style: "posters".into(), items: vec![film(4)].into() }], ..Default::default() };
            s.homes = [Some(home.clone()), Some(home)];
            s.take_free(one());
        });
        assert!(said(&rt, "free-movie:1") && !said(&rt, "nothing-yet"));
        rt.update(|s, _| s.take_free(Free::default()));
        settle(&mut rt);
        assert!(said(&rt, "nothing-yet"));
        for dest in [Dest::Movies, Dest::Shows] {
            rt.update(|s, tx| s.select(dest, tx));
            settle(&mut rt);
            assert!(said(&rt, "popular-0") && !said(&rt, "yours"), "{dest:?}");
            rt.update(|s, _| s.library = Some(crate::Library { watchlist: vec![Card { show: dest == Dest::Shows, ..film(9) }], ..Default::default() }));
            settle(&mut rt);
            assert!(said(&rt, "yours"), "{dest:?}, with one saved");
            rt.update(|s, _| s.library = Some(Default::default()));
        }
    }

    /// The remote's rows are the page's, top to bottom, so that it reaches each of them.
    #[test]
    fn a_remote_reaches_every_row() {
        if !on_tv() { return; }
        let rt = runtime(|s| s.take_free(all()));
        let lines = |rt: &Rt| rt.state.nav_rows.borrow().iter().map(|r| r.line.clone()).collect::<Vec<_>>();
        assert_eq!(lines(&rt), ["home-sign-in", "home-add-source", "hero-2", "free-channels", "free-one", "free-two"]);
        let mut rt = rt;
        rt.update(|s, tx| s.select(Dest::Movies, tx));
        settle(&mut rt);
        assert_eq!(lines(&rt), ["browse-add-0", "hero-2", "free-one", "free-two"]);
        assert_eq!(discovery_end_target(&rt.state, 0).as_deref(), Some("hero-2"));
    }
}

#[cfg(test)]
mod i18n_tests {
    use super::*;
    use crate::ui::downloads::testkit;

    fn free() -> Free {
        let channel = FreeChannel { key: "live|free|a".into(), name: "Channel One".into(), what: "News".into(), ..Default::default() };
        Free { on: true, full: true, channels: vec![channel], discovery: Home::default(), ..Default::default() }
    }

    fn discovery_view(s: &State, _: &mut rune::Cx<State>) -> El {
        let (w, h) = testkit::sized();
        col().w_full().h_full().fill(c(CANVAS)).child(super::section(s, w, h, true).unwrap_or_else(el))
    }

    /// The free discovery shelves, with nothing added, show translated chrome in every language without overflow.
    #[test]
    fn the_free_discovery_shelves_follow_each_language_and_fit() {
        let now = ["On now", "En directo", "En ce moment", "Jetzt im Programm", "Passando agora"];
        testkit::each_locale(|pref| {
            let rt = testkit::view(|s| s.free = Some(free()), discovery_view);
            assert_eq!(testkit::unnamed(&rt), Vec::<String>::new(), "{pref:?}: unnamed controls");
            assert_eq!(testkit::overflow(&rt), Vec::<String>::new(), "{pref:?}: overflow");
            let word = testkit::in_language(pref, &now);
            assert!(testkit::says(&rt, word), "{pref:?}: no {word:?}");
        });
    }
}
