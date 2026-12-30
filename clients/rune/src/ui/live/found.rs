//! What a search found of Live TV, as the results page shows it (ui.rs, `search_page`): games and channels, from core's
//! `/api/search/all`. Neither needs a Live TV page to have been open.
use super::parts::*;
use super::*;
use crate::{t, tf};

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FoundGame { pub id: String, title: String, league: Option<String>, live: bool, over: bool, start: Option<i64>, all_day: bool, sides: Vec<Side>, ways: usize }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
struct Side { name: String, logo: Option<String> }

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct FoundChannel { pub key: String, name: String, country: Option<String>, logo: Option<String>, keys: Vec<String>, on: Option<(i64, i64, String)> }

/// How wide one is in a row of them.
pub(crate) fn found_width() -> f32 { if on_tv() { 214.0 } else if compact() { 232.0 } else { 264.0 } }

fn card(key: String, w: f32) -> El {
    let e = col().key(key).w(w).h(if on_tv() { 106.0 } else { 118.0 }).px(14.0).py(12.0).gap(6.0).radius(12.0).fill(white(0.07)).hover_fill(white(0.12)).cursor(Cursor::Pointer);
    grow(if on_tv() { e.tv() } else { e.focusable(true).press_on_return() })
}

/// "Live", "Ended", or when it starts.
fn when(g: &FoundGame) -> String {
    let Some(start) = g.start.filter(|_| !g.live && !g.over) else { return if g.over { t!("Ended").into() } else { t!("Live").into() } };
    let (day, today) = (day_of(start), day_of(now()));
    // Within the week the day's name says which; after it, the date.
    let day = if (0..7).contains(&(day - today)) { day_name(day, today).to_string() } else { date_short(day) };
    if g.all_day { day } else { tf!("live.dayTime", "day" => day, "time" => clock(start)) }
}

/// A game: its sides, when it is and whether there is anywhere to watch it. Pressed, its page.
pub(crate) fn found_game(s: &State, g: &FoundGame, key: String, w: f32) -> El {
    let mut b = card(key, w);
    if g.sides.len() == 2 {
        for x in &g.sides {
            b = b.child(row().w_full().h(24.0).gap(9.0).items_center().child(image(s, x.logo.as_deref(), 22.0, 22.0)).child(label(x.name.clone(), 15.0, 600.0, c(INK)).truncate().grow(1.0).shrink()));
        }
    } else { b = b.child(label(g.title.clone(), 15.0, 600.0, c(INK)).wrap().max_lines(2).h(54.0)); }
    let facts = [Some(when(g)), g.league.clone().filter(|l| !l.is_empty())].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let id = g.id.clone();
    b = b.role("button").label(g.title.clone());
    b.child(el().grow(1.0)).child(row().w_full().gap(7.0).items_center().children((g.live && !g.over).then(|| dot(0xC9323A, 7.0)))
            .child(label(facts, 12.0, 400.0, c(DIM)).truncate().grow(1.0).shrink()).children((g.ways > 0 && !g.over).then(|| dot(GREEN, 7.0).help(t!("You have a stream")))))
        .stop().on_press(move |s: &mut State, tx: &mut Tx| s.open_found_game(&id, tx))
}

/// A channel: its logo, name and country, and what is on. Pressed, it plays; held, its streams are listed.
pub(crate) fn found_channel(s: &State, x: &FoundChannel, key: String, w: f32) -> El {
    let on = x.on.as_ref().filter(|p| p.1 > now());
    let words = on.map(|p| p.2.clone()).or_else(|| x.country.clone()).unwrap_or_default();
    let (me, offer) = (key.clone(), Offer::channel(&x.key, &x.name, &x.keys));
    let mut b = card(key, w).role("button").label(x.name.clone())
        .child(row().w_full().h(40.0).gap(11.0).items_center()
            .children(whatson::has_mark(s, &x.logo).then(|| el().size(52.0, 36.0).center().child(whatson::mark(s, &x.logo, &x.name, 52.0, 36.0, 13.0))))
            .child(col().grow(1.0).shrink().gap(1.0).child(label(x.name.clone(), 15.0, 600.0, c(INK)).truncate())
                .children(on.and(x.country.clone()).map(|n| label(n, 11.0, 400.0, c(DIM)).truncate()))))
        .child(el().grow(1.0)).child(label(words, 13.0, 400.0, c(DIM)).truncate());
    if let Some(p) = on { b = b.child(bar(done_bar(now(), p), 3.0)); }
    let x = x.clone();
    holds(b.stop().on_press(move |s: &mut State| s.watch_found(&x)), &me, offer)
}

impl State {
    /// A game's own page, with the way back to what was searched for.
    fn open_found_game(&mut self, id: &str, tx: &mut Tx) {
        let from = (self.searched.clone(), self.dest);
        self.select(Dest::Live, tx);
        self.live_view(View::Game(id.to_string()), tx);
        self.live.searched_from = Some(from);
    }

    fn watch_found(&mut self, x: &FoundChannel) {
        let t = now();
        let title = x.on.as_ref().filter(|p| p.0 <= t && p.1 > t).map_or_else(|| x.name.clone(), |p| p.2.clone());
        self.watch_keys(&title, &x.name, &x.keys);
        self.keep_offer(Offer::channel(&x.key, &x.name, &x.keys));
    }
}
