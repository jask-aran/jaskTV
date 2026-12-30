//! A game's or channel's streams to choose from, over the page or the player: how sharp each is, whose it is, and what
//! it was the last time it played here. Opened with "All 12 streams", by holding a way to watch (OK, a finger or a right
//! click), and by the player's Streams button. The menu a held programme opens is here too.
use super::*;
use crate::{t, tf};
use crate::{TvContextAction, TvFocusContext};
use std::rc::Rc;

/// What there is to choose from: a game's ways to watch, or one channel. Each has a name and its streams, best first.
#[derive(Clone, Default)]
pub struct Offer {
    pub title: String,
    pub ways: Vec<(String, Vec<String>)>,
    /// The game, whose other ways the player offers too.
    pub game: Option<String>,
    /// How core finds the channel ("key=GB:bbc one"), which has more streams than a card carries.
    pub channel: Option<String>,
}

/// How many of a game's or channel's streams are tried by themselves, the first one with them.
const MOST_TRIED: usize = 15;

/// One row of the list.
#[derive(Clone, Default)]
pub(super) struct Choice {
    /// "4K", or empty when nothing says.
    pub sharp: String,
    pub title: String,
    pub sub: String,
    pub note: &'static str,
    pub keys: Vec<String>,
    /// What the player says it's on.
    pub on: String,
    /// On now: where it goes.
    pub go: Option<player::Go>,
}

/// `over`: it's the player's, and goes when the player does.
pub(super) struct Sheet { offer: Offer, pub rows: Vec<Choice>, over: bool }

impl Sheet {
    /// The player's list of what else is on.
    pub(super) fn on_now(rows: Vec<Choice>) -> Sheet { Sheet { offer: Offer { title: t!("On now").into(), ..Default::default() }, rows, over: true } }
    pub(super) fn is_on_now(&self) -> bool { self.over && self.offer.ways.is_empty() }
    /// The player went on from one stream to another by itself while this was open.
    pub(super) fn moved(&mut self, from: &str, to: &str) {
        for r in self.rows.iter_mut().filter(|r| r.go.is_none() && r.keys.len() == 1) {
            if r.keys[0] == from { r.note = FAILED; } else if r.keys[0] == to { r.note = player::PLAYING; }
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Known { streams: Vec<Stream> }

/// How sharp a stream is: as it last played here, else what its name says.
pub(super) fn sharp(x: &Stream) -> String {
    x.seen.as_ref().map(|s| s.badge.clone()).filter(|b| !b.is_empty()).or_else(|| super::super::quality(x.quality).map(str::to_string)).unwrap_or_default()
}

/// Whose stream it is, then what else is known of it: "Australia, Foxtel, 8 Mb/s".
pub(super) fn about_stream(x: &Stream) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    out.extend(x.version.clone().or(Some(country(&x.region).to_string())).filter(|r| !r.is_empty()));
    out.extend(x.service.clone());
    if let Some(s) = &x.seen {
        if s.kbps >= 100 { out.push(tf!("live.megabits", "rate" => format!("{:.1}", s.kbps as f32 / 1000.0))); }
        // Its name promised more than it was.
        if let Some(q) = super::super::quality(x.quality).filter(|q| matches!(*q, "4K" | "8K") && !s.badge.is_empty() && !s.badge.starts_with(*q)) { out.push(tf!("live.namedQuality", "quality" => q)); }
    }
    out
}

pub(super) const FAILED: &str = "Didn’t open last time";
pub(super) fn trouble(x: &Stream) -> &'static str { if x.seen.as_ref().is_some_and(|s| !s.ok) { FAILED } else { "" } }
/// A stream's state as people read it. The stored note stays a stable key so comparisons and tests don't follow the locale.
pub(super) fn note_text(note: &str) -> String {
    if note.is_empty() { String::new() }
    else if note == player::PLAYING { t!("Playing").into() }
    else if note == player::LAST { t!("Last watched").into() }
    else if note == FAILED { t!("Didn’t open last time").into() }
    else { note.into() }
}

/// The other streams of the channel that `key` is one of, those that had trouble last time last. Only its own country's: a
/// channel of the same name elsewhere has something else on.
pub(super) fn same_channel(all: &[Stream], key: &str) -> Vec<String> {
    let Some(on) = all.iter().find(|x| x.key == key) else { return vec![] };
    let mut left: Vec<&Stream> = all.iter().filter(|x| x.key != key && x.region == on.region).collect();
    left.sort_by_key(|x| !trouble(x).is_empty());
    left.into_iter().map(|x| x.key.clone()).collect()
}

impl Offer {
    /// One channel, by its own key.
    pub(super) fn channel(key: &str, name: &str, keys: &[String]) -> Offer {
        Offer { title: name.to_string(), ways: vec![(name.to_string(), keys.to_vec())], game: None, channel: Some(format!("key={}", crate::enc(key))) }
    }

    /// The channel one of the guide's streams is of.
    pub(super) fn stream(key: &str, name: &str) -> Offer {
        Offer { title: name.to_string(), ways: vec![(name.to_string(), vec![key.to_string()])], game: None, channel: Some(format!("stream={}", crate::enc(key))) }
    }

    /// The same, from outside live TV. Without a stream named only the title is known.
    pub(crate) fn of_stream(key: &str, name: &str) -> Offer { Offer::stream(key, name) }

    pub(super) fn count(&self) -> usize { self.ways.iter().map(|w| w.1.len()).sum() }
    /// Whether there may be anything to choose between.
    pub(crate) fn many(&self) -> bool { self.channel.is_some() || self.count() > 1 }

    fn path(&self) -> String {
        match &self.channel {
            Some(c) => format!("/api/live/channel?{c}"),
            None => {
                let keys: Vec<&str> = self.ways.iter().flat_map(|w| &w.1).map(String::as_str).take(120).collect();
                format!("/api/live/streams?k={}", crate::enc(&keys.join(",")))
            }
        }
    }

    /// The list, with what is known of its streams so far. `playing`: the stream the player has.
    fn rows(&self, known: &[Stream], playing: Option<&str>) -> Vec<Choice> {
        let mut out = Vec::new();
        if let Some((name, keys)) = self.ways.first().filter(|w| w.1.len() > 1) {
            out.push(Choice { title: t!("Best stream that works").into(), sub: name.clone(), keys: keys.clone(), on: name.clone(), ..Default::default() });
        }
        let row = |way: &str, key: &str, x: Option<&Stream>, n: usize| {
            let mut words = x.map(about_stream).unwrap_or_default();
            // A channel's own streams are told apart by where they're from; a game's by the channel, or by what the
            // provider named the stream for it.
            let named = x.and_then(|x| x.name.clone()).filter(|n| !n.is_empty());
            let title = if self.channel.is_none() { named.unwrap_or_else(|| way.to_string()) } else if words.is_empty() { tf!("live.streamNumber", "n" => n) } else { words.remove(0) };
            let note = if playing == Some(key) { player::PLAYING } else { x.map_or("", trouble) };
            Choice { sharp: x.map(sharp).unwrap_or_default(), title, sub: words.join(", "), note, keys: vec![key.to_string()], on: way.to_string(), go: None }
        };
        if self.channel.is_some() && !known.is_empty() {
            let name = self.ways.first().map_or("", |w| w.0.as_str());
            out.extend(known.iter().enumerate().map(|(n, x)| row(name, &x.key, Some(x), n + 1)));
            return out;
        }
        let mut told = std::collections::HashSet::new();
        for (name, keys) in &self.ways {
            for (n, key) in keys.iter().enumerate() {
                if told.insert(key.as_str()) { out.push(row(name, key, known.iter().find(|x| x.key == *key), n + 1)); }
            }
        }
        out
    }
}

impl State {
    /// The stream the player has.
    pub(super) fn live_key(&self) -> Option<&str> { self.play.as_ref().and_then(|p| p.item.media_key.strip_prefix("live|")) }

    /// [`State::choose_stream`], with the remote going back to `from` afterwards.
    pub(crate) fn choose_stream_from(&mut self, offer: Offer, from: Option<String>, tx: &mut Tx) {
        self.choose_stream(offer, tx);
        if let (Some(came), Some(from)) = (self.live.came.last_mut(), from) { came.0 = from; }
    }

    /// Lists an offer's streams over the page or the player: their names at once, and what is known of them as it comes.
    pub(crate) fn choose_stream(&mut self, offer: Offer, tx: &mut Tx) {
        let (path, title) = (offer.path(), offer.title.clone());
        let asked = path.clone();
        let rows = offer.rows(&[], self.live_key());
        let over = self.play.is_some();
        self.open_list(Sheet { offer, rows, over }, tx);
        net::get(&self.handle, &path, move |s, r: Result<Known, String>, tx| {
            let Ok(known) = r else { return };
            // Closed since, or another list is open.
            let Some(sheet) = s.live.sheet.as_ref().filter(|x| x.offer.title == title && x.offer.path() == asked) else { return };
            let rows = sheet.offer.rows(&known.streams, s.live_key());
            if let Some(sheet) = &mut s.live.sheet { sheet.rows = rows; }
            tx.instant();
        });
    }

    pub(super) fn open_list(&mut self, sheet: Sheet, tx: &mut Tx) { self.open_list_at(sheet, 0, tx); }

    /// `at`: the row a remote starts on.
    pub(super) fn open_list_at(&mut self, sheet: Sheet, at: usize, tx: &mut Tx) {
        self.live.leave(tx);
        self.live.sheet = Some(sheet);
        land(tx, format!("sheet-row-{at}"));
        tx.instant();
    }

    /// Plays an offer's best stream.
    pub(super) fn watch_offer(&mut self, offer: &Offer) {
        let Some((name, keys)) = offer.ways.first() else { return };
        // A stream named for a game may have nothing on it: the game's other ways are next, without asking.
        let others = offer.game.as_ref().and_then(|id| self.live.event(id)).map(|e| sport::others(e, keys)).unwrap_or_default();
        self.watch_keys(&offer.title, name, keys);
        self.live.or_else(others);
        self.live.or_else(later(name, keys));
        self.keep_offer(offer.clone());
    }

    /// What the player's Streams button lists: the whole game, whichever way was pressed.
    pub(super) fn keep_offer(&mut self, offer: Offer) {
        let whole = offer.game.as_ref().and_then(|id| self.live.event(id)).map(sport::offer);
        self.live.offer = Some(whole.unwrap_or(offer));
    }

    /// Whether the player has other streams of this to offer.
    pub(crate) fn can_choose_stream(&self) -> bool { self.live_key().is_some() && self.live.offer.as_ref().is_some_and(Offer::many) }

    /// The player's list of streams. `from`: the button, for the remote to go back to.
    pub(crate) fn open_player_streams(&mut self, from: &str, tx: &mut Tx) {
        let Some(offer) = self.live.offer.clone() else { return };
        let clock = self.clock;
        let Some(p) = &mut self.play else { return };
        p.close_panels();
        p.streams_open = true;
        p.shown_until = clock + 3.0;
        self.choose_stream_from(offer, Some(from.to_string()), tx);
    }

    /// Plays a row of the open list. In the player the sound and the picture's fit stay.
    pub(super) fn pick_stream(&mut self, i: usize, tx: &mut Tx) {
        let Some((offer, row)) = self.live.sheet.as_ref().and_then(|x| Some((x.offer.clone(), x.rows.get(i)?.clone()))) else { return };
        if let Some(to) = &row.go {
            if row.note == player::PLAYING { self.close_streams(tx); } else { self.go(to); }
            return;
        }
        // One picked by hand is the first to be tried, not the only one: the rest of the list is next if it never starts.
        let mut others = self.live.sheet.as_ref().map(|x| after(&x.rows, i)).unwrap_or_default();
        others.extend(later(&row.on, &row.keys));
        let Some(title) = self.play.as_ref().map(|p| p.item.title.clone()) else {
            self.watch_keys(&offer.title, &row.on, &row.keys);
            self.live.or_else(others);
            self.keep_offer(offer);
            return;
        };
        // The one that's on: nothing to change.
        if row.keys.len() == 1 && self.live_key() == row.keys.first().map(String::as_str) && self.play.as_ref().is_some_and(|p| p.error.is_none()) { self.close_streams(tx); return; }
        self.switching(|s| s.watch_keys(&title, &row.on, &row.keys));
        self.live.or_else(others);
        self.live.offer = Some(offer);
    }

    pub(super) fn close_streams(&mut self, tx: &mut Tx) {
        if self.live.sheet.is_none() { return; }
        let clock = self.clock;
        if let Some(p) = &mut self.play { p.close_panels(); p.shown_until = clock + 3.0; }
        self.live_back(tx);
    }

    /// The player's list, once another of its panels or leaving it has closed it.
    pub(crate) fn drop_stray_streams(&mut self) {
        if self.live.sheet.as_ref().is_some_and(|x| x.over) && !self.play.as_ref().is_some_and(|p| p.streams_open) { self.live.sheet = None; self.live.came.pop(); }
    }

    /// Holding OK, or Menu: a way to watch lists its streams, anything else has the app's own menu.
    pub(crate) fn open_held(&mut self, tx: &mut Tx) -> bool {
        let offer = self.tv_focus_ctx.as_ref().and_then(|c| match c.actions.as_slice() { [TvContextAction::LiveStreams(o)] => Some((**o).clone()), _ => None });
        match offer {
            Some(o) => { self.choose_stream(o, tx); true }
            None => self.open_tv_context_menu(),
        }
    }
}

/// What a list has besides row `picked`: what to try when that one never starts, those that opened last time first.
fn after(rows: &[Choice], picked: usize) -> Vec<(String, String)> {
    let Some(tried) = rows.get(picked).map(|r| &r.keys) else { return Vec::new() };
    let mut left: Vec<&Choice> = rows.iter().enumerate().filter(|(n, r)| *n != picked && r.go.is_none() && r.keys.len() == 1 && !tried.contains(&r.keys[0])).map(|(_, r)| r).collect();
    left.sort_by_key(|r| !r.note.is_empty());
    left.iter().map(|r| (r.on.clone(), r.keys[0].clone())).collect()
}

/// The streams of a way past the first few, which come after the other ways'.
fn later(way: &str, keys: &[String]) -> Vec<(String, String)> { keys.iter().skip(FIRST).map(|k| (way.to_string(), k.clone())).collect() }

impl Guide {
    /// Something else is about to be played: what was tried and left of the last thing goes.
    pub(super) fn anew(&mut self) {
        self.spare.clear();
        self.given_up.clear();
    }

    /// More streams to go on to, after those the player already has to try. None twice.
    pub(super) fn or_else(&mut self, others: Vec<(String, String)>) {
        for o in others {
            if self.trying.1 != o.1 && !self.spare.iter().any(|s| s.1 == o.1) && !self.given_up.iter().any(|x| x.key == o.1) { self.spare.push(o); }
        }
        self.spare.truncate(MOST_TRIED.saturating_sub(1 + self.given_up.len()));
    }

    #[cfg_attr(not(engine), allow(dead_code))]
    pub(crate) fn more_to_try(&self) -> bool { !self.spare.is_empty() }
}

/// Holding `e` (OK, a finger) or a right click lists its streams, when it has several. A plain press stays its own.
pub(super) fn holds(e: El, key: &str, offer: Offer) -> El {
    // Under the same key a moment ago may have been another game's way: what was held there goes.
    if !offer.many() { return menu(e, |_| None); }
    let (key, offer) = (key.to_string(), Rc::new(offer));
    menu(e, move |_| Some(TvFocusContext { key: key.clone(), title: offer.title.clone(), subtitle: String::new(), actions: vec![TvContextAction::LiveStreams(offer.clone())] }))
}

/// Holding `e` or a right click opens what `make` says there is to do with it.
pub(super) fn menu(e: El, make: impl Fn(&State) -> Option<TvFocusContext> + 'static) -> El {
    let make = Rc::new(make);
    let (finger, mouse) = (make.clone(), make.clone());
    e.chain_on_focus_change(move |s: &mut State, on, tx: &mut Tx| {
            if on { let ctx = make(&*s); s.tv_focus_ctx = ctx; }
            // Only read when it's held, so the page needn't be built again for it.
            if on_tv() { tx.live_only(); }
        })
        .long_press_delay(Duration::from_millis(550))
        .on_long_press(move |s: &mut State, at: rune::PointerEvent, tx: &mut Tx| {
            let ctx = finger(&*s);
            if at.touch() && ctx.is_some() { haptics::say(Feel::Hold); }
            open_menu(s, ctx, tx);
        })
        .on_secondary_press(move |s: &mut State, _: rune::PointerPress, tx: &mut Tx| { let ctx = mouse(&*s); open_menu(s, ctx, tx); })
}

pub(super) fn open_menu(s: &mut State, ctx: Option<TvFocusContext>, tx: &mut Tx) {
    let Some(ctx) = ctx else { return };
    // What it closes back to.
    tx.focus_when_shown(ctx.key.clone(), false);
    s.tv_focus_ctx = Some(ctx);
    s.open_held(tx);
    tx.instant();
}

/// The open list, over the page or the player.
pub(crate) fn sheet(s: &State, w: f32, h: f32) -> Option<El> {
    let sheet = s.live.sheet.as_ref()?;
    if sheet.is_on_now() { return Some(player::on_now_over(s, sheet, w)); }
    // The player on a TV is drawn larger than Live TV's pages are.
    let k = if s.play.is_some() && on_tv() { tv_metrics::LIVE_ZOOM } else { 1.0 };
    let wide = (w - 32.0).min(540.0 * k);
    let (count, tall) = (sheet.rows.len(), 62.0 * k);
    let list = col().key("sheet-rows").w_full().growth(GrowthSpec::default()).virtual_rows(count, tall,
        |_: &State, i| Cow::Owned(format!("sheet-{i}")),
        move |s: &State, i| match s.live.sheet.as_ref().and_then(|x| x.rows.get(i)) {
            Some(x) => el().w_full().h(tall).px(5.0).pt(5.0).child(choice(x, i, k)),
            None => el().h(tall),
        });
    let body = col().key("live-sheet").role("dialog").label(sheet.offer.title.clone()).w(wide).padding(15.0 * k).gap(9.0).radius(20.0).fill(c(0x1B1B1B)).border(1.0, white(0.14))
        .child(row().px(5.0).pt(3.0).items_center().gap(12.0).child(label(sheet.offer.title.clone(), 18.0 * k, 700.0, c(INK)).truncate().grow(1.0).shrink())
            .child(pick("sheet-close".into(), t!("Close"), false).stop().on_press(|s: &mut State, tx: &mut Tx| s.close_streams(tx))))
        .child(col().key("sheet-list").w_full().h((count as f32 * tall + 5.0).min(h - 150.0).max(tall)).scroll(ScrollSpec::default()).child(list));
    Some(el().key("live-sheet-shade").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(black(0.6)).center()
        .on_background_press(|s: &mut State, tx: &mut Tx| s.close_streams(tx)).child(body.on_background_press(|_: &mut State| {})
            .modal_tx(true, |s: &mut State, tx: &mut Tx| s.close_streams(tx)).tv_scope()))
}

/// A stream: how sharp it is, whose it is, and what there is to say about it.
fn choice(x: &Choice, i: usize, k: f32) -> El {
    let mut words = col().grow(1.0).shrink().gap(2.0).child(lit_ink(label(x.title.clone(), 15.0 * k, 600.0, c(INK)).wrap().min_w(0.0)));
    if !x.sub.is_empty() { words = words.child(lit_ink(label(x.sub.clone(), 13.0 * k, 400.0, c(DIM)).wrap().min_w(0.0))); }
    let lead = el().w(62.0 * k);
    let lead = if x.sharp.is_empty() { lead.child(lit_ink(icon(&icons::PLAY, 15.0 * k).color(c(INK)))) } else { lead.child(lit_ink(label(x.sharp.clone(), 14.0 * k, 700.0, c(INK)).truncate())) };
    let mut r = lit(row().key(format!("sheet-row-{i}")).role("button").label(x.title.clone()).w_full().h(56.0 * k).px(14.0 * k).gap(12.0 * k).radius(11.0).items_center().cursor(Cursor::Pointer)
        .fill(c(ROW_FILL)).hover_fill(c(0x303030)).press_fill(c(0x3A3A3A)), false).child(lead).child(words);
    if !x.note.is_empty() { r = r.child(lit_ink(label(note_text(x.note), 12.5 * k, 600.0, c(if x.note == player::PLAYING { GREEN } else { DIM })).wrap().min_w(0.0))); }
    r.stop().on_press(move |s: &mut State, tx: &mut Tx| s.pick_stream(i, tx))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(v: serde_json::Value) -> Vec<Stream> { serde_json::from_value(v).unwrap() }

    /// A stream picked by hand that never starts isn't the end of it: the others follow, those with trouble last.
    #[test]
    fn a_picked_stream_has_the_others_behind_it() {
        let row = |keys: &[&str], note| Choice { keys: keys.iter().map(|k| k.to_string()).collect(), on: "Sky Sport 3".into(), note, ..Default::default() };
        let rows = [row(&["p|1", "p|2"], ""), row(&["p|1"], ""), row(&["p|2"], "Didn’t open last time"), row(&["p|3"], "")];
        let keys = |picked| after(&rows, picked).into_iter().map(|x| x.1).collect::<Vec<_>>();
        assert_eq!(keys(1), ["p|3", "p|2"]);
        assert_eq!(keys(0), ["p|3"], "the best row tries its own already");
        let mut g = Guide { spare: vec![("Fox".into(), "p|3".into())], ..Default::default() };
        g.or_else(after(&rows, 1));
        assert_eq!(g.spare.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), ["p|3", "p|2"], "each once");
    }

    /// A game's list is there at once, then says what each stream is: as it last played, else as it's named.
    #[test]
    fn a_games_streams_say_what_they_are() {
        let _locale = crate::i18n::lock_locale();
        let offer = Offer { title: "Scorchers v Stars".into(), ways: vec![("Fox Cricket".into(), vec!["p|1".into(), "p|2".into()]), ("Event stream".into(), vec!["p|3".into(), "p|1".into()])], ..Default::default() };
        assert!(offer.many());
        let at_once = offer.rows(&[], None);
        // The best way's streams in turn, then each once.
        assert_eq!(at_once.iter().map(|x| x.keys.len()).collect::<Vec<_>>(), [2, 1, 1, 1]);
        let rows = offer.rows(&known(serde_json::json!([
            { "key": "p|1", "quality": 400, "region": "AU", "service": "Foxtel", "seen": { "ok": true, "badge": "FHD", "kbps": 8200 } },
            { "key": "p|2", "quality": 300, "region": "AU", "service": null, "seen": { "ok": false, "badge": "" } },
            { "key": "p|3", "quality": 0, "region": "", "name": "ESPN+ 12: Scorchers v Stars" },
        ])), Some("p|1"));
        let of = |n: usize| (rows[n].sharp.as_str(), rows[n].title.as_str(), rows[n].note);
        assert_eq!(of(1), ("FHD", "Fox Cricket", "Playing"));
        assert!(rows[1].sub.ends_with("Foxtel, 8.2 Mb/s, named 4K"), "{}", rows[1].sub);
        assert_eq!(of(2), ("FHD", "Fox Cricket", "Didn’t open last time"));
        assert_eq!(of(3), ("", "ESPN+ 12: Scorchers v Stars", ""));
    }

    /// A channel's list is every stream core has for it, not only those its card carries.
    #[test]
    fn a_channels_streams_are_all_there() {
        let _locale = crate::i18n::lock_locale();
        let offer = Offer::channel("GB:bbc one", "BBC One", &["p|1".into()]);
        assert!(offer.many() && offer.path().starts_with("/api/live/channel?key="));
        assert_eq!(offer.rows(&[], None).len(), 1);
        let rows = offer.rows(&known(serde_json::json!([{ "key": "p|1", "quality": 300, "region": "GB" }, { "key": "p|2", "quality": 200, "region": "GB", "version": "BBC One Wales" }])), None);
        assert_eq!((rows.len(), rows[1].title.as_str(), rows[1].on.as_str()), (2, "BBC One Wales", "BBC One"));
    }
}
