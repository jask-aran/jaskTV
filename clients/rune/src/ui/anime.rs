//! What AniList adds to an anime's title page (core's anime/page.rs): its parts in the order they came out, and the exact
//! time of the next episode, its studio, score and other names.
use super::*;
use serde::Deserialize;

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub(crate) struct Anime { pub names: Names, pub studio: Option<String>, pub score: Option<i64>, pub next: Option<Next>, pub parts: Vec<Part>, pub later: Option<f64> }

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub(crate) struct Names { pub english: Option<String>, pub romaji: Option<String>, pub native: Option<String> }

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub(crate) struct Next { pub at: i64, pub episode: Option<i64>, pub season: Option<i64>, pub number: Option<i64> }

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub(crate) struct Part {
    pub id: i64, pub title: String, pub kind: String, pub main: bool, pub here: bool, pub tmdb: Option<Known>, pub season: Option<Span>,
    pub episodes: Option<i64>, pub start: Option<String>, pub status: String,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub(crate) struct Known { pub show: bool, pub id: i64 }

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub(crate) struct Span { pub number: i64, pub from: Option<i64>, pub to: Option<i64> }

impl Part {
    fn year(&self) -> Option<i64> { self.start.as_deref()?.get(..4)?.parse().ok() }

    /// Where it is among this page's seasons, else what kind of thing it is.
    fn place(&self) -> String {
        let Some(at) = self.season.as_ref().filter(|_| self.here) else { return self.kind.clone() };
        let season = season_name(at.number);
        match (at.from, at.to) {
            (Some(a), Some(b)) if a == b => format!("{season} · Episode {a}"),
            (Some(a), Some(b)) if a > 1 => format!("{season} · Episodes {a}–{b}"),
            _ => season,
        }
    }

    fn facts(&self) -> String {
        let count = self.episodes.filter(|n| *n > 1).map(|n| format!("{n} episodes"));
        let state = match self.status.as_str() { "airing" => Some("Airing now".to_string()), "upcoming" => Some("To come".to_string()), _ => None };
        [self.year().map(|y| y.to_string()), count, state].into_iter().flatten().collect::<Vec<_>>().join(" · ")
    }
}

/// The anime's own parts; its extras (recaps, shorts) are left out. Empty when there is only this one.
pub(crate) fn parts(a: &Anime) -> Vec<&Part> {
    let main: Vec<&Part> = a.parts.iter().filter(|p| p.main).collect();
    if main.len() > 1 { main } else { Vec::new() }
}

pub(super) fn of<'a>(s: &'a State, card: &Card) -> Option<&'a Anime> { s.anime_pages.get(&(card.show, card.tmdb?))?.as_ref() }

/// Rows for the page's facts.
pub(super) fn facts(a: &Anime) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    if let Some(n) = &a.next {
        let which = match (n.season, n.number, n.episode) { (Some(s), Some(e), _) => format!("S{s} E{e}"), (_, _, Some(e)) => format!("Episode {e}"), _ => String::new() };
        rows.push(("Next episode".to_string(), [which, live::when(n.at * 1000)].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ")));
    }
    if let Some(x) = &a.studio { rows.push(("Studio".into(), x.clone())); }
    let mut names: Vec<&str> = [&a.names.english, &a.names.romaji, &a.names.native].into_iter().filter_map(|n| n.as_deref()).collect();
    names.dedup();
    if names.len() > 1 { rows.push(("Also known as".into(), names[1..].join(" · "))); }
    rows
}

/// The parts, each leading to its season here or to its own page.
pub(super) fn order(s: &State, open: &crate::Open, inset: f32) -> Option<El> {
    let list = parts(of(s, &open.card)?);
    if list.is_empty() { return None; }
    let keys: Vec<String> = list.iter().map(|p| format!("part-{}", p.id)).collect();
    let cards = list.iter().zip(&keys).map(|(p, key)| {
        let season = p.season.as_ref().filter(|_| p.here).map(|x| x.number);
        let elsewhere = p.tmdb.as_ref().filter(|_| !p.here).map(|t| TitleRef { tmdb: t.id, movie: !t.show, title: p.title.clone(), year: p.year(), ..Default::default() });
        let on = season.is_some() && season == Some(open.season);
        let (wide, size) = if on_tv() { (188.0, tv_metrics::CONTROL_LABEL_SM) } else if compact() { (190.0, 13.5) } else { (214.0, 14.0) };
        let high = part_height();
        let leads = season.is_some() || elsewhere.is_some();
        let b = col().key(key.clone()).w(wide).h(high).padding(12.0).gap(3.0).radius(12.0).fill(white(if on { 0.16 } else { 0.07 })).focusable(true).press_on_return()
            .child(label(p.place(), size - 2.0, 600.0, if on { Color::WHITE } else { white(0.62) }).truncate())
            .child(label(p.title.clone(), size, 600.0, if leads { c(INK) } else { white(0.7) }).wrap().max_lines(2))
            .child(el().grow(1.0))
            .child(label(p.facts(), size - 2.0, 400.0, white(0.62)).truncate())
            .tv().tv_inner_ring();
        if !leads { return b; }
        b.cursor(Cursor::Pointer).hover_fill(white(0.18)).on_press(move |s: &mut State, tx: &mut Tx| {
            if let Some(r) = &elsewhere { return s.open_ref(r, tx); }
            let (Some(n), Some(o)) = (season, s.open.last_mut()) else { return };
            o.season = n;
            if !compact() { tx.focus_when_shown(format!("season-{n}"), on_tv()); }
        })
    }).collect();
    Some(row_of(s, "In order", inset, keys, cards))
}

fn part_height() -> f32 { if on_tv() { 88.0 } else { 98.0 } }

fn row_of(s: &State, title: &str, inset: f32, keys: Vec<String>, cards: Vec<El>) -> El {
    col().w_full().gap(8.0)
        .child(section_title(title).pl(page_start() + inset).pr(page_right(inset)).pt(10.0))
        .child(carousel_at_keys(s, "parts".into(), page_start() + inset, keys, cards))
}

/// Whether AniList is still to answer about the title on this page.
pub(super) fn waits(s: &State, card: &Card, page: Option<&crate::TitlePage>) -> bool {
    let Some((page, id)) = page.zip(card.tmdb) else { return false };
    let asked = matches!(s.anime_pages.get(&(card.show, id)), Some(None));
    (asked || page.waits_for("details")) && [card, &page.card].iter().any(|c| c.anime())
}

/// Its room while AniList hasn't answered yet, so the episodes under it don't jump. Most anime have more than one part; for
/// one that doesn't, the room closes.
pub(super) fn order_room(s: &State, open: &crate::Open, inset: f32) -> Option<El> {
    waits(s, &open.card, open.page.as_ref()).then(|| row_of(s, "\u{a0}", inset, vec!["part-none".into()], vec![el().key("part-none").h(part_height()).w(1.0)]))
}
