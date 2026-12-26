//! What Live TV puts in the player: the score of the game, or the programme and how far through it is; a title that
//! goes with the schedule; and On now, the other games and channels to go to without leaving.
use super::whatson::mark;
use super::*;

/// How old a playing channel's programmes get before they're asked for again.
const PROGRAMMES: f64 = 1800.0;

/// How many of the things watched are remembered.
const BEEN: usize = 6;

/// Where a row of On now goes. `Back`: to what was watched before this.
#[derive(Clone)]
pub(super) enum Go { Game(String), Channel(String), Back(Offer) }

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
        let Some(key) = self.live_key().map(str::to_string) else { return };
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
        if self.live.watching_for == key && clock < self.live.watching_at { return; }
        if self.live.watching_for != key { self.live.watching = None; }
        // Here before it's wanted, so On now opens with everything in it.
        self.load_now();
        self.live.watching_for = key.clone();
        self.live.watching_at = clock + PROGRAMMES;
        net::get(&self.handle, &format!("/api/live/channel?stream={}", crate::enc(&key)), move |s, r: Result<Detail, String>, tx| {
            // An event's own stream is of no channel.
            if s.live.watching_for != key { return; }
            if let Ok(d) = r { s.live.watching = Some(d.card); }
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
            s.live.now_at = s.clock + 30.0;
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

    /// The game `delta` along from the one that's playing.
    pub(super) fn game_beside(&self, delta: isize) -> Option<String> {
        let on = self.playing_game()?.id.as_str();
        let games = self.live_games();
        let to = match games.iter().position(|e| e.id == on) {
            Some(at) => (at as isize + delta).rem_euclid(games.len() as isize) as usize,
            // Over, or not live by the schedule yet: into the list at its near end.
            None => if delta < 0 { games.len().checked_sub(1)? } else { 0 },
        };
        games.get(to).map(|e| e.id.clone()).filter(|id| id != on)
    }

    /// Whether channel up and down have anywhere to go: along the channels, or from game to game.
    pub(crate) fn can_zap(&self) -> bool { self.in_channels() || self.game_beside(1).is_some() }

    /// Channel up or down by an arrow key, which goes along channels only: leaving a game takes a button that says so.
    pub(crate) fn arrow_channel(&mut self, delta: isize) { if self.in_channels() { self.channel(delta); } }

    /// Whether what's playing is one of a list of channels.
    fn in_channels(&self) -> bool {
        let g = &self.live;
        g.zap.len() > 1 && g.zap.contains(&g.zap_at) || g.rows.len() > 1 && self.live_key().is_some_and(|key| g.rows.iter().any(|&i| g.data.channels[i].key == key))
    }

    /// Starts something else from the player: the sound, the picture's fit and what Back goes to stay.
    pub(super) fn switching(&mut self, start: impl FnOnce(&mut State)) {
        let was = self.play.as_ref().map(|p| (p.volume, p.muted, p.fill));
        let from = self.live.played_from.clone();
        start(self);
        let Some((volume, muted, fill)) = was else { return };
        self.live.played_from = from;
        if let Some(p) = &mut self.play {
            (p.volume, p.muted, p.fill) = (volume, muted, fill);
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

    /// What else is on, over the picture. `from`: the button, for the remote to go back to.
    pub(crate) fn open_on_now(&mut self, from: &str, tx: &mut Tx) {
        let clock = self.clock;
        let Some(p) = &mut self.play else { return };
        p.close_panels();
        p.streams_open = true;
        p.tv_controls_hidden = false;
        p.shown_until = clock + 3.0;
        self.live.now = now();
        self.load_now();
        let rows = self.on_now();
        self.open_list(Sheet::on_now(rows), tx);
        if let Some(came) = self.live.came.last_mut() { came.0 = from.to_string(); }
    }

    /// The open On now list again, as its answers come.
    pub(super) fn refresh_on_now(&mut self) {
        if !self.live.sheet.as_ref().is_some_and(Sheet::is_on_now) { return; }
        let rows = self.on_now();
        if let Some(sheet) = &mut self.live.sheet { sheet.rows = rows; }
    }

    /// Games being played that the account has, and what's on the channels the viewer saved (their country's main ones
    /// until there are any); first the kind that's playing.
    fn on_now(&self) -> Vec<Choice> {
        let g = &self.live;
        let (key, game) = (self.live_key(), self.playing_game().map(|e| e.id.as_str()));
        let note = |on: bool| if on { "Playing" } else { "" };
        let games: Vec<Choice> = self.live_games().into_iter().take(30).map(|e| {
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
        let channels: Vec<Choice> = cards.into_iter().map(|card| {
            let on = around(&card.on, g.now).0;
            Choice {
                title: on.map_or_else(|| card.name.clone(), |x| x.2.clone()), sub: on.map(|x| format!("{}, {} left", card.name, length(x.1 - g.now))).unwrap_or_default(),
                note: note(game.is_none() && key.is_some_and(|k| card.keys.iter().any(|x| x == k))), go: Some(Go::Channel(card.key.clone())), ..Default::default()
            }
        }).collect();
        let on = g.offer.as_ref().map(|o| o.title.as_str());
        let back = g.been.iter().rev().find(|o| Some(o.title.as_str()) != on).map(|o| Choice { title: o.title.clone(), sub: "Watched before this".into(), go: Some(Go::Back(o.clone())), ..Default::default() });
        let (first, then) = if game.is_some() { (games, channels) } else { (channels, games) };
        back.into_iter().chain(first).chain(then).collect()
    }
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
    let game = |x: &Choice| matches!(x.go, Some(Go::Game(_)));
    let (mut games, mut channels): (Vec<usize>, Vec<usize>) = (0..sheet.rows.len()).filter(|&i| !matches!(sheet.rows[i].go, Some(Go::Back(_)))).partition(|&i| game(&sheet.rows[i]));
    let games_first = sheet.rows.iter().find(|x| !matches!(x.go, Some(Go::Back(_)))).is_none_or(game);
    // What was watched before leads the first line.
    if matches!(sheet.rows.first().and_then(|x| x.go.as_ref()), Some(Go::Back(_))) { if games_first { games.insert(0, 0) } else { channels.insert(0, 0) } }
    let line = |name: &str, key: &str, list: &[usize]| (!list.is_empty()).then(|| {
        let at = |i: Option<&usize>| format!("sheet-row-{}", i.copied().unwrap_or(0));
        let cards = row().key(key.to_string()).w(w).scroll_x().scroll_x_wheel(true).scroll_mouse_drag(true).scroll_margin(inset).gap(10.0 * k).px(inset).py(ring)
            .children(list.iter().map(|&i| on_now_card(s, &sheet.rows[i], i, k)));
        col().w(w).gap(8.0 * k - ring.min(8.0 * k)).child(label(name.to_string(), 14.0 * k, 700.0, Color::WHITE).pl(inset)).child(ends(cards, at(list.first()), at(list.last())))
    });
    let games = line("Games on now", "on-now-games", &games);
    let channels = line(if s.live.now_feed.as_ref().map_or(s.live.tv.mine, |x| x.saved) { "Your channels" } else { "On TV" }, "on-now-channels", &channels);
    let (first, then) = if games_first { (games, channels) } else { (channels, games) };
    let mut body = col().key("on-now").pin(Some(0.0), None, Some(0.0), Some(0.0)).pt(70.0 * k).pb(if tv { 27.0 } else { 22.0 }).gap(14.0 * k).gradient(black(0.0), black(0.88)).children(first).children(then);
    // Before the first answer, or with nothing else on.
    if sheet.rows.is_empty() { body = body.child(label(if s.live.now_pending { "Loading…" } else { "Nothing else is on." }, 15.0 * k, 500.0, white(0.85)).pl(inset).pb(10.0)); }
    el().key("on-now-shade").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).on_press(|s: &mut State, tx: &mut Tx| s.close_streams(tx))
        .child(body.role("dialog").label("On now").on_press(|_: &mut State| {}).modal_tx(true, |s: &mut State, tx: &mut Tx| s.close_streams(tx)).tv_scope())
}

/// One thing on now: a game's two sides and how it stands, or a channel's logo, its programme and how far through it is.
fn on_now_card(s: &State, x: &Choice, i: usize, k: f32) -> El {
    let playing = x.note == "Playing";
    let logo = |logo: &Option<String>, name: &str| el().w(56.0 * k).h(38.0 * k).center().child(mark(s, logo, name, 56.0 * k, 38.0 * k, 11.0 * k));
    let mut done = None;
    let face = match &x.go {
        Some(Go::Game(id)) => match s.live.event(id) {
            Some(Event { sides, .. }) if sides.len() == 2 => row().gap(5.0 * k).children(sides.iter().map(|side| crest(s, side, 32.0 * k, 32.0 * k))),
            e => logo(&e.and_then(|e| s.live.sport_info(&e.sport)).and_then(|i| i.logo.clone()), &x.title),
        },
        Some(Go::Channel(key)) => {
            let card = s.live.card(key);
            done = card.and_then(|x| around(&x.on, s.live.now).0).map(|p| done_bar(s.live.now, p));
            logo(&card.and_then(|x| x.logo.clone()), card.map_or("", |x| x.name.as_str()))
        }
        _ => el().size(38.0 * k, 38.0 * k).radius(19.0 * k).center().fill(white(0.14)).child(icon(&icons::BACK, 17.0 * k).color(Color::WHITE)),
    };
    let live = matches!(x.go, Some(Go::Game(_)));
    let mut state = row().w_full().gap(6.0 * k).items_center();
    if playing { state = state.child(label("Playing", 11.5 * k, 700.0, c(GREEN))); } else if live { state = state.child(dot(0xFF5A62, 7.0 * k)); }
    let mut words = col().grow(1.0).shrink().gap(4.0 * k).child(label(x.title.clone(), 14.0 * k, 700.0, c(INK)).truncate()).child(state.child(label(x.sub.clone(), 12.0 * k, 500.0, white(0.8)).truncate().shrink()));
    if let Some(done) = done { words = words.child(bar(done, 3.0)); }
    row().key(format!("sheet-row-{i}")).w(280.0 * k).h(70.0 * k).px(12.0 * k).gap(12.0 * k).radius(12.0 * k).items_center().cursor(Cursor::Pointer)
        .fill(c(0x1D1D1D).alpha(0.92)).hover_fill(c(0x303030)).press_fill(c(0x3A3A3A)).border(1.5, if playing { c(GREEN).alpha(0.7) } else { white(0.1) })
        .child(face).child(words).stop().focus_fill(c(0x424242))
        .on_press(move |s: &mut State, tx: &mut Tx| s.pick_stream(i, tx))
}

/// The two lines at the top of the player: the channel, then what's on it now, which changes while it plays.
pub(crate) fn player_title(s: &State, p: &crate::Play) -> (Option<String>, String) {
    let item = (p.item.subtitle.clone(), p.item.title.clone());
    if s.live_key().is_none() || s.playing_game().is_some() { return item; }
    let Some(card) = s.playing_channel() else { return item };
    match around(&card.on, now()).0 { Some(x) => (Some(card.name.clone()), x.2.clone()), None => item }
}

/// While a live stream opens, under the ring: whose it is, and that others didn't open. `ring`: how wide that is.
pub(crate) fn opening(s: &State, p: &crate::Play, ring: f32, k: f32) -> Option<El> {
    let key = s.live_key()?;
    let logo = s.playing_channel().and_then(|x| x.logo.clone())
        .or_else(|| s.playing_game()?.ways.iter().find(|w| w.keys.iter().any(|x| x == key) || w.stations.iter().any(|x| x.1 == key))?.logo.clone())
        .or_else(|| s.live.now_feed.iter().flat_map(|x| &x.cards).chain(&s.live.tv.cards).find(|x| x.keys.iter().any(|x| x == key))?.logo.clone());
    let name = p.item.subtitle.clone().unwrap_or_else(|| p.item.title.clone());
    let again = (s.live.tried > 0).then(|| label("That stream didn’t open. Trying another…", 13.0 * k, 400.0, white(0.7)));
    let words = col().items_center().gap(8.0 * k).children(logo.is_some().then(|| mark(s, &logo, &name, 96.0 * k, 44.0 * k, 14.0 * k)))
        .child(label(name, 15.0 * k, 600.0, white(0.9)).truncate().max_w(420.0)).children(again);
    // As far under the middle as the ring reaches, whatever the words' height: they hang from there.
    Some(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).inert().child(col().w_full().h_full().child(el().w_full().h_frac(0.5)).child(col().w_full().pt(ring / 2.0 + 18.0).items_center().child(words))))
}

/// Beside Retry when a live stream won't play: its other streams, and what else is on.
pub(crate) fn ways_out(s: &State) -> Vec<El> {
    if s.live_key().is_none() { return vec![]; }
    let button = |key: &str, name: &str| el().key(key.to_string()).h(40.0).px(20.0).radius(20.0).center().fill(white(0.15)).hover_fill(white(0.25)).cursor(Cursor::Pointer).tv().child(label(name.to_string(), 14.0, 600.0, Color::WHITE));
    let mut out = Vec::new();
    if s.can_choose_stream() { out.push(button("error-streams", "Other streams").on_press(|s: &mut State, tx: &mut Tx| s.open_player_streams("error-streams", tx))); }
    out.push(button("error-on-now", "On now").on_press(|s: &mut State, tx: &mut Tx| s.open_on_now("error-on-now", tx)));
    out
}

/// Over the player's buttons, where a film has its seek bar: a game's score, or how far through the programme is and
/// what's next. `k`: how large, 1 on a desktop.
pub(crate) fn player_strip(s: &State, w: f32, k: f32) -> Option<El> {
    if let Some(e) = s.playing_game() { return score_strip(s, e, w, k); }
    let card = s.playing_channel()?;
    let (on, next) = around(&card.on, now());
    let x = on?;
    let time = |t: i64| label(clock(t), 12.5 * k, 500.0, white(0.75));
    let mut out = col().key("player-programme").w(w).gap(6.0 * k)
        .child(row().w_full().gap(12.0 * k).items_center().child(time(x.0)).child(el().grow(1.0).child(bar(done_bar(now(), x), 4.0))).child(time(x.1)));
    if let Some(n) = next { out = out.child(label(format!("Next: {}, {}", n.2, clock(n.0)), 13.0 * k, 400.0, white(0.75)).truncate()); }
    Some(out)
}

fn score_strip(s: &State, e: &Event, w: f32, k: f32) -> Option<El> {
    let stage = e.detail.clone().or_else(|| e.session.clone()).filter(|d| !d.is_empty());
    let mut out = col().key("player-score").w(w).gap(5.0 * k);
    if e.sides.len() == 2 {
        out = out.child(row().w_full().gap(22.0 * k).items_center().children(e.sides.iter().map(|side| {
            row().gap(8.0 * k).items_center().shrink().child(crest(s, side, 28.0 * k, 28.0 * k)).child(label(side.short.clone(), 14.0 * k, 600.0, white(0.85)).truncate())
                .children(side.score.clone().filter(|x| !x.is_empty()).map(|x| label(x, 20.0 * k, 700.0, Color::WHITE)))
        })));
    } else if stage.is_none() { return None; }
    if let Some(stage) = stage { out = out.child(label(stage, 13.0 * k, 500.0, white(0.75)).truncate()); }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
