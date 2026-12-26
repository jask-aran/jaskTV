//! What Live TV puts in the player: the score of the game, or the programme and how far through it is; a title that
//! goes with the schedule; and On now, the other games and channels to go to without leaving.
use super::*;

/// How old a playing channel's programmes get before they're asked for again.
const PROGRAMMES: f64 = 1800.0;

/// Where a row of On now goes.
#[derive(Clone)]
pub(super) enum Go { Game(String), Channel(String) }

/// What's on at `now`, and what's after it.
fn around(on: &[Prog], now: i64) -> (Option<&Prog>, Option<&Prog>) {
    let at = on.iter().find(|x| x.0 <= now && x.1 > now);
    let from = at.map_or(now, |x| x.1 - MIN);
    (at, on.iter().find(|x| x.0 >= from && x.0 > now))
}

impl State {
    /// The game that's playing, when that's what it was started as.
    fn playing_game(&self) -> Option<&Event> {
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
            if self.live.offer.as_ref().is_some_and(|o| o.game.is_some()) && !self.live.sport_pending && clock >= self.live.sport_at { self.load_sport(); }
        }
        if self.live.watching_for == key && clock < self.live.watching_at { return; }
        if self.live.watching_for != key { self.live.watching = None; }
        self.live.watching_for = key.clone();
        self.live.watching_at = clock + PROGRAMMES;
        net::get(&self.handle, &format!("/api/live/channel?stream={}", crate::enc(&key)), move |s, r: Result<Detail, String>, tx| {
            // An event's own stream is of no channel.
            if s.live.watching_for != key { return; }
            if let Ok(d) = r { s.live.watching = Some(d.card); }
            tx.instant();
        });
    }

    /// Whether channel up and down have anywhere to go.
    pub(crate) fn can_zap(&self) -> bool {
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
        }
    }

    /// The player's list of what else is on. `from`: the button, for the remote to go back to.
    pub(crate) fn open_on_now(&mut self, from: &str, tx: &mut Tx) {
        let clock = self.clock;
        let Some(p) = &mut self.play else { return };
        p.close_panels();
        p.streams_open = true;
        p.tv_controls_hidden = false;
        p.shown_until = clock + 3.0;
        self.live.now = now();
        // Whichever tab it was started from, the other's may not have been read yet, or not for hours.
        if !self.live.tv_pending && clock >= self.live.tv_at { self.load_tv(); }
        if !self.live.sport_pending && clock >= self.live.sport_at { self.load_sport(); }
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

    /// Games being played that the account has, and what's on the viewer's channels; first the kind that's playing.
    fn on_now(&self) -> Vec<Choice> {
        let g = &self.live;
        let (key, game) = (self.live_key(), self.playing_game().map(|e| e.id.as_str()));
        let note = |on: bool| if on { "Playing" } else { "" };
        let mut games: Vec<&Event> = g.sport.events.iter().filter(|e| e.live && e.best().is_some()).collect();
        games.sort_by_key(|e| (!g.mine(e), e.start));
        let games: Vec<Choice> = games.into_iter().take(30).map(|e| {
            let info = g.sport_info(&e.sport);
            let stage = [e.score(), e.detail.clone().or_else(|| e.session.clone())].into_iter().flatten().collect::<Vec<_>>().join(", ");
            Choice {
                title: e.title.clone(), sub: if stage.is_empty() { info.map(|i| i.label.clone()).unwrap_or_default() } else { stage }, note: note(game == Some(e.id.as_str())),
                logo: info.and_then(|i| i.logo.clone()), go: Some(Go::Game(e.id.clone())), ..Default::default()
            }
        }).collect();
        let mut told = std::collections::HashSet::new();
        let channels: Vec<Choice> = g.tv.lead.iter().chain(&g.tv.main).filter(|&&i| told.insert(i)).filter_map(|&i| g.tv.cards.get(i)).take(40).map(|card| {
            let on = around(&card.on, g.now).0;
            Choice {
                title: on.map_or_else(|| card.name.clone(), |x| x.2.clone()), sub: on.map(|x| format!("{}, {} left", card.name, length(x.1 - g.now))).unwrap_or_default(),
                note: note(game.is_none() && key.is_some_and(|k| card.keys.iter().any(|x| x == k))), logo: card.logo.clone(), go: Some(Go::Channel(card.key.clone())), ..Default::default()
            }
        }).collect();
        if game.is_some() { games.into_iter().chain(channels).collect() } else { channels.into_iter().chain(games).collect() }
    }
}

/// The two lines at the top of the player: the channel, then what's on it now, which changes while it plays.
pub(crate) fn player_title(s: &State, p: &crate::Play) -> (Option<String>, String) {
    let item = (p.item.subtitle.clone(), p.item.title.clone());
    if s.live_key().is_none() || s.playing_game().is_some() { return item; }
    let Some(card) = s.playing_channel() else { return item };
    match around(&card.on, now()).0 { Some(x) => (Some(card.name.clone()), x.2.clone()), None => item }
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
