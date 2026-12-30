//! What Live TV puts in the player: the score of the game, or the programme and how far through it is; a title that
//! goes with the schedule; and On now, the other games and channels to go to without leaving.
use super::whatson::mark;
use super::*;
use crate::{t, tf};

/// How old a playing channel's programmes get before they're asked for again.
const PROGRAMMES: f64 = 1800.0;

/// How many of the things watched are remembered.
const BEEN: usize = 6;

/// What a card of On now says of what's on, and of what was before it.
pub(super) const PLAYING: &str = "Playing";
pub(super) const LAST: &str = "Last watched";

/// Where a row of On now goes. `Back`: to what was watched before this.
#[derive(Clone)]
pub(super) enum Go { Game(String), Channel(String), Back(Offer) }

/// The live key when a channel's details are due: a new channel, or past its deadline.
/// The copy is made only then: poll runs on every wake and frame.
fn watching_key<'a>(live: Option<&'a str>, watching_for: &str, watching_at: f64, clock: f64, copy: impl FnOnce(&'a str) -> String) -> Option<String> {
    let key = live?;
    (watching_for != key || clock >= watching_at).then(|| copy(key))
}

/// What's on at `now`, and what's after it.
fn around(on: &[Prog], now: i64) -> (Option<&Prog>, Option<&Prog>) {
    let at = on.iter().find(|x| x.0 <= now && x.1 > now);
    let from = at.map_or(now, |x| x.1 - MIN);
    (at, on.iter().find(|x| x.0 >= from && x.0 > now))
}

impl Guide {
    /// A channel by its key, from the TV page or what On now has.
    pub(super) fn card(&self, key: &str) -> Option<&Card> { self.tv.cards.iter().chain(self.now_feed.iter().flat_map(|x| &x.cards)).find(|c| c.key == key) }
}

impl State {
    /// The game that's playing, when that's what it was started as.
    pub(super) fn playing_game(&self) -> Option<&Event> {
        self.live_key()?;
        self.live.offer.as_ref()?.game.as_ref().and_then(|id| self.live.event(id))
    }

    /// The channel that's playing, once core has said which it is.
    fn playing_channel(&self) -> Option<&Card> { self.live.watching.as_ref().filter(|_| self.live_key() == Some(self.live.watching_for.as_str())) }

    /// Keeps what the player says of a live stream up to date: a game's score while the controls show it, a channel's
    /// programmes otherwise.
    pub(crate) fn poll_watching(&mut self) {
        if self.live_key().is_none() { return; }
        let clock = self.clock;
        if self.play.as_ref().is_some_and(|p| p.was_shown) {
            // The pages keep the time only while they show.
            self.live.now = now();
            if self.live.offer.as_ref().is_some_and(|o| o.game.is_some()) || on_now_open(self) { self.load_now(); }
        }
        // Only what had a picture is somewhere to go back to.
        if self.play.as_ref().is_some_and(|p| p.opened) {
            if let Some(on) = self.live.offer.as_ref().filter(|o| self.live.been.last().is_none_or(|x| x.title != o.title)).cloned() {
                self.live.been.retain(|x| x.title != on.title);
                self.live.been.push(on);
                if self.live.been.len() > BEEN { self.live.been.remove(0); }
            }
        }
        let Some(key) = watching_key(self.live_key(), &self.live.watching_for, self.live.watching_at, clock, |k| {
            #[cfg(test)]
            crate::copy_watch::bump_live_key();
            k.to_owned()
        }) else { return; };
        if self.live.watching_for != key { self.live.watching = None; }
        // Here before it's wanted, so On now opens with everything in it.
        self.load_now();
        self.live.watching_for = key.clone();
        self.live.watching_at = clock + PROGRAMMES;
        net::get(&self.handle, &format!("/api/live/channel?stream={}", crate::enc(&key)), move |s, r: Result<Detail, String>, tx| {
            // An event's own stream is of no channel.
            if s.live.watching_for != key { return; }
            (s.live.heard_for, s.live.streams) = (key, vec![]);
            if let Ok(d) = r { (s.live.watching, s.live.streams) = (Some(d.card), d.streams); }
            tx.instant();
        });
    }

    /// Asks what On now offers and how its games are going, when what there is is older than half a minute. A small
    /// answer: the pages' own are for when they show.
    fn load_now(&mut self) {
        if self.live.now_pending || self.clock < self.live.now_at { return; }
        self.live.now_pending = true;
        net::get(&self.handle, "/api/live/now", |s, r: Result<NowFeed, String>, tx| {
            s.live.now_pending = false;
            let Ok(feed) = r else { s.live.now_at = s.clock + 60.0; return };
            // An old answer comes at once and has a new one made: that is asked for shortly, not at the next look.
            s.live.now_at = s.clock + if feed.loading() { 3.0 } else { 30.0 };
            let (sport, cards, saved) = feed.split(now());
            let g = &mut s.live;
            g.now_feed = Some(Now { games: sport.events.iter().map(|e| e.id.clone()).collect(), cards, saved });
            // The games join the Sport page's, which has their days and everything else.
            for e in sport.events { match g.sport.events.iter_mut().find(|x| x.id == e.id) { Some(x) => *x = e, None => g.sport.events.push(e) } }
            for info in sport.sports { if g.sport_info(&info.key).is_none() { g.sport.sports.push(info); } }
            if !g.sport.loaded { g.sport.teams = sport.teams; }
            s.conceal_scores();
            s.refresh_on_now();
            tx.instant();
        });
    }

    /// Games being played that the account has a stream of, as core orders them, else followed teams' first.
    fn live_games(&self) -> Vec<&Event> {
        let g = &self.live;
        if let Some(x) = &g.now_feed { return x.games.iter().filter_map(|id| g.event(id)).filter(|e| e.live && e.best().is_some()).collect(); }
        let mut games: Vec<&Event> = g.sport.events.iter().filter(|e| e.live && e.best().is_some()).collect();
        games.sort_by_key(|e| (!g.mine(e), e.start));
        games
    }

    /// Starts something else from the player: the sound, the picture's fit and what Back goes to stay.
    pub(super) fn switching(&mut self, start: impl FnOnce(&mut State)) {
        let was = self.play.as_ref().map(|p| (p.volume, p.muted, p.fill, p.fill_auto));
        let from = self.live.played_from.clone();
        start(self);
        let Some((volume, muted, fill, auto)) = was else { return };
        self.live.played_from = from;
        if let Some(p) = &mut self.play {
            (p.volume, p.muted, p.fill, p.fill_auto) = (volume, muted, fill, auto);
            p.apply_volume();
        }
    }

    pub(super) fn go(&mut self, to: &Go) {
        match to {
            Go::Channel(key) => { let key = key.clone(); self.switching(|s| s.watch_tv(&key)); }
            Go::Game(id) => {
                let Some(offer) = self.live.event(id).and_then(sport::best_offer) else { return };
                self.switching(|s| s.watch_offer(&offer));
            }
            Go::Back(offer) => self.switching(|s| s.watch_offer(offer)),
        }
    }

    /// Out of the player, to the page of the game that wouldn't play.
    fn leave_for_game(&mut self, id: &str, tx: &mut Tx) {
        self.stop(tx);
        if self.dest.is_live_page() && matches!(&self.live.view, View::Game(on) if on == id) { return; }
        self.select(Dest::Live, tx);
        self.live_view(View::Game(id.to_string()), tx);
    }

    /// What else is on, over the picture. `from`: the button, for the remote to go back to.
    pub(crate) fn open_on_now(&mut self, from: &str, tx: &mut Tx) {
        if on_now_open(self) || self.live_key().is_none() { return; }
        let clock = self.clock;
        let Some(p) = &mut self.play else { return };
        p.close_panels();
        p.streams_open = true;
        p.tv_controls_hidden = false;
        p.shown_until = clock + 3.0;
        self.live.now = now();
        self.load_now();
        let rows = self.on_now();
        // On what was watched last, so Down and OK go back and forth between two.
        let at = rows.iter().position(|x| x.note == LAST).or_else(|| rows.iter().position(|x| x.note != PLAYING)).unwrap_or(0);
        self.open_list_at(Sheet::on_now(rows), at, tx);
        if let Some(came) = self.live.came.last_mut() { came.0 = from.to_string(); }
    }

    /// The open On now list again, as its answers come.
    pub(super) fn refresh_on_now(&mut self) {
        if !self.live.sheet.as_ref().is_some_and(Sheet::is_on_now) { return; }
        let rows = self.on_now();
        if let Some(sheet) = &mut self.live.sheet { sheet.rows = settle(std::mem::take(&mut sheet.rows), rows); }
    }

    /// Games being played that the account has, and what's on the channels the viewer saved (their country's main ones
    /// until there are any). What was watched last is first of its kind.
    fn on_now(&self) -> Vec<Choice> {
        let g = &self.live;
        let (key, game) = (self.live_key(), self.playing_game().map(|e| e.id.as_str()));
        let note = |on: bool| if on { PLAYING } else { "" };
        let mut games: Vec<Choice> = self.live_games().into_iter().take(30).map(|e| {
            let info = g.sport_info(&e.sport);
            let stage = [e.score(), e.detail.clone().or_else(|| e.session.clone())].into_iter().flatten().collect::<Vec<_>>().join(", ");
            Choice {
                title: e.title.clone(), sub: if stage.is_empty() { info.map(|i| i.label.clone()).unwrap_or_default() } else { stage }, note: note(game == Some(e.id.as_str())),
                go: Some(Go::Game(e.id.clone())), ..Default::default()
            }
        }).collect();
        // Until core answers, the TV page's own, if it has been open.
        let cards: Vec<&Card> = match &g.now_feed {
            Some(x) => x.cards.iter().collect(),
            None => g.tv.lead.iter().chain(g.tv.main.iter().filter(|_| !g.tv.mine)).filter_map(|&i| g.tv.cards.get(i)).take(16).collect(),
        };
        let mut channels: Vec<Choice> = cards.into_iter().map(|card| {
            let on = around(&card.on, g.now).0;
            Choice {
                title: on.map_or_else(|| card.name.clone(), |x| x.2.clone()), sub: on.map(|x| tf!("live.programmeLeft", "title" => &card.name, "time" => length(x.1 - g.now))).unwrap_or_default(),
                note: note(game.is_none() && key.is_some_and(|k| card.keys.iter().any(|x| x == k))), go: Some(Go::Channel(card.key.clone())), ..Default::default()
            }
        }).collect();
        let on = g.offer.as_ref().map(|o| o.title.as_str());
        if let Some(last) = g.been.iter().rev().find(|o| Some(o.title.as_str()) != on) {
            let list = if last.game.is_some() { &mut games } else { &mut channels };
            let at = list.iter().position(|x| match &x.go {
                Some(Go::Game(id)) => last.game.as_ref() == Some(id),
                Some(Go::Channel(key)) => g.card(key).is_some_and(|c| last.ways.iter().flat_map(|w| &w.1).any(|k| c.keys.contains(k))),
                _ => false,
            });
            match at {
                Some(at) if list[at].note.is_empty() => {
                    let mut row = list.remove(at);
                    row.note = LAST;
                    // Its name, beside that: there's no room for how long is left, which its bar shows.
                    if let Some(Go::Channel(key)) = &row.go { if let Some(card) = g.card(key).filter(|_| !row.sub.is_empty()) { row.sub = card.name.clone(); } }
                    list.insert(0, row);
                }
                Some(_) => {}
                // A game that isn't among those being played is over.
                None if last.game.is_some() => {}
                None => list.insert(0, Choice { title: last.title.clone(), note: LAST, go: Some(Go::Back(last.clone())), ..Default::default() }),
            }
        }
        games.into_iter().chain(channels).collect()
    }
}

/// The list with its new answers, each row where it was: a card must not become another under a remote. What's gone stays
/// until the list is opened again, and what's new goes last.
fn settle(old: Vec<Choice>, new: Vec<Choice>) -> Vec<Choice> {
    let same = |a: &Choice, b: &Choice| match (&a.go, &b.go) {
        (Some(Go::Game(a)), Some(Go::Game(b))) | (Some(Go::Channel(a)), Some(Go::Channel(b))) => a == b,
        // What was watched last, before and after its card came.
        (Some(Go::Game(_)), _) | (_, Some(Go::Game(_))) => false,
        _ => a.note == LAST && b.note == LAST,
    };
    let mut new: Vec<Option<Choice>> = new.into_iter().map(Some).collect();
    let mut out: Vec<Choice> = old.into_iter().map(|row| new.iter_mut().find(|x| matches!(&**x, Some(x) if same(&row, x))).and_then(Option::take).unwrap_or(row)).collect();
    out.extend(new.into_iter().flatten());
    out
}

/// Whether On now is over the player, in the place of its buttons.
pub(crate) fn on_now_open(s: &State) -> bool { s.live.sheet.as_ref().is_some_and(Sheet::is_on_now) }

/// On now, along the bottom of the picture, which plays on above it: the games on one line of cards and the viewer's
/// channels on another, as Live TV's own page has them.
pub(super) fn on_now_over(s: &State, sheet: &Sheet, w: f32) -> El {
    let tv = on_tv();
    // The player on a TV is drawn larger than Live TV's pages are.
    let k = if tv { tv_metrics::LIVE_ZOOM } else if crate::ui::phone_layout() { 0.9 } else { 1.0 };
    let inset = if tv { tv_metrics::PLAYER_PAD_X } else if crate::ui::phone_layout() { 16.0 } else { 28.0 };
    // Room round the cards for a remote's ring, which the line would cut off.
    let ring: f32 = if tv { 5.0 } else { 0.0 };
    let (games, channels): (Vec<usize>, Vec<usize>) = (0..sheet.rows.len()).partition(|&i| matches!(sheet.rows[i].go, Some(Go::Game(_))));
    let line = |name: &str, key: &str, list: &[usize]| (!list.is_empty()).then(|| {
        let at = |i: Option<&usize>| format!("sheet-row-{}", i.copied().unwrap_or(0));
        let cards = row().key(key.to_string()).w(w).scroll_x().scroll_x_wheel(true).scroll_mouse_drag(true).scroll_margin(inset).gap(10.0 * k).px(inset).py(ring)
            .children(list.iter().map(|&i| on_now_card(s, &sheet.rows[i], i, k)));
        col().w(w).gap(8.0 * k - ring.min(8.0 * k)).child(label(name.to_string(), 14.0 * k, 700.0, Color::WHITE).pl(inset)).child(ends(cards, at(list.first()), at(list.last())))
    });
    let games = line(t!("Games on now"), "on-now-games", &games);
    let channels = line(if s.live.now_feed.as_ref().map_or(s.live.tv.mine, |x| x.saved) { t!("Your channels") } else { t!("On TV") }, "on-now-channels", &channels);
    let mut body = col().key("on-now").pin(Some(0.0), None, Some(0.0), Some(0.0)).pt(70.0 * k).pb(if tv { 27.0 } else { 22.0 }).gap(14.0 * k).gradient(black(0.0), black(0.88)).children(games).children(channels);
    // Before the first answer, or with nothing else on.
    if sheet.rows.is_empty() { body = body.child(label(if s.live.now_pending { t!("Loading…") } else { t!("Nothing else is on.") }, 15.0 * k, 500.0, white(0.85)).pl(inset).pb(10.0)); }
    el().key("on-now-shade").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).on_background_press(|s: &mut State, tx: &mut Tx| s.close_streams(tx))
        .child(body.role("dialog").label(t!("On now")).on_background_press(|_: &mut State| {}).modal_tx(true, |s: &mut State, tx: &mut Tx| s.close_streams(tx)).tv_scope())
}

/// A score as short as a card needs: of a cricket side's two innings, "217 & 143/5", the one it's in.
fn brief(score: &str) -> &str { score.rsplit(" & ").next().unwrap_or(score).trim() }

/// One thing on now: a game's two sides with their scores and how far it is, or a channel's logo, its programme and how
/// far through that is.
fn on_now_card(s: &State, x: &Choice, i: usize, k: f32) -> El {
    let playing = x.note == PLAYING;
    let note = |ink: Color| label(super::streams::note_text(x.note), 11.5 * k, 700.0, ink);
    let ink = if playing { c(GREEN) } else { white(0.95) };
    let logo = |logo: &Option<String>, name: &str| el().w(56.0 * k).h(38.0 * k).center().child(mark(s, logo, name, 56.0 * k, 38.0 * k, 11.0 * k));
    let game = match &x.go { Some(Go::Game(id)) => s.live.event(id), _ => None };
    let card = row().key(format!("sheet-row-{i}")).role("button").label(x.title.clone()).w(292.0 * k).h(74.0 * k).px(13.0 * k).gap(12.0 * k).radius(12.0 * k).items_center().cursor(Cursor::Pointer)
        .fill(if playing { c(0x1C2B24).alpha(0.95) } else { c(0x1D1D1D).alpha(0.92) }).hover_fill(c(0x303030)).press_fill(c(0x3A3A3A)).border(1.5, if playing { c(GREEN) } else { white(0.1) })
        .stop().focus_fill(c(0x424242)).on_press(move |s: &mut State, tx: &mut Tx| s.pick_stream(i, tx));
    if let Some(e) = game.filter(|e| e.sides.len() == 2) {
        let sides = col().grow(1.0).shrink().gap(7.0 * k).children(e.sides.iter().map(|side| {
            row().w_full().gap(9.0 * k).items_center().child(crest(s, side, 24.0 * k, 24.0 * k)).child(label(side.short.clone(), 14.0 * k, 600.0, c(INK)).truncate().grow(1.0).shrink())
                .children(side.score.as_deref().map(brief).filter(|x| !x.is_empty()).map(|x| label(x, 17.0 * k, 700.0, Color::WHITE)))
        }));
        let state = if !x.note.is_empty() { note(ink) } else if e.live { label(t!("Live"), 11.5 * k, 700.0, c(RED_TEXT)) } else { label("", 11.5 * k, 700.0, c(DIM)) };
        let how = col().w(76.0 * k).gap(4.0 * k).child(state)
            .children(e.detail.clone().or_else(|| e.session.clone()).filter(|x| !x.is_empty()).map(|x| label(x, 12.0 * k, 500.0, white(0.8)).truncate()));
        return card.child(sides).child(el().w(1.0).h(40.0 * k).fill(white(0.14))).child(how);
    }
    let mut done = None;
    let face = match &x.go {
        Some(Go::Game(_)) => logo(&game.and_then(|e| s.live.sport_info(&e.sport)).and_then(|i| i.logo.clone()), &x.title),
        Some(Go::Channel(key)) => {
            let card = s.live.card(key);
            done = card.and_then(|x| around(&x.on, s.live.now).0).map(|p| done_bar(s.live.now, p));
            logo(&card.and_then(|x| x.logo.clone()), card.map_or("", |x| x.name.as_str()))
        }
        _ => logo(&None, &x.title),
    };
    let mut state = row().w_full().gap(6.0 * k).items_center();
    if !x.note.is_empty() { state = state.child(note(ink)); }
    let words = col().grow(1.0).shrink().gap(4.0 * k).child(label(x.title.clone(), 14.0 * k, 700.0, c(INK)).truncate())
        .child(state.child(label(x.sub.clone(), 12.0 * k, 500.0, white(0.8)).truncate().shrink())).children(done.map(|done| bar(done, 3.0)));
    card.child(face).child(words)
}

/// The two lines at the top of the player: the channel, then what's on it now, which changes while it plays.
pub(crate) fn player_title(s: &State, p: &crate::Play) -> (Option<String>, String) {
    let item = (p.item.subtitle.clone(), p.item.title.clone());
    if s.live_key().is_none() || s.playing_game().is_some() { return item; }
    let Some(card) = s.playing_channel() else { return item };
    match around(&card.on, now()).0 { Some(x) => (Some(card.name.clone()), x.2.clone()), None => item }
}

/// A live stream wouldn't play, and what comes next isn't known yet: the ring goes on turning.
pub(crate) fn moving_on(s: &State, p: &crate::Play) -> bool {
    // The website's app only ever says that it can't play it.
    !cfg!(all(target_arch = "wasm32", feature = "demo")) && s.live_key().is_some() && p.gave_up() && !p.opened && p.in_use.holder.is_none() && !s.live.gave_out
}

/// While a live stream opens, under the ring: whose it is, and which one it is after others didn't play. `ring`: how wide that is.
pub(crate) fn opening(s: &State, p: &crate::Play, ring: f32, k: f32) -> Option<El> {
    let key = s.live_key()?;
    let logo = s.playing_channel().and_then(|x| x.logo.clone())
        .or_else(|| s.playing_game()?.ways.iter().find(|w| w.keys.iter().any(|x| x == key) || w.stations.iter().any(|x| x.1 == key))?.logo.clone())
        .or_else(|| s.live.now_feed.iter().flat_map(|x| &x.cards).chain(&s.live.tv.cards).find(|x| x.keys.iter().any(|x| x == key))?.logo.clone());
    let name = p.item.subtitle.clone().unwrap_or_else(|| p.item.title.clone());
    let n = s.live.given_up.len() + 1;
    let again = (n > 1).then(|| label(tf!("live.tryingStream", "n" => n, "total" => n + s.live.spare.len()), 13.0 * k, 400.0, white(0.7)));
    let words = col().items_center().gap(8.0 * k).children(logo.is_some().then(|| mark(s, &logo, &name, 96.0 * k, 44.0 * k, 14.0 * k)))
        .child(label(name, 15.0 * k, 600.0, white(0.9)).truncate().max_w(420.0)).children(again);
    // As far under the middle as the ring reaches, whatever the words' height: they hang from there.
    Some(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).inert().child(col().w_full().h_full().child(el().w_full().h_frac(0.5)).child(col().w_full().pt(ring / 2.0 + 18.0).items_center().child(words))))
}

/// What is said once every stream there is has been tried, or the one there is: what was found, and when the game is on.
pub(super) fn last_words(s: &State) -> String {
    let g = &s.live;
    let why = s.play.as_ref().and_then(|p| p.error.as_deref()).unwrap_or("");
    let tried = g.given_up.len();
    if why == crate::BROADCAST_ENDED { return crate::t!("The live broadcast ended.").into(); }
    if !g.given_up.iter().all(|x| x.dead) {
        let says = |words: &[&str]| words.iter().any(|w| why.contains(w));
        return if tried > 1 { tf!("live.nonePlay", "tried" => tried) }
            else if says(&["401", "403", "405"]) { t!("Your provider refused this stream.").into() }
            else if says(&[crate::NET_ERROR, crate::TIMEOUT_ERROR, "reach", "timed out"]) { t!("This stream couldn’t be reached.").into() }
            else if says(&[crate::DEVICE_ERROR, "on this device"]) { t!("This device can’t play this stream.").into() }
            else { t!("This stream won’t play.").into() };
    }
    if tried == 1 && s.play.as_ref().is_some_and(|p| p.nothing == "gone") { return t!("This stream is no longer in your playlist.").into(); }
    let several = |what: &str| tf!("live.noneHas", "tried" => tried, "what" => what);
    let Some(e) = s.playing_game() else {
        let channel = g.offer.as_ref().is_some_and(|o| o.channel.is_some());
        return match (tried > 1, channel) {
            (true, _) => several(t!("anything")),
            (_, true) => t!("This channel has nothing on right now.").into(),
            _ => t!("Nothing is on this stream right now.").into(),
        };
    };
    let found = if tried > 1 { several(t!("this game")) } else { t!("This game’s stream has nothing on it right now.").into() };
    let (now, day) = (now(), day_of(e.start));
    let timed = !e.untimed && !e.all_day;
    let when: String = if e.done { t!("The game is over.").into() }
        else if timed && e.start > now {
            if day == day_of(now) { tf!("live.gameBeginsAt", "time" => clock(e.start)) }
            else { tf!("live.gameBeginsOnAt", "weekday" => weekday(day), "time" => clock(e.start)) }
        }
        // A Test's later days began at a time nobody gave.
        else if timed && e.live && day == day_of(now) { tf!("live.gameBeganAt", "time" => clock(e.start)) }
        else { String::new() };
    if when.is_empty() { found } else { tf!("live.foundPlus", "found" => found, "note" => when) }
}

/// Whether there is a stream of what's playing that hasn't been tried.
fn untried(s: &State) -> bool {
    let g = &s.live;
    let mut known = g.offer.iter().flat_map(|o| &o.ways).flat_map(|w| &w.1).chain(g.streams.iter().filter(|_| s.live_key() == Some(g.heard_for.as_str())).map(|x| &x.key));
    s.can_choose_stream() && known.any(|k| !g.given_up.iter().any(|x| x.key == *k))
}

/// The button a remote starts on once nothing plays: the streams left to choose from, else what else is on, unless this one
/// may well play the next time it's asked for.
pub(super) fn way_out(s: &State) -> &'static str {
    if untried(s) { "error-streams" } else if s.live.given_up.iter().any(|x| x.dead) { "error-on-now" } else { "retry-playback" }
}

/// Beside Retry when a live stream won't play: its other streams, what else is on, and the game's page, which says where
/// else it is shown.
pub(crate) fn ways_out(s: &State) -> Vec<El> {
    if s.live_key().is_none() { return vec![]; }
    let button = |key: &str, name: &str| el().key(key.to_string()).role("button").label(name.to_string()).h(40.0).px(20.0).radius(20.0).center().fill(white(0.15)).hover_fill(white(0.25)).cursor(Cursor::Pointer).tv().child(label(name.to_string(), 14.0, 600.0, Color::WHITE));
    let mut out = Vec::new();
    // Not a list with only this one in it.
    let one = s.live.gave_out && s.live.given_up.len() < 2 && !untried(s);
    if s.can_choose_stream() && !one { out.push(button("error-streams", t!("Other streams")).on_press(|s: &mut State, tx: &mut Tx| s.open_player_streams("error-streams", tx))); }
    out.push(button("error-on-now", t!("On now")).on_press(|s: &mut State, tx: &mut Tx| s.open_on_now("error-on-now", tx)));
    if let Some(id) = s.playing_game().map(|e| e.id.clone()) { out.push(button("error-game", t!("About the game")).on_press(move |s: &mut State, tx: &mut Tx| s.leave_for_game(&id, tx))); }
    out
}

/// Over the player's buttons, where a film has its seek bar: how far through the programme is and what's next. `k`: how large, 1 on a desktop.
pub(crate) fn player_strip(s: &State, w: f32, k: f32) -> Option<El> {
    // Not a game's score: the broadcast has its own, and ours is behind it or, worse, ahead of the picture.
    if let Some(e) = s.playing_game() {
        let way = e.best()?;
        let key = way.keys.first()?;
        let (source, stream) = crate::recordings::stream_parts(key);
        let channel = if way.title == "Event stream" { "" } else { way.title.as_str() };
        return Some(col().key("player-programme").w(w).gap(4.0 * k)
            .child(row().w_full().justify_end().child(crate::ui::recordings::game_button(s, "rec-player", &e.title, source, stream, channel, e.start, e.start.saturating_add(3 * HOUR)))));
    }
    let card = s.playing_channel()?;
    let (on, next) = around(&card.on, now());
    let record = || on.and_then(|x| card.keys.first().map(|key| {
        let (source, stream) = crate::recordings::stream_parts(key);
        crate::ui::recordings::programme_button(s, "rec-player", &x.2, source, stream, &card.name, x.0, x.1)
    }));
    let after = |out: El| match next { Some(n) => out.child(label(tf!("live.nextProgramme", "title" => &n.2, "time" => clock(n.0)), 13.0 * k, 400.0, white(0.75)).wrap().min_w(0.0)), None => out };
    let with_record = |out: El| match record() { Some(b) => out.child(row().w_full().pt(4.0 * k).justify_end().child(b)), None => out };
    if let Some(r) = recording(s) { return Some(with_record(after(col().key("player-programme").w(w).gap(4.0 * k).child(recorded_bar(s, &r, w, k))))); }
    let x = on?;
    let time = |t: i64| label(clock(t), 12.5 * k, 500.0, white(0.75));
    let out = col().key("player-programme").w(w).gap(6.0 * k)
        .child(row().w_full().gap(12.0 * k).items_center().child(time(x.0)).child(el().grow(1.0).child(bar(done_bar(now(), x), 4.0))).child(time(x.1)));
    Some(with_record(after(out)))
}

/// A channel its provider records, as far back as its bar goes.
struct Recorded<'a> {
    card: &'a Card,
    key: &'a str,
    /// What was and is on, in order; the guide may have gaps.
    on: Vec<&'a Prog>,
    from: i64,
    to: i64,
}

/// How far back the bar goes, unless what's on began before that. What was on earlier is in the Guide.
const BACK: i64 = 3 * HOUR;

fn recording(s: &State) -> Option<Recorded<'_>> {
    let card = s.playing_channel()?;
    let (key, days) = card.archive.as_ref()?;
    let (now, oldest) = (now(), now() - days * DAY);
    let current = around(&card.on, now).0;
    let mut on: Vec<&Prog> = card.earlier.iter().chain(&card.on).filter(|x| x.0 >= oldest && x.0 <= now && (x.0 >= now - BACK || x.1 > now)).collect();
    on.sort_by_key(|x| x.0);
    on.dedup_by_key(|x| x.0);
    let from = on.first().map_or(now - BACK, |x| x.0);
    Some(Recorded { card, key, on, from, to: current.map_or(now, |x| x.1) })
}
pub(crate) fn recorded(s: &State) -> bool { recording(s).is_some() }

/// What was on a recorded channel, up to the end of what is: a piece for each programme, with the time each began. How far
/// it is shown is white, and pressing goes there. The pointer says what was on, and when.
fn recorded_bar(s: &State, r: &Recorded, w: f32, k: f32) -> El {
    let (from, long, live) = (r.from, (r.to - r.from).max(1), now());
    let behind = s.play.as_ref().and_then(|p| p.behind(s.clock)).unwrap_or(0.0);
    let shown = live - (behind * 1000.0) as i64;
    let x = |t: i64| ((t - from) as f32 / long as f32).clamp(0.0, 1.0) * w;
    // Pieces: the programmes, and what's between them.
    let mut cuts: Vec<i64> = r.on.iter().flat_map(|p| [p.0, p.1]).filter(|t| *t > from && *t < r.to).collect();
    cuts.push(from);
    cuts.push(r.to);
    cuts.sort_unstable();
    // Two guides' times a minute apart are one change.
    cuts.dedup_by(|b, a| *b - *a < 2 * MIN);
    let mut bar = el().key("programme-bar").w(w).h(24.0).cursor(Cursor::Pointer).hover_group();
    for c in cuts.windows(2) {
        let (a, b) = (x(c[0]), (x(c[1]) - if c[1] < r.to { 3.0 } else { 0.0 }).max(x(c[0]) + 1.0));
        let part = |to: i64, ink: Color| { let end = x(to).min(b); (end > a).then(|| el().pin(Some(a), Some(10.0), None, None).size(end - a, 4.0).radius(2.0).fill(ink)) };
        bar = bar.children(part(r.to, white(0.16))).children(part(live, white(0.36))).children(part(shown, Color::WHITE));
    }
    let tip = s.play.as_ref().and_then(|p| p.hover_at).map(|f| from + (f64::from(f) * long as f64) as i64).filter(|t| *t <= live).map(|t| {
        let what = r.on.iter().find(|p| p.0 <= t && p.1 > t).map(|p| tf!("live.programmeTip", "time" => clock(t), "title" => &p.2)).unwrap_or_else(|| clock(t));
        let wide = 260.0f32.min(w);
        el().pin(Some((x(t) - wide / 2.0).clamp(0.0, w - wide)), Some(-22.0), None, None).size(wide, 22.0).center().child(label(what, 12.5, 600.0, Color::WHITE).truncate())
    });
    let marks: Vec<f32> = cuts.iter().map(|t| x(*t) / w).collect();
    let bar = bar.on_pointer_move_local(|s: &mut State, e: rune::PointerEvent, tx: &mut Tx| {
            tx.instant();
            if let Some(p) = s.play.as_mut().filter(|_| e.w > 0.0) { p.hover_at = Some((e.x / e.w).clamp(0.0, 1.0)); }
        })
        .on_hover_change(|s: &mut State, on: bool, _: &mut Tx| if let Some(p) = s.play.as_mut().filter(|_| !on) { p.hover_at = None; })
        .on_drag(move |s: &mut State, d: &mut rune::Drag, _: &mut Tx| {
            haptics::sought(d, 0.0, &marks);
            if d.w > 0.0 && d.phase == rune::Phase::Up { s.go_in_programme(from + (f64::from((d.x / d.w).clamp(0.0, 1.0)) * long as f64) as i64); }
        })
        .child(el().pin(Some((x(shown) - 6.0).clamp(0.0, (w - 12.0).max(0.0))), Some(6.0), None, None).size(12.0, 12.0).radius(6.0).fill(Color::WHITE).group_scale(1.2))
        .children(tip);
    // The times where there's room: both ends first, then each change.
    let wide = 64.0 * k;
    let mut taken: Vec<f32> = Vec::new();
    let mut times = el().w(w).h(15.0 * k);
    for t in [from, r.to].into_iter().chain(cuts.iter().copied().filter(|t| *t > from && *t < r.to)) {
        let at = (x(t) - if t == from { 0.0 } else if t == r.to { wide } else { wide / 2.0 }).clamp(0.0, (w - wide).max(0.0));
        if taken.iter().any(|o| (o - at).abs() < wide) { continue; }
        taken.push(at);
        let l = label(clock(t), 11.5 * k, 500.0, white(0.7));
        times = times.child(row().pin(Some(at), Some(0.0), None, None).w(wide).child(if t == from { l } else if t == r.to { l.align(Align::End) } else { l.align(Align::Center) }.w(wide)));
    }
    col().w(w).child(bar).child(times)
}

/// "From the start", for a recorded channel: what a remote has instead of pressing along the bar.
pub(crate) fn from_start(s: &State, size: f32, h: f32) -> Option<El> {
    let start = recording(s)?.on.last().filter(|x| x.1 > now())?.0;
    Some(row().key("player-start").h(h).px(12.0).radius(h / 2.0).items_center().fill(white(0.16)).hover_fill(white(0.28)).cursor(Cursor::Pointer).tv()
        .role("button").label(t!("From the start")).on_act(move |s: &mut State| s.go_in_programme(start)).child(label(t!("From the start"), size, 600.0, white(0.95))))
}

/// When, in the last `seconds`, a programme began on the channel that's playing: seconds ago.
pub(crate) fn changes(s: &State, seconds: f64) -> Vec<f64> {
    let Some(card) = s.playing_channel() else { return vec![] };
    let now = now();
    card.on.iter().map(|x| (now - x.0) as f64 / 1000.0).filter(|ago| *ago > 0.0 && *ago < seconds).collect()
}

/// The last minutes may not be in a recording yet.
const RECORDED_AFTER: i64 = 3 * MIN;

impl State {
    /// To when the channel's programme was at `at`: in what's held of it, or in its recording.
    pub(super) fn go_in_programme(&mut self, at: i64) {
        let behind = (now() - at) as f64 / 1000.0;
        let span = self.play.as_ref().and_then(|p| p.live_span(self.clock));
        if behind < 3.0 { return self.go_live(); }
        if let Some((from, edge)) = span.filter(|(from, edge)| edge - behind >= *from || now() - at < RECORDED_AFTER) { return self.seek_to((edge - behind).max(from)); }
        let Some((title, channel, start, end, key)) = recording(self).map(|r| {
            let x = r.on.iter().find(|x| x.0 <= at && x.1 > at);
            // Where the guide says nothing: from the half hour, for two.
            let from = at.div_euclid(30 * MIN) * 30 * MIN;
            let (title, start, end) = x.map_or_else(|| (r.card.name.clone(), from, from + 2 * HOUR), |x| (x.2.clone(), x.0, x.1));
            (title, r.card.name.clone(), start, end, r.key.to_string())
        }) else { return };
        let back = self.live.offer.clone();
        self.play_past(&title, &channel, &key, start, end, at - start);
        self.live.return_to = back;
    }

    /// From a recording to the channel it was gone to from.
    pub(crate) fn back_to_live(&mut self) {
        if let Some(offer) = self.live.return_to.take() { self.watch_offer(&offer); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cards_score_is_the_innings_a_side_is_in() {
        assert_eq!([brief("217 & 143/5"), brief("339 & 295/9d"), brief("81/3"), brief("104"), brief("")], ["143/5", "295/9d", "81/3", "104", ""]);
    }

    /// New answers don't move a card a remote may be on, nor say the last one watched twice.
    #[test]
    fn on_nows_cards_stay_where_they_are() {
        let game = |id: &str, title: &str| Choice { title: title.into(), go: Some(Go::Game(id.into())), ..Default::default() };
        let channel = |key: &str, note| Choice { title: key.into(), note, go: Some(Go::Channel(key.into())), ..Default::default() };
        let back = Choice { title: "sbs".into(), note: LAST, go: Some(Go::Back(Offer::default())), ..Default::default() };
        let out = settle(vec![game("a", "1"), game("b", "1"), back], vec![game("c", "2"), game("b", "2"), channel("sbs", LAST), channel("abc", "")]);
        assert_eq!(out.iter().map(|x| x.title.as_str()).collect::<Vec<_>>(), ["1", "2", "sbs", "2", "abc"]);
        assert!(matches!(&out[2].go, Some(Go::Channel(_))));
    }

    #[test]
    fn an_unchanged_live_channel_copies_its_key_only_when_due() {
        let mut copies = 0;
        for _ in 0..60 {
            assert!(watching_key(Some("live|one"), "live|one", 100.0, 10.0, |k| { copies += 1; k.to_owned() }).is_none());
        }
        assert_eq!(copies, 0, "an unchanged channel was copied every poll");
        assert_eq!(watching_key(Some("live|two"), "live|one", 100.0, 10.0, |k| { copies += 1; k.to_owned() }).as_deref(), Some("live|two"));
        assert_eq!(watching_key(Some("live|one"), "live|one", 10.0, 10.0, |k| { copies += 1; k.to_owned() }).as_deref(), Some("live|one"));
        assert!(watching_key(None, "live|one", 10.0, 10.0, |k| { copies += 1; k.to_owned() }).is_none());
        assert_eq!(copies, 2, "a new channel or a stale one is copied once");
    }

    /// Runs `poll_watching` on a State: the key is copied only on a new channel or a deadline.
    #[test]
    fn poll_watching_copies_the_live_key_only_when_due() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (960.0, 540.0), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.account = Some(crate::Account { account: "standalone".into(), ..Default::default() });
        s.account_at = 0.0;
        s.server_due = f64::MAX;
        s.asked.at = f64::MAX;
        s.live.now_at = f64::MAX;
        s.play(crate::Playing { media_key: "live|p|1".into(), title: "A game".into(), ..Default::default() }, vec![]);
        if let Some(p) = &mut s.play { p.was_shown = false; }
        s.live.watching_for = "p|1".into();
        s.live.watching_at = f64::MAX;
        s.clock = 100.0;
        crate::copy_watch::reset();
        for _ in 0..30 { s.poll_watching(); }
        assert_eq!(crate::copy_watch::live_key(), 0, "an unchanged channel was copied every poll");

        s.live.watching_at = 0.0;
        s.poll_watching();
        assert_eq!(crate::copy_watch::live_key(), 1, "a stale channel was copied once");
        s.clock = 101.0;
        s.live.watching_for = "p|1".into();
        s.live.watching_at = f64::MAX;
        s.poll_watching();
        assert_eq!(crate::copy_watch::live_key(), 1, "the refreshed channel wasn't copied again");

        s.play.as_mut().unwrap().item.media_key = "live|p|2".into();
        s.poll_watching();
        assert_eq!(crate::copy_watch::live_key(), 2, "a new channel was copied once");
    }

    /// What's next is the programme after the one that's on, or the first to come in a gap.
    #[test]
    fn what_is_on_and_whats_next() {
        let on: Vec<Prog> = vec![(0, 30 * MIN, "News".into()), (30 * MIN, 60 * MIN, "Film".into()), (90 * MIN, 120 * MIN, "Late".into())];
        let titles = |now: i64| { let (a, b) = around(&on, now * MIN); (a.map(|x| x.2.as_str()), b.map(|x| x.2.as_str())) };
        assert_eq!(titles(10), (Some("News"), Some("Film")));
        assert_eq!(titles(45), (Some("Film"), Some("Late")));
        assert_eq!(titles(70), (None, Some("Late")));
        assert_eq!(titles(100), (Some("Late"), None));
        assert_eq!(around(&[], 0), (None, None));
    }

    /// The player's programme strip offers Record for the programme on now on the playing channel.
    #[test]
    fn the_player_records_the_programme_on_now() {
        let size = if on_tv() { (960.0, 540.0) } else if phone_layout() { (412.0, 900.0) } else { (1400.0, 900.0) };
        let app = rune::App::new(rune::AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.rec.made_up = true;
        s.dest = crate::Dest::Live;
        let t = now();
        s.live.now = t;
        s.live.refresh = f64::MAX;
        s.live.sport_at = f64::MAX;
        s.live.tv_at = f64::MAX;
        s.live.browse_at = f64::MAX;
        s.live.now_at = f64::MAX;
        s.asked.at = f64::MAX;
        s.server_due = f64::MAX;
        s.play(crate::Playing { media_key: "live|p|1".into(), title: "News".into(), ..Default::default() }, vec![]);
        s.live.watching = Some(Card { key: "one".into(), name: "One".into(), keys: vec!["p|1".into()], on: vec![(t - 10 * MIN, t + 50 * MIN, "News".into())], ..Default::default() });
        s.live.watching_for = "p|1".into();
        s.live.watching_at = f64::MAX;
        let mut rt = rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0));
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("rec-player").is_some(), "the player strip has Record for the programme on now");
        rt.update(|_, tx| tx.focus("rec-player", true));
        for _ in 0..4 { rt.frame(1.0 / 60.0); }
        rt.key(rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() });
        rt.key_up(rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() });
        for _ in 0..6 { rt.frame(1.0 / 60.0); }
        assert!(rt.state.rec.rules.contains(&format!("programme|p|1|{}", t - 10 * MIN)), "the playing programme was recorded: {:?}", rt.state.rec.rules);
    }

    /// A finished live broadcast stays a marker in `Play.error` but reads in the chosen language on screen.
    #[test]
    fn a_finished_live_broadcast_reads_in_the_chosen_language() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        struct RestoreEnglish;
        impl Drop for RestoreEnglish { fn drop(&mut self) { crate::i18n::install(crate::i18n::LanguagePref::En); } }
        let _restore = RestoreEnglish;
        crate::i18n::install(crate::i18n::LanguagePref::De);
        let app = rune::App::new(rune::AppSpec::without_init("t", (960.0, 540.0), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.play(crate::Playing { media_key: "live|p|1".into(), title: "News".into(), ..Default::default() }, vec![]);
        s.play.as_mut().unwrap().error = Some(crate::BROADCAST_ENDED.into());
        assert_eq!(last_words(&s), "Die Live-Übertragung ist zu Ende.");
        assert_ne!(last_words(&s), crate::BROADCAST_ENDED);
    }

    /// Translated Android player errors carry markers, so a French phone says why its live stream failed.
    #[test]
    fn translated_live_errors_keep_their_reason() {
        struct French;
        impl French { fn new() -> Self { crate::i18n::install(crate::i18n::LanguagePref::Fr); Self } }
        impl Drop for French { fn drop(&mut self) { crate::i18n::install(crate::i18n::LanguagePref::En); } }
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        let _french = French::new();
        let app = rune::App::new(rune::AppSpec::without_init("t", (960.0, 540.0), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.play(crate::Playing { media_key: "live|p|1".into(), title: "A game".into(), ..Default::default() }, vec![]);
        s.live.given_up.push(GivenUp { way: String::new(), key: "p|1".into(), dead: false });
        for (why, expected) in [
            ("NET: Impossible de joindre le flux", "Impossible de joindre ce flux."),
            ("TIMEOUT: Délai d’attente du flux dépassé", "Impossible de joindre ce flux."),
            ("DEVICE: Aucun décodeur pour ce flux sur cet appareil", "Cet appareil ne peut pas lire ce flux."),
        ] {
            s.play.as_mut().unwrap().error = Some(crate::cannot_play(why));
            assert_eq!(last_words(&s), expected, "{why}");
        }
    }

}
