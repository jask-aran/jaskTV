//! Live TV: Sport (the week's games), TV (what's on your channels) and the Guide, a timeline of every channel with
//! one horizontal offset for the ruler and the rows and a frozen station column. This file holds the channels and
//! the guide; the other pages are in `live/`.
use super::*;
use serde::Deserialize;
use std::collections::HashMap;

mod browse;
mod feed;
mod parts;
mod sport;
mod whatson;

use feed::*;
use parts::*;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MIN: i64 = 60_000;
const DAY: i64 = 1440 * MIN;
const ROW: f32 = 72.0;
/// The guide's channel column, narrower on a phone so the programmes get most of the screen.
fn tile(p: Page) -> f32 { if p.phone() { 142.0 } else if p.tv() { 190.0 } else { 210.0 } }
const SCALE: f32 = 5.0; // points per minute
const GRID: &str = "live-grid";

#[derive(Deserialize)]
struct Channel {
    key: String,
    name: String,
    category: String,
    logo: Option<String>,
    favourite: bool,
    schedule: Option<usize>,
    #[serde(default)]
    saved_order: Option<i64>,
    /// The channel this stream is a copy of (into `Window::cards`); none for event slots and 24/7 loops.
    #[serde(default)]
    card: Option<usize>,
    /// What it is when it isn't a copy of a channel: "slot" (an event's), "loop" (24/7) or "radio".
    #[serde(default)]
    kind: Option<String>,
    /// 500 8K, 400 4K, 300 Full HD, 200 HD, 100 SD, 0 unsaid.
    #[serde(default)]
    quality: i64,
    /// Its country: its channel's, or an event slot's own.
    #[serde(default)]
    region: String,
    #[serde(skip)]
    genre: Genre,
}

/// A channel with all its copies, as the pages show it.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
struct Card {
    key: String,
    name: String,
    region: String,
    genre: String,
    service: Option<String>,
    logo: Option<String>,
    /// Its place among its country's main channels.
    main: Option<usize>,
    /// The stream its past programmes play from, and how many days back they go.
    archive: Option<(String, i64)>,
    /// Its streams the account may see, best first.
    #[serde(skip)]
    copies: Vec<usize>,
    /// Its place in My TV.
    #[serde(skip)]
    saved: Option<i64>,
}

#[derive(Default, Deserialize)]
struct Window {
    channels: Vec<Channel>,
    #[serde(default)]
    cards: Vec<Card>,
    schedules: Vec<Vec<(i64, i64, String)>>,
    from: i64,
    until: i64,
    #[serde(default)]
    stale: bool,
    #[serde(default)]
    preferred_regions: Vec<String>,
    #[serde(default)]
    guide_loading: bool,
    /// Core is still sorting the streams into channels.
    #[serde(default)]
    sorting: bool,
    #[serde(default)]
    cached: bool,
}

#[derive(Default, Clone, PartialEq)]
enum Group {
    #[default]
    All,
    MyTv,
    Favourites,
    Sports,
    Genre(Genre),
    Region(String),
    Category(String),
}

impl Group {
    fn title(&self) -> &str {
        match self {
            Self::All => "All channels",
            Self::MyTv => "My TV",
            Self::Favourites => "Favourites",
            Self::Sports => "Sports & events",
            Self::Genre(genre) => genre.label(),
            Self::Region(region) => region_name(region),
            Self::Category(name) => name,
        }
    }
}

#[derive(PartialEq)]
enum Picker {
    Day,
    Group,
}

/// Where in Live TV: its three tabs, and the pages inside them.
#[derive(Clone, Default, PartialEq)]
pub(crate) enum View {
    #[default]
    Sport,
    Tv,
    Guide,
    /// One game, by event id.
    Game(String),
    /// Choosing sports, teams and countries.
    Choose,
    /// Every channel, by kind.
    Channels,
    /// Choosing My TV's channels and their order.
    Picker,
}

/// What the chooser has ticked, until Done.
#[derive(Clone, Default)]
struct Draft { sports: Vec<String>, teams: Vec<String>, regions: Vec<String> }

/// A list over the page: a channel's copies, a network's local stations. Label, note, stream keys.
struct Sheet { title: String, rows: Vec<(String, String, Vec<String>)> }

/// A game or programme that has just started and was asked about.
struct Banner { title: String, keys: Vec<String>, until: f64 }

#[derive(Default)]
pub(crate) struct Guide {
    view: View,
    /// The tab a page inside Live TV goes back to.
    under: View,
    sport: SportFeed,
    sport_at: f64,
    sport_pending: bool,
    tv: TvFeed,
    tv_at: f64,
    tv_pending: bool,
    /// The Sport tab: one sport or all, the day shown (none: today), the week grid or a day's list, the game chosen.
    only: Option<String>,
    day: Option<i64>,
    day_mode: bool,
    chosen: Option<String>,
    /// The game page's Score, Streams and Table.
    game_tab: u8,
    /// Lists opened past their first few rows, by key.
    more: std::collections::HashSet<String>,
    teams: HashMap<String, Option<Vec<Club>>>,
    tables: HashMap<String, (f64, Option<Vec<Table>>)>,
    /// The TV tab: which kind of programme, and the one chosen (its card and start).
    kind: u8,
    programme: Option<(usize, i64)>,
    /// All channels and the picker: country, kind, channel.
    region: Option<String>,
    channel_kind: Option<&'static str>,
    channel: Option<String>,
    draft: Option<Draft>,
    order: Option<Vec<String>>,
    sheet: Option<Sheet>,
    /// Where the remote was as each page and list over the tab opened, to put it back.
    came: Vec<String>,
    /// What was pressed to start what's playing, to go back to after it.
    pub(crate) played_from: Option<String>,
    banner: Option<Banner>,
    reminded: std::collections::HashSet<String>,
    /// Other copies of what's playing, tried when one won't open.
    spare: Vec<String>,
    /// My TV and starred channels, as cards.
    mine: Vec<usize>,
    data: Window,
    group: Group,
    groups: Vec<Group>,
    rows: Vec<usize>,
    version: u64,
    picker: Option<Picker>,
    origin: i64,
    now: i64,
    x: f32,
    pending: bool,
    saving: bool,
    refresh: f64,
    error: Option<&'static str>,
    /// Categories hidden by the parental controls (empty when unlocked).
    hidden: Vec<String>,
    loaded: bool,
    search: String,
    search_rows: Vec<usize>,
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64
}

fn local(t: i64) -> i64 {
    #[cfg(windows)]
    {
        unsafe extern "C" {
            fn jp_local_minutes(seconds: i32) -> i32;
        }
        // SAFETY: the C helper takes a relative offset and returns local minutes since midnight.
        unsafe { jp_local_minutes((t.div_euclid(1000) - now() / 1000) as i32) as i64 }
    }
    #[cfg(target_os = "android")]
    {
        crate::android::local_minutes(t.div_euclid(1000) - now() / 1000)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let d = js_sys::Date::new(&(t as f64).into());
        d.get_hours() as i64 * 60 + d.get_minutes() as i64
    }
    #[cfg(not(any(windows, target_os = "android", target_arch = "wasm32")))]
    {
        (t / MIN).rem_euclid(1440)
    }
}

fn day(n: i64) -> &'static str {
    match n {
        0 => "Today",
        1 => "Tomorrow",
        2 => "In 2 days",
        _ => "In 3 days",
    }
}

fn px(t: i64) -> f32 {
    (t as f64 / MIN as f64) as f32 * SCALE
}
fn millis(x: f32) -> i64 {
    (x / SCALE * MIN as f32) as i64
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Genre {
    News, Sports, Entertainment, Movies, Kids, Documentary, Music, Lifestyle,
    Local, Religious, Loops, #[default] Other,
}

impl Genre {
    const ALL: [Self; 12] = [Self::News, Self::Sports, Self::Entertainment, Self::Movies,
        Self::Kids, Self::Documentary, Self::Music, Self::Lifestyle, Self::Local,
        Self::Religious, Self::Loops, Self::Other];
    fn label(self) -> &'static str {
        match self {
            Self::News => "News", Self::Sports => "Sports", Self::Entertainment => "Entertainment",
            Self::Movies => "Movies", Self::Kids => "Kids", Self::Documentary => "Documentary",
            Self::Music => "Music", Self::Lifestyle => "Lifestyle", Self::Local => "Local stations",
            Self::Religious => "Religious", Self::Loops => "24/7 shows", Self::Other => "More channels",
        }
    }
    /// Core's word for it (the engine's `live::classify::Genre`), or what kind of stream it is instead.
    fn of(genre: Option<&str>, kind: Option<&str>) -> Self {
        match (kind, genre) {
            (Some("slot"), _) => Self::Sports, (Some("loop"), _) => Self::Loops, (Some("radio"), _) => Self::Music,
            (_, Some(g)) => match g {
                "news" => Self::News, "sports" => Self::Sports, "entertainment" => Self::Entertainment, "movies" => Self::Movies, "kids" => Self::Kids,
                "documentary" => Self::Documentary, "music" => Self::Music, "lifestyle" => Self::Lifestyle, "local" => Self::Local, "religious" => Self::Religious,
                _ => Self::Other,
            },
            _ => Self::Other,
        }
    }
}

fn region_name(code: &str) -> &str {
    match code {
        "AU" => "Australia", "US" => "United States", "GB" => "United Kingdom",
        "IN" => "India", "CA" => "Canada", "NZ" => "New Zealand",
        "IE" => "Ireland", "PK" => "Pakistan", "BD" => "Bangladesh",
        "FR" => "France", "DE" => "Germany", "ES" => "Spain", "IT" => "Italy",
        "SE" => "Sweden", "DK" => "Denmark", "NO" => "Norway", "FI" => "Finland", "NL" => "Netherlands", "BE" => "Belgium",
        "PT" => "Portugal", "PL" => "Poland", "GR" => "Greece", "TR" => "Turkey", "RO" => "Romania", "CH" => "Switzerland", "AT" => "Austria",
        "BR" => "Brazil", "MX" => "Mexico", "AR" => "Arabic", "ZA" => "South Africa", "LK" => "Sri Lanka", "NP" => "Nepal",
        _ => code,
    }
}

/// Desktop's header fades as the page under it scrolls.
fn report_desktop_header_scroll(s: &mut State, y: f32) { if desktop_layout() { s.set_tv_scroll(y); } }

fn is_sport(c: &Channel) -> bool { c.genre == Genre::Sports }
fn is_header(c: &Channel) -> bool {
    let n = c.name.trim();
    n.contains("###") || n.starts_with("===") || n.starts_with("***") || n.starts_with("---") || n.starts_with("★★★")
}
fn my_tv(c: &Channel) -> bool { c.saved_order.is_some() || c.favourite }

impl Guide {
    fn set_groups(&mut self, names: std::collections::BTreeSet<String>) {
        self.groups = vec![Group::All, Group::MyTv, Group::Favourites, Group::Sports];
        self.groups.extend(Genre::ALL.into_iter().filter(|g| *g != Genre::Sports).map(Group::Genre));
        let regions: std::collections::BTreeSet<_> = self.data.channels.iter().filter(|ch| !ch.region.is_empty()).map(|ch| ch.region.clone()).collect();
        self.groups.extend(regions.into_iter().map(Group::Region));
        self.groups.extend(names.into_iter().filter(|n| !self.hidden.contains(n)).map(Group::Category));
        if matches!(&self.group, Group::Category(n) if self.hidden.contains(n)) {
            self.group = Group::All;
        }
    }

    /// Every category in the guide, for the parental controls.
    pub(crate) fn categories(&self) -> Vec<String> {
        let set: std::collections::BTreeSet<&String> = self.data.channels.iter().map(|c| &c.category).collect();
        set.into_iter().cloned().collect()
    }

    fn shown(&self, ci: usize) -> bool {
        let channel = &self.data.channels[ci];
        !self.hidden.contains(&channel.category) && !is_header(channel)
    }

    /// The tab this page belongs to.
    fn tab(&self) -> View { if matches!(self.view, View::Sport | View::Tv | View::Guide) { self.view.clone() } else { self.under.clone() } }

    /// Names the page, so each keeps its own scroll and focus.
    pub(crate) fn route(&self) -> String {
        match &self.view {
            View::Sport => format!("sport-{}", self.only.as_deref().unwrap_or("all")),
            View::Game(id) => format!("game-{id}"),
            View::Tv => "tv".into(), View::Guide => "guide".into(), View::Choose => "choose".into(), View::Channels => "channels".into(), View::Picker => "picker".into(),
        }
    }

    /// The guide's grid is up, not another page or the search's results (see `page`).
    pub(crate) fn guide_shown(&self) -> bool { self.view == View::Guide && self.search.is_empty() }

    pub(crate) fn search_is_empty(&self) -> bool { self.search.is_empty() }

    /// Which of the three tabs is showing, unless a page inside one is.
    pub(crate) fn tab_shown(&self) -> Option<usize> { [View::Sport, View::Tv, View::Guide].iter().position(|v| *v == self.view) }

    /// The key of the part of this page that scrolls up and down.
    pub(crate) fn scroller(&self) -> &'static str {
        if self.guide_shown() { GRID } else if on_tv() && self.search.is_empty() && matches!(self.view, View::Sport | View::Tv) { "live-rows" } else { "page" }
    }

    /// One step back inside Live TV; false on a tab.
    pub(crate) fn back(&mut self) -> bool {
        if self.sheet.take().is_some() { return true; }
        if self.view == self.tab() { return false; }
        self.draft = None;
        self.order = None;
        self.view = match self.view { View::Picker if self.under == View::Tv && self.region.is_some() => View::Tv, _ => self.under.clone() };
        true
    }

    /// Back to the tab, with nothing open over it.
    pub(crate) fn close(&mut self) {
        self.close_picker();
        while self.back() {}
    }

    /// Remembers what the remote is on, before something opens over it.
    fn leave(&mut self, tx: &Tx) { self.came.push(tx.focused_path().and_then(|p| p.rsplit('/').next()).unwrap_or("").to_string()); }

    fn open(&mut self, v: View) {
        if self.view == self.tab() { self.under = self.view.clone(); }
        self.view = v;
    }

    fn schedule(&self, ci: usize) -> &[(i64, i64, String)] {
        self.data.channels[ci].schedule.and_then(|id| self.data.schedules.get(id)).map(Vec::as_slice).unwrap_or(&[])
    }

    fn on_now(&self, ci: usize) -> Option<&(i64, i64, String)> {
        self.schedule(ci).iter().find(|p| p.0 <= self.now && p.1 > self.now)
    }

    fn left(&self) -> i64 {
        self.origin + millis(self.x)
    }

    /// The day the guide is scrolled to: 0 today.
    fn day_shown(&self) -> i64 { (self.left() - self.now.div_euclid(MIN) * MIN + local(self.now) * MIN).div_euclid(DAY).max(0) }

    fn filter(&mut self) {
        self.version += 1;
        self.rows = self
            .data
            .channels
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                if !self.shown(i) { return None; }
                let keep = match &self.group {
                    Group::All => true,
                    Group::MyTv => my_tv(c),
                    Group::Favourites => c.favourite,
                    Group::Sports => is_sport(c),
                    Group::Genre(genre) => c.genre == *genre,
                    Group::Region(region) => c.region == *region,
                    Group::Category(name) => c.category == *name,
                };
                keep.then_some(i)
            })
            .collect();
        if self.group == Group::MyTv {
            self.rows.sort_by_key(|&i| self.data.channels[i].saved_order.unwrap_or(i64::MAX));
        } else if matches!(self.group, Group::Genre(_) | Group::Sports) {
            let preferred = &self.data.preferred_regions;
            let channels = &self.data.channels;
            self.rows.sort_by_key(|&i| (!preferred.contains(&channels[i].region), !my_tv(&channels[i])));
        }
        // Each channel's copies: the one saved in My TV first, then the sharpest (8K after 4K: few screens show it).
        let mut cards = std::mem::take(&mut self.data.cards);
        for card in &mut cards { card.copies.clear(); card.saved = None; }
        let mut starred = Vec::new();
        for (i, ch) in self.data.channels.iter().enumerate() {
            let Some(card) = ch.card.and_then(|c| cards.get_mut(c)).filter(|_| self.shown(i)) else { continue };
            card.copies.push(i);
            if let Some(order) = ch.saved_order { card.saved = Some(card.saved.map_or(order, |s| s.min(order))); }
            if ch.favourite { starred.push(ch.card.unwrap()); }
        }
        let channels = &self.data.channels;
        for card in &mut cards { card.copies.sort_by_key(|&i| (channels[i].saved_order.is_none(), channels[i].quality > 400, -channels[i].quality)); }
        self.mine = (0..cards.len()).filter(|&i| cards[i].saved.is_some()).collect();
        self.mine.sort_by_key(|&i| cards[i].saved);
        for i in starred { if !self.mine.contains(&i) { self.mine.push(i); } }
        self.data.cards = cards;
        self.refresh_search();
    }

    pub(crate) fn set_search(&mut self, query: String) {
        self.search = query;
        self.refresh_search();
    }

    fn refresh_search(&mut self) {
        let query = self.search.trim().to_lowercase();
        self.search_rows.clear();
        if query.is_empty() {
            return;
        }
        let mut matches: Vec<_> = self
            .data
            .channels
            .iter()
            .enumerate()
            .filter_map(|(i, channel)| {
                if !self.shown(i) {
                    return None;
                }
                let name = channel.name.to_lowercase();
                let rank = if name.starts_with(&query) {
                    0
                } else if name.contains(&query) {
                    1
                } else if self
                    .on_now(i)
                    .is_some_and(|p| p.2.to_lowercase().contains(&query))
                {
                    2
                } else {
                    return None;
                };
                Some((
                    rank,
                    !self.data.preferred_regions.contains(&channel.region),
                    !my_tv(channel),
                    name.len(),
                    i,
                ))
            })
            .collect();
        matches.sort_unstable();
        self.search_rows = matches
            .into_iter()
            .take(200)
            .map(|(_, _, _, _, i)| i)
            .collect();
    }

    pub(crate) fn close_picker(&mut self) -> bool {
        self.picker.take().is_some()
    }

    fn station(&self, row: usize) -> Option<&Channel> {
        self.data.channels.get(*self.rows.get(row)?)
    }
}

fn apply_window(g: &mut Guide, clock: f64, data: Window, tx: &mut Tx) {
    g.loaded = true;
    if data.cached {
        // The saved first view paints immediately; fetch the live window right after.
        g.refresh = clock + 0.5;
        tx.wake_after(Duration::from_millis(500));
    } else if data.sorting {
        g.refresh = clock + 2.0;
    } else if !data.channels.is_empty() && !data.guide_loading {
        g.refresh = clock + 60.0;
    }
    g.error = None;
    let names = data.channels.iter().map(|c| c.category.clone()).collect::<std::collections::BTreeSet<_>>();
    g.data = data;
    g.fill_cards();
    g.set_groups(names);
    g.filter();
    g.fill_ways();
    tx.instant();
}

impl State {
    pub(crate) fn poll_live(&mut self, tx: &mut Tx) -> bool {
        // Compare before cloning: poll runs on every wake/input on this page, and the
        // hidden-category list clone per poll was pure allocation when unchanged.
        let hidden_changed = if self.prefs.hidden_unlocked {
            !self.live.hidden.is_empty()
        } else {
            self.live.hidden != self.prefs.hidden
        };
        if hidden_changed {
            self.live.hidden = if self.prefs.hidden_unlocked { Vec::new() } else { self.prefs.hidden.clone() };
            self.live.sport_at = 0.0;
            let names = self.live.data.channels.iter().map(|c| c.category.clone()).collect();
            self.live.set_groups(names);
            self.live.filter();
        }
        let g = &mut self.live;
        let t = now();
        let changed = g.now / MIN != t / MIN;
        g.now = t;
        if g.origin == 0 || t - g.origin >= DAY {
            g.x = 0.0;
            tx.scroll_to_x(GRID, 0.0);
            g.origin = t - t % (30 * MIN);
        }
        let left = g.left();
        let outside = left < g.data.from || left + 4 * 60 * MIN > g.data.until;
        if !g.pending && !g.saving && (self.clock >= g.refresh || (outside && g.error.is_none())) {
            g.pending = true;
            let from = left - 60 * MIN;
            let from_text = from.to_string();
            let key = jasktv_core::view_key(&["live"], &[("from", &from_text)]);
            if !g.loaded {
                if let Some(mut data) = crate::net::cached_view(&key).and_then(|t| serde_json::from_str::<Window>(&t).ok()) {
                    data.cached = true;
                    let clock = self.clock;
                    apply_window(g, clock, data, tx);
                }
            }
            net::get(
                &self.handle,
                &format!("/api/live?from={from}"),
                |s, result: Result<Window, String>, tx| {
                    if !s.signed_in() {
                        return;
                    }
                    let g = &mut s.live;
                    g.pending = false;
                    g.refresh = s.clock + 10.0;
                    match result {
                        Ok(data) => apply_window(g, s.clock, data, tx),
                        Err(_) => {
                            // Keep the last good window visible; retry quietly instead of flashing an error.
                            if !g.loaded { g.error = Some("Couldn’t refresh the guide. Retrying…"); }
                            tx.instant();
                        }
                    }
                },
            );
        }
        self.poll_feeds(tx);
        tx.wake_after_key(rune::WakeKey::new(0x4c495645), Duration::from_secs(if self.live.sport.loading || self.live.data.sorting { 2 } else { 10 }));
        changed
    }

    fn favourite(&mut self, i: usize) {
        if self.live.saving || self.live.pending {
            return;
        }
        let Some(c) = self.live.station(i) else { return };
        let body = serde_json::json!({"key":c.key,"favourite":!c.favourite});
        self.live.saving = true;
        net::post_then(&self.handle, "/api/live/favourite", body.to_string(), move |s, r, tx| {
            s.live.saving = false;
            if r.is_ok_and(|v| v["ok"] == true) {
                if let Some(c) = s
                    .live
                    .data
                    .channels
                    .iter_mut()
                    .find(|c| Some(c.key.as_str()) == body["key"].as_str())
                {
                    c.favourite = !c.favourite;
                }
                s.live.filter();
                s.live.error = None;
            } else {
                s.live.error = Some("Couldn’t save favourite. Check your connection.");
            }
            tx.instant();
        });
    }

    fn tune(&mut self, i: usize) {
        if let Some(&ci) = self.live.rows.get(i) {
            self.tune_channel(ci);
        }
    }

    fn tune_channel(&mut self, ci: usize) {
        let Some(c) = self.live.data.channels.get(ci) else { return };
        if !self.prefs.hidden_unlocked && self.prefs.hidden.contains(&c.category) { return; }
        self.live.spare.clear();
        let item = Playing {
            title: c.name.clone(),
            subtitle: Some(c.category.clone()),
            media_key: format!("live|{}", c.key),
            ..Default::default()
        };
        self.play(item, vec![]);
    }

    pub(crate) fn channel(&mut self, delta: isize) {
        let Some(p) = &self.play else { return };
        let Some(key) = p.item.media_key.strip_prefix("live|") else {
            return;
        };
        let g = &self.live;
        if let Some(i) = g.rows.iter().position(|&i| g.data.channels[i].key == key) {
            let (volume, muted, fill) = (p.volume, p.muted, p.fill);
            self.live.played_from = None;
            self.tune((i as isize + delta).rem_euclid(g.rows.len() as isize) as usize);
            if let Some(next) = &mut self.play {
                next.volume = volume;
                next.muted = muted;
                next.fill = fill;
                next.apply_volume();
            }
        }
    }
}

fn select_group(s: &mut State, i: usize, tx: &mut Tx) {
    let Some(group) = s.live.groups.get(i) else { return };
    s.live.group = group.clone();
    s.live.filter();
    s.live.close_picker();
    land(tx, "guide-group".into());
    tx.scroll_to_y(GRID, 0.0);
    tx.instant();
}

fn picker(g: &Guide, p: Page, h: f32) -> El {
    let group = g.picker == Some(Picker::Group);
    // Under the button that opened it: the groups' stands beside the tabs, except on a phone.
    let (x, y) = match (group, p.fit) { (false, Fit::Tv) => (0.0, 64.0), (false, _) => (0.0, 90.0), (_, Fit::Tv) => (185.0, 30.0), (_, Fit::Phone) => (0.0, 46.0), _ => (208.0, 46.0) };
    let count = if group { g.groups.len() } else { 4 };
    let list = col()
        .key("guide-choices")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            count,
            38.0,
            move |_: &State, i| Cow::Owned(format!("choice-{group}-{i}")),
            move |s: &State, i| {
                let name = if group {
                    s.live.groups.get(i).map(Group::title).unwrap_or("")
                } else {
                    day(i as i64)
                };
                // The group shown, or the day the guide is scrolled to.
                let on = if group { s.live.groups.get(i) == Some(&s.live.group) } else { i as i64 == s.live.day_shown() };
                let choice = row().w_full()
                    .h(38.0)
                    .px(12.0)
                    .gap(10.0)
                    .radius(8.0)
                    .items_center()
                    .hover_fill(white(0.12))
                    .press_fill(white(0.2))
                    .cursor(Cursor::Pointer)
                    .child(label(name, 14.0, if on { 700.0 } else { 500.0 }, c(INK)).truncate().grow(1.0).shrink())
                    .children(on.then(|| icon(&icons::CHECK, 15.0).color(c(INK))))
                    .stop()
                    // Inside its edge: the rows touch.
                    .focus_ring(2.0, -2.0, Color::WHITE)
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        if group {
                            select_group(s, i, tx);
                        } else {
                            s.live.close_picker();
                            land(tx, "guide-day".into());
                            tx.scroll_to_x(GRID, px(i as i64 * DAY));
                        }
                    });
                // The list opens on what's chosen.
                if on { choice.autofocus() } else { choice }
            },
        );
    el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(el().w_full().h_full().on_press(|s: &mut State| {
            s.live.close_picker();
        }))
        .child({
            let panel = col()
                .key(if group { "live-groups" } else { "live-days" })
                .absolute(x, y)
                .w((if group { 300.0f32 } else { 180.0 }).min(p.width))
                .h((count as f32 * 38.0 + 16.0).min(h - y - 12.0))
                .px(8.0)
                .py(8.0)
                .radius(15.0);
            // The app's menus' glass, and a TV's opaque popover.
            let panel = if p.tv() { panel.fill(c(0x1F1F1F)).border(1.0, white(0.16)) } else { crate::components::glass_menu(panel, 24.0, 0.45) };
            panel
                .modal(true, |s: &mut State| { s.live.close_picker(); })
                .directional_focus()
                .scroll(ScrollSpec::default())
                .child(list)
        })
}

fn station_row(s: &State, i: usize, width: f32, side: f32) -> El {
    let g = &s.live;
    let small = side < 180.0;
    let Some(ch) = g.station(i) else { return el().h(ROW) };
    let schedule = ch.schedule.and_then(|id| g.data.schedules.get(id));
    let mut details = ch.name.clone();
    if let Some(list) = schedule {
        for (start, stop, title) in list.iter().filter(|p| p.1 > g.now).take(2) {
            let when = if *start <= g.now { "Now".to_owned() } else { clock(*start) };
            details.push_str(&format!("\n{when}: {title}, until {}", clock(*stop)));
        }
    }
    let mut station = row()
        .key(format!("station-{}", ch.key))
        .w(side - if small { 34.0 } else { 40.0 })
        .h(ROW - 6.0)
        .items_center()
        .gap(if small { 6.0 } else { 8.0 })
        .pl(10.0)
        .cursor(Cursor::Pointer)
        .help(details)
        // Inside its edge: it and the star touch.
        .stop().focus_ring(2.0, -2.0, Color::WHITE).on_press(move |s: &mut State| s.tune(i));
    if let Some(img) = ch.logo.as_ref().and_then(|url| s.images.get(&s.handle, url)) {
        let logo = if small { 28.0 } else { 38.0 };
        station = station.child(el().size(logo, logo).pixels_fit(img.pixels(), SurfaceFit::Fit));
    }
    let station = station.child(
        label(&ch.name, if small { 11.5 } else { 13.0 }, 600.0, c(INK))
            .wrap()
            .max_lines(if small { 3 } else { 2 })
            .grow(1.0)
            .shrink(),
    );
    let star = el()
        .key(format!("star-{}", ch.key))
        .size(if small { 28.0 } else { 34.0 }, ROW - 6.0)
        .center()
        .cursor(Cursor::Pointer)
        .help("Toggle favourite")
        .child(label(
            if ch.favourite { "★" } else { "☆" },
            if small { 17.0 } else { 19.0 },
            500.0,
            white(if ch.favourite { 1.0 } else { 0.55 }),
        ))
        .stop().focus_ring(2.0, -2.0, Color::WHITE).on_press(move |s: &mut State| s.favourite(i));
    let tile = row()
        .size(side - 6.0, ROW - 6.0)
        .radius(10.0)
        .fill(c(TILE_FILL))
        .hover_fill(c(0x222222))
        .press_fill(c(0x2C2C2C))
        .child(station)
        .child(star);
    let left = g.left();
    let end = left + millis(width - side);
    let mut line = el().size(width - side, ROW).clip_rounded(0.0);
    let mut filled = false;
    if let Some(list) = schedule {
        for (start, stop, title) in list {
            if *start >= end {
                break;
            }
            if *stop <= left {
                continue;
            }
            let x = px((*start - left).max(0));
            let w = px((*stop).min(end) - left) - x;
            if w < 2.0 {
                continue;
            }
            filled = true;
            let current = *start <= g.now && *stop > g.now;
            let info = if current {
                format!("{} left", length(stop - g.now))
            } else {
                between(*start, *stop)
            };
            let mut block = col()
                .key(format!("{}-{}", if current { "now" } else { "later" }, if current { ch.key.clone() } else { start.to_string() }))
                .absolute(x, 0.0)
                .size((w - 5.0).max(1.0), ROW - 6.0)
                .radius(10.0)
                .fill(c(if current { 0x2C2C2C } else { 0x181818 }))
                .help(&format!("{title}, {info}"));
            if w > 60.0 {
                block = block
                    .px(10.0)
                    .justify_center()
                    .gap(4.0)
                    .child(label(title, 14.0, 600.0, c(INK)).truncate())
                    .child(label(info, 12.0, 400.0, c(DIM)).truncate());
            }
            if current {
                block = block
                    .cursor(Cursor::Pointer)
                    .hover_fill(c(0x363636))
                    .press_fill(c(0x404040))
                    .stop()
                    // Inside its edge: the row it's in is cut off at the channel's name.
                    .focus_ring(2.0, -2.0, Color::WHITE)
                    .on_press(move |s: &mut State| s.tune(i));
            }
            line = line.child(block);
        }
    }
    if !filled {
        let status = if g.data.guide_loading || left < g.data.from || end > g.data.until {
            "Loading guide…"
        } else {
            "No guide for this channel"
        };
        line = line.child(
            row()
                .key(format!("now-{}", ch.key))
                .w_full()
                .h(ROW - 6.0)
                .radius(10.0)
                .fill(c(0x121212))
                .hover_fill(c(0x1C1C1C))
                .press_fill(c(0x262626))
                .items_center()
                .px(12.0)
                .cursor(Cursor::Pointer)
                .help("Watch live")
                .stop().focus_ring(2.0, -2.0, Color::WHITE).on_press(move |s: &mut State| s.tune(i))
                .child(label(status, 13.0, 400.0, c(DIM)).truncate().shrink()),
        );
    }
    row().h(ROW).pl(g.x.max(0.0)).gap(6.0).child(tile).child(line)
}

fn guide_page(s: &State, w: f32, h: f32) -> El {
    let g = &s.live;
    let p = Page::of(w);
    let (width, side) = (p.width, tile(p));
    // A phone's switch takes a line of its own, above the guide's own controls.
    let above = if p.phone() { 56.0 } else { 0.0 };
    // Clear of a phone's bottom bar too (`foot` is 0 elsewhere).
    let height = (h - page_header() - foot() - if p.tv() { 14.0 } else { 26.0 } - above).max(160.0);
    let span = millis(width - side);
    let left = g.left();
    let mut controls = row()
        .w_full()
        .h(if p.tv() { 24.0 } else { 42.0 })
        .gap(if p.phone() { 8.0 } else { 14.0 })
        .items_center()
        .children((!p.phone()).then(|| switch(s, p)))
        .child(
            pick("guide-group".into(), &format!("{}  ▾", g.group.title()), false)
                .max_w(218.0)
                .stop()
                .on_press(|s: &mut State, tx: &mut Tx| { s.live.picker = Some(Picker::Group); tx.instant(); }),
        )
        .children((!p.phone() && !g.rows.is_empty()).then(|| label(plural(g.rows.len(), "channel"), if p.tv() { 11.5 } else { 14.0 }, 400.0, c(DIM)).shrink().truncate()))
        .child(el().grow(1.0));
    for (name, delta) in [("‹", -span), ("Now", 0), ("›", span)] {
        controls = controls.child(pick(format!("guide-{delta}"), name, false).stop().on_press(move |s: &mut State, tx: &mut Tx| {
            let x = if delta == 0 {
                px((now() - s.live.origin).div_euclid(30 * MIN) * 30 * MIN)
            } else {
                s.live.x + px(delta)
            };
            tx.scroll_to_x(GRID, x.max(0.0));
        }));
    }
    if !p.phone() { controls = ends(controls, "live-tab-0".into(), format!("guide-{span}")); }
    let at = px(g.now - left);
    let mut ruler = el().size(width - side, 46.0).clip_x();
    let now_on = at >= 0.0 && at < width - side && !g.rows.is_empty();
    let first = left - left.rem_euclid(30 * MIN);
    for n in 0..=(span / (30 * MIN) + 1) {
        let t = first + n * 30 * MIN;
        if (!now_on || (px(t - left) + 28.0 - at).abs() > 58.0) && px(t - left) + 58.0 < width - side { ruler = ruler.child(label(clock(t), 13.0, 500.0, c(DIM)).absolute(px(t - left), 15.0)); }
    }
    if now_on { ruler = ruler.child(now_pill(g.now).absolute((at - 25.0).max(0.0), 13.0)); }
    let header = row()
        .h(46.0)
        .items_center()
        .child(
            row().w(side).child(
                pick("guide-day".into(), &format!("{}  ▾", day(g.day_shown())), false)
                    .stop()
                    .on_press(|s: &mut State, tx: &mut Tx| { s.live.picker = Some(Picker::Day); tx.instant(); }),
            ),
        )
        .child(ruler);
    let mut root = col()
        .absolute(p.inset, page_header() + 8.0 + above)
        .size(width, height)
        // Under the rows, so it shows between them and never runs through a title.
        .children(now_on.then(|| el().pin(Some(side + at - 0.75), Some(if p.tv() { 66.0 } else { 84.0 }), None, Some(0.0)).w(1.5).fill(c(0xD0393F))))
        .child(controls)
        .child(header);
    let trouble = g.error.filter(|_| !g.rows.is_empty());
    if let Some(e) = trouble { root = root.child(label(e, 13.0, 500.0, white(0.8)).h(24.0)); }
    if g.rows.is_empty() {
        root = root.child(blank(p, if g.error.is_some() {
            "Couldn’t load channels. Retrying…"
        } else if !g.loaded {
            "Loading channels…"
        } else if matches!(g.group, Group::Favourites | Group::MyTv) {
            "Star a channel to add it here."
        } else if g.group == Group::Sports {
            "No sports channels in the guide right now."
        } else {
            "No channels yet. Check your playlists in Settings."
        }));
    } else {
        let rows = col()
            .key("guide-rows")
            .w(width + px(3 * DAY))
            .growth(GrowthSpec::default())
            .virtual_rows(
                g.rows.len(),
                ROW,
                |s: &State, i| {
                    Cow::Owned(s.live.station(i).map(|c| c.key.clone()).unwrap_or_default())
                },
                move |s: &State, i| station_row(s, i, width, side),
            )
            .virtual_rows_version(g.version);
        // On a TV, Up and Down go along the channels, and Left and Right stay on a channel's row: what's on now is the
        // last stop, with nothing past it but the buttons over the guide.
        let grid = |e: El| if !p.tv() { e } else {
            e.directional_focus().on_key(|_: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| matches!(ev.key, rune::Key::Right) && tx.focused().is_some_and(|f| f.starts_with("now-")))
        };
        root = root.child(grid(
            col()
                .key(GRID)
                .w_full()
                .h(height - if p.tv() { 70.0 } else { 88.0 } - if trouble.is_some() { 24.0 } else { 0.0 })
                .scroll_xy()
                .on_scroll_offset_state(|s: &mut State, pos, tx| {
                    if s.live.x == pos.offset[0] {
                        tx.live_only();
                    } else {
                        s.live.x = pos.offset[0];
                        tx.instant();
                    }
                })
                .child(rows),
        ));
    }
    if g.picker.is_some() {
        root = root.child(picker(g, p, height));
    }
    if p.phone() {
        let tabs = switch(s, p);
        return el().w_full().h_full().child(tabs.absolute(p.inset, page_header() + 8.0)).child(root);
    }
    root
}

pub(super) fn page(s: &State, w: f32, h: f32) -> El {
    sport::PAGE_W.with(|x| x.set(w));
    if s.live.search.is_empty() { view_page(s, w, h) } else { search_page(s, w) }
}

/// What scrolls under a phone's header fades out just above the page's own top, whose white controls the app's
/// deeper shade would grey.
pub(super) fn top_shade() -> El {
    col().key("top-shade").pin(Some(0.0), Some(0.0), Some(0.0), None).inert()
        .child(el().w_full().h(header() - 8.0).fill(black(0.92)))
        .child(el().w_full().h(14.0).gradient(black(0.92), black(0.0)))
}

fn view_page(s: &State, w: f32, h: f32) -> El {
    match &s.live.view {
        View::Sport => sport::page(s, w, h),
        View::Game(id) => sport::game_page(s, id, w, h),
        View::Choose => sport::choose_page(s, w),
        View::Tv => whatson::page(s, w, h),
        View::Channels => browse::channels_page(s, w),
        View::Picker => browse::picker_page(s, w),
        View::Guide => guide_page(s, w, h),
    }
}

fn search_page(s: &State, w: f32) -> El {
    let g = &s.live;
    let p = Page::of(w);
    let inset = p.inset;
    let mut page = col()
        .key("page")
        .w_full()
        .h_full()
        .scroll(ScrollSpec::default())
        .on_scroll_offset_state(|s: &mut State, pos, tx| {
            tx.live_only();
            report_desktop_header_scroll(s, pos.offset[1]);
        })
        .pt(live_page_top() + 8.0)
        .pb(48.0 + foot())
        .gap(if p.tv() { 11.0 } else { 12.0 })
        .child(heading("Channels", None).pl(inset));
    if g.search_rows.is_empty() {
        return page.child(
            label(
                if g.loaded {
                    "No channels or programmes match."
                } else if g.error.is_some() {
                    "Couldn’t load channels. Retrying…"
                } else {
                    "Loading channels…"
                },
                15.0,
                400.0,
                c(DIM),
            )
            .pl(inset),
        );
    }
    let gap = if p.tv() { 11.0 } else { 12.0 };
    let (columns, each) = p.columns(p.width, 230.0, gap);
    for chunk in g.search_rows.chunks(columns) {
        let mut line = row().gap(gap).pl(inset);
        for &ci in chunk {
            line = line.child(channel_tile(s, ci, each));
        }
        page = page.child(line);
    }
    page
}

/// The time now, on the guide's ruler and My TV's.
pub(super) fn now_pill(t: i64) -> El { el().w(50.0).h(21.0).radius(11.0).center().fill(c(0xD0393F)).child(label(clock_parts(t).0, 12.0, 700.0, Color::WHITE)) }

/// A channel's logo; a plain screen in its place where it has none.
fn logo(s: &State, ch: &Channel, size: f32) -> El {
    match ch.logo.as_ref().and_then(|url| s.images.get(&s.handle, url)) {
        Some(img) => el().size(size, size).pixels_fit(img.pixels(), SurfaceFit::Fit),
        None => el().size(size, size).center().child(icon(&icons::LIVE, size * 0.5).color(white(0.35))),
    }
}

fn watch(s: &mut State, ci: usize) {
    let key = s.live.data.channels.get(ci).map(|c| c.key.clone());
    // Keep channel up and down working from here: the channel has to be in the guide's current list.
    if !s.live.rows.contains(&ci) {
        s.live.group = Group::All;
        s.live.filter();
    }
    if key.is_some() {
        s.tune_channel(ci);
    }
}

/// A saved channel: its logo, name and what's on, as the Compose app's My TV tiles.
fn channel_tile(s: &State, ci: usize, w: f32) -> El {
    let g = &s.live;
    let ch = &g.data.channels[ci];
    let now = g.on_now(ci);
    let mut info = col().gap(3.0).grow(1.0).shrink()
        .child(label(ch.name.clone(), 14.0, 600.0, c(INK)).truncate())
        .child(label(now.map(|p| p.2.clone()).unwrap_or_else(|| "Watch live".into()), 12.0, 400.0, c(DIM)).truncate());
    if let Some(p) = now { info = info.child(el().w_full().pt(3.0).child(bar(done_bar(g.now, p), 3.0))); }
    grow(ring(row().key(format!("mytv-{ci}")).w(w).h(76.0).px(14.0).gap(12.0).radius(12.0).items_center(), false)).cursor(Cursor::Pointer)
        .child(logo(s, ch, 44.0)).child(info)
        .stop().on_press(move |s: &mut State| watch(s, ci))
}


impl Guide {
    /// Gives each stream its channel's kind and country. Until core has sorted them, every stream is a channel of its own.
    fn fill_cards(&mut self) {
        let d = &mut self.data;
        for ch in &mut d.channels {
            let card = ch.card.and_then(|c| d.cards.get(c));
            ch.genre = Genre::of(card.map(|c| c.genre.as_str()), ch.kind.as_deref());
            if let Some(c) = card { ch.region.clone_from(&c.region); }
        }
        if !d.cards.is_empty() { return; }
        for (i, ch) in d.channels.iter_mut().enumerate() {
            d.cards.push(Card { key: ch.key.clone(), name: ch.name.clone(), region: ch.region.clone(), genre: ch.genre.label().to_lowercase(), logo: ch.logo.clone(), ..Default::default() });
            ch.card = Some(i);
        }
    }

    /// The stream with this key, unless the parental controls hide it.
    fn find(&self, key: &str) -> Option<usize> { self.data.channels.iter().position(|c| c.key == key).filter(|&i| self.shown(i)) }

    /// A card's programmes, from the first copy with a guide.
    fn programmes(&self, card: usize) -> &[(i64, i64, String)] {
        self.data.cards.get(card).and_then(|c| c.copies.iter().find(|&&i| !self.schedule(i).is_empty())).map(|&i| self.schedule(i)).unwrap_or(&[])
    }

    fn showing(&self, card: usize) -> Option<&(i64, i64, String)> { self.programmes(card).iter().find(|p| p.0 <= self.now && p.1 > self.now) }

    /// The countries the account put first, or those most of its channels are from.
    fn home_regions(&self) -> Vec<String> {
        if !self.data.preferred_regions.is_empty() { return self.data.preferred_regions.clone(); }
        let mut n: HashMap<&str, usize> = HashMap::new();
        for c in &self.data.cards { if c.region.len() == 2 { *n.entry(c.region.as_str()).or_default() += 1; } }
        let mut n: Vec<_> = n.into_iter().collect();
        n.sort_by_key(|(r, k)| (std::cmp::Reverse(*k), *r));
        n.into_iter().take(3).map(|(r, _)| r.to_string()).collect()
    }
}

impl State {
    /// Opens a page of Live TV at its top.
    pub(crate) fn live_view(&mut self, v: View, tx: &mut Tx) {
        self.stir(tx);
        tx.instant();
        let g = &mut self.live;
        g.sheet = None;
        g.close_picker();
        if matches!(v, View::Sport | View::Tv | View::Guide) { g.came.clear(); g.view = v; } else { g.leave(tx); g.open(v); }
        land(tx, match &g.view {
            View::Sport => "live-tab-0".into(), View::Tv => "live-tab-1".into(), View::Guide => "live-tab-2".into(),
            View::Game(id) => g.event(id).map_or("live-back", sport::landing).into(),
            View::Choose => format!("pick-sport-{}", g.sport.sports.first().map(|i| i.key.as_str()).unwrap_or("")),
            View::Channels => "kind-all".into(), View::Picker => "pick-kind-Main channels".into(),
        });
        if g.view != View::Guide && g.x != 0.0 { g.x = 0.0; tx.scroll_to_x(GRID, 0.0); }
        tx.scroll_to_y("page", 0.0);
        report_desktop_header_scroll(self, 0.0);
        self.poll_live(tx);
    }

    /// One step back inside Live TV, with a remote back where it was; false on a tab.
    pub(crate) fn live_back(&mut self, tx: &mut Tx) -> bool {
        if !self.live.back() { return false; }
        if let Some(key) = self.live.came.pop() { land(tx, key); }
        tx.instant();
        true
    }

    /// A list of copies or stations over the page.
    pub(super) fn open_sheet(&mut self, title: String, rows: Vec<(String, String, Vec<String>)>, tx: &mut Tx) {
        self.live.leave(tx);
        self.live.sheet = Some(Sheet { title, rows });
        land(tx, "sheet-row-0".into());
        tx.instant();
    }

    /// The sport and TV pages' own data, while they show.
    fn poll_feeds(&mut self, tx: &mut Tx) {
        let clock = self.clock;
        let g = &mut self.live;
        if matches!(g.tab(), View::Sport) && !g.sport_pending && clock >= g.sport_at { self.load_sport(); }
        let g = &mut self.live;
        if matches!(g.tab(), View::Tv) && g.loaded && !g.tv_pending && clock >= g.tv_at {
            g.tv_pending = true;
            net::get(&self.handle, "/api/live/tv", |s, r: Result<TvFeed, String>, tx| {
                let g = &mut s.live;
                g.tv_pending = false;
                match r {
                    Ok(mut f) => {
                        f.loaded = true;
                        // Pictures come once the catalogue has been read, a minute or so after a start.
                        g.tv_at = s.clock + if f.loading { 2.0 } else if f.art.is_empty() || g.data.guide_loading { 20.0 } else { 600.0 };
                        g.tv = f;
                    }
                    Err(_) => g.tv_at = s.clock + 30.0,
                }
                tx.instant();
            });
        }
        let _ = tx;
    }

    fn load_sport(&mut self) {
        self.live.sport_pending = true;
        net::get(&self.handle, "/api/live/on", |s, r: Result<OnTv, String>, tx| {
            let g = &mut s.live;
            g.sport_pending = false;
            match r {
                Ok(on) => {
                    let f = on.feed(now());
                    g.sport_at = s.clock + if f.loading { 2.0 } else if f.events.iter().any(|e| e.live) { 60.0 } else { 300.0 };
                    g.sport = f;
                    g.fill_ways();
                }
                Err(_) => g.sport_at = s.clock + 15.0,
            }
            tx.instant();
        });
    }

    /// Plays the first of a channel's or game's streams that opens.
    pub(super) fn watch_keys(&mut self, title: &str, keys: &[String]) {
        let known: Vec<String> = if self.live.data.channels.is_empty() { keys.to_vec() } else { keys.iter().filter(|k| self.live.find(k).is_some()).cloned().collect() };
        let Some((first, rest)) = known.split_first() else { return };
        self.live.spare = rest.iter().take(5).cloned().collect();
        let opener = self.live.sheet.take().and_then(|_| self.live.came.pop());
        self.open_stream(title, &first.clone());
        // From a list over the page, which is gone now: what opened it.
        if opener.is_some() { self.live.played_from = opener; }
    }

    fn open_stream(&mut self, title: &str, key: &str) {
        let ci = self.live.find(key);
        if let Some(ci) = ci {
            // Channel up and down go through the guide's list, so the channel has to be in it.
            if !self.live.rows.contains(&ci) { self.live.group = Group::All; self.live.filter(); }
        }
        let subtitle = ci.map(|ci| self.live.data.channels[ci].category.clone());
        self.play(Playing { title: title.to_string(), subtitle, media_key: format!("live|{key}"), ..Default::default() }, vec![]);
    }

    /// The next copy of what's playing, after one wouldn't open. False when there are no more.
    pub(crate) fn next_copy(&mut self) -> bool {
        if self.live.spare.is_empty() { return false; }
        let key = self.live.spare.remove(0);
        let Some(title) = self.play.as_ref().map(|p| p.item.title.clone()) else { return false };
        self.open_stream(&title, &key);
        true
    }

    /// Plays a programme that has been on, from its channel's catch-up.
    pub(super) fn watch_past(&mut self, title: &str, channel: &str, key: &str, start: i64, end: i64) {
        // Broadcasts run late, so a few minutes over.
        let minutes = (end.min(now()) - start) / MIN + 5;
        self.live.spare.clear();
        self.play(Playing { title: title.to_string(), subtitle: Some(channel.to_string()), media_key: format!("past|{key}|{start}|{minutes}"), ..Default::default() }, vec![]);
    }

    // ---- reminders ---------------------------------------------------------------------------------------------------

    pub(super) fn reminded(&self, id: &str) -> bool { self.prefs.reminders.iter().any(|r| r.id == id) }

    pub(super) fn toggle_reminder(&mut self, r: crate::prefs::Reminder) {
        if self.reminded(&r.id) { self.prefs.reminders.retain(|x| x.id != r.id); } else { self.prefs.reminders.push(r); }
        self.prefs.save();
    }

    pub(super) fn toggle_team_reminder(&mut self, team: String) {
        if self.prefs.remind_teams.contains(&team) { self.prefs.remind_teams.retain(|t| *t != team); } else { self.prefs.remind_teams.push(team); self.live.sport_at = 0.0; }
        self.prefs.save();
    }

    /// Shows a banner when something asked about starts, wherever in the app the user is. The app has to be open.
    pub(crate) fn poll_reminders(&mut self, tx: &mut Tx) -> bool {
        if self.live.banner.as_ref().is_some_and(|b| self.clock > b.until) { self.live.banner = None; tx.animated(); return true; }
        if self.prefs.reminders.is_empty() && self.prefs.remind_teams.is_empty() { return false; }
        // Teams' games are only known from the schedule, so it's read now and then when nothing else asks for it.
        if !self.prefs.remind_teams.is_empty() && !self.live.sport_pending && self.clock >= self.live.sport_at {
            self.load_sport();
            if !self.live.view_is_sport() { self.live.sport_at = self.clock + 1800.0; }
        }
        let t = now();
        let due = |at: i64| (0..15 * MIN).contains(&(t - at));
        let games = self.live.sport.events.iter().filter(|e| due(e.start) && !e.done && e.sides.iter().any(|x| self.prefs.remind_teams.contains(&x.id)))
            .map(|e| crate::prefs::Reminder { id: e.id.clone(), title: e.title.clone(), at: e.start, keys: e.best().map(|w| w.keys.clone()).unwrap_or_default() });
        let next = self.prefs.reminders.iter().filter(|r| due(r.at)).cloned().chain(games).find(|r| !self.live.reminded.contains(&r.id));
        let old = self.prefs.reminders.len();
        self.prefs.reminders.retain(|r| t - r.at < 15 * MIN);
        if self.prefs.reminders.len() != old { self.prefs.save(); }
        tx.wake_after_key(rune::WakeKey::new(0x52454d49), Duration::from_secs(20));
        let Some(r) = next else { return false };
        self.live.reminded.insert(r.id.clone());
        // Its streams as they are now: they're often named only on the day.
        let keys = self.live.event(&r.id).and_then(|e| e.best()).map(|w| w.keys.clone()).unwrap_or(r.keys);
        self.live.banner = Some(Banner { title: r.title, keys, until: self.clock + 45.0 });
        tx.animated();
        true
    }
}

impl Guide {
    fn view_is_sport(&self) -> bool { self.tab() == View::Sport }

    /// What the channel list says of a game's streams: where they're from, how sharp, and that the parental controls hide them.
    fn fill_ways(&mut self) {
        if self.data.channels.is_empty() { return; }
        let of: HashMap<&str, &Channel> = self.data.channels.iter().map(|c| (c.key.as_str(), c)).collect();
        for w in self.sport.events.iter_mut().flat_map(|e| &mut e.ways) {
            let streams = || w.keys.iter().filter_map(|k| of.get(k.as_str()));
            let quality = streams().map(|c| c.quality).max().unwrap_or(0);
            let mut regions = vec![w.region.clone()];
            for c in streams() { if !regions.contains(&c.region) { regions.push(c.region.clone()); } }
            // Some groups of a provider's aren't countries ("4K"), and then say nothing.
            regions.retain(|r| r.len() == 2);
            regions.sort_by_key(|r| !self.data.preferred_regions.contains(r));
            (w.quality, w.regions) = (quality, regions);
        }
        if self.hidden.is_empty() { return; }
        let hidden: std::collections::HashSet<&str> = self.data.channels.iter().filter(|c| self.hidden.contains(&c.category)).map(|c| c.key.as_str()).collect();
        for e in &mut self.sport.events {
            for w in &mut e.ways {
                let before = w.keys.len();
                w.keys.retain(|k| !hidden.contains(k.as_str()));
                w.stations.retain(|(_, k)| !hidden.contains(k.as_str()));
                w.count = w.count.saturating_sub(before - w.keys.len());
            }
            e.ways.retain(|w| !w.keys.is_empty());
        }
    }
}

/// "76ers at Lakers is starting", over any page and the player.
pub(super) fn banner(s: &State, w: f32) -> Option<El> {
    let b = s.live.banner.as_ref()?;
    let (title, keys) = (b.title.clone(), b.keys.clone());
    let wide = (w - 32.0).min(460.0);
    let mut r = glass(row().key("live-banner").w(wide).min_h(60.0).py(10.0).pl(18.0).pr(10.0).gap(12.0).radius(18.0).items_center(), 32.0, 0.8).border(1.0, white(0.18))
        .child(col().grow(1.0).shrink().gap(2.0).child(label(b.title.clone(), 15.0, 600.0, c(INK)).truncate()).child(label("Starting now", 13.0, 400.0, c(DIM))));
    if !keys.is_empty() {
        r = r.child(pick("banner-watch".into(), "Watch", true).stop().on_press(move |s: &mut State| { s.live.banner = None; s.watch_keys(&title, &keys); }));
    }
    r = r.child(el().key("banner-close").size(36.0, 36.0).radius(18.0).center().hover_fill(white(0.14)).cursor(Cursor::Pointer).help("Dismiss")
        .child(icon(&icons::CLOSE, 16.0).color(white(0.8))).press_fill(white(0.24)).stop().on_press(|s: &mut State| s.live.banner = None));
    Some(el().key("live-banner-at").pin(Some(((w - wide) / 2.0).max(16.0)), Some(status_bar() + 18.0), None, None).child(r))
}

/// The open list of copies or stations.
pub(super) fn sheet(s: &State, w: f32, h: f32) -> Option<El> {
    let sheet = s.live.sheet.as_ref()?;
    let wide = (w - 32.0).min(460.0);
    let count = sheet.rows.len();
    let list = col().key("sheet-rows").w_full().growth(GrowthSpec::default()).virtual_rows(count, 62.0,
        |_: &State, i| Cow::Owned(format!("sheet-{i}")),
        |s: &State, i| {
            let Some((name, note, keys)) = s.live.sheet.as_ref().and_then(|x| x.rows.get(i)) else { return el().h(62.0) };
            let (title, keys) = (s.live.sheet.as_ref().map(|x| x.title.clone()).unwrap_or_default(), keys.clone());
            let row = line(Line { key: format!("sheet-row-{i}"), title: name.clone(), sub: note.clone(), note: None, first: false, play: true }).h(56.0);
            el().w_full().h(62.0).px(5.0).pt(5.0).child(row.stop().on_press(move |s: &mut State| s.watch_keys(&title, &keys)))
        });
    let body = col().key("live-sheet").w(wide).padding(15.0).gap(9.0).radius(20.0).fill(c(0x1B1B1B)).border(1.0, white(0.14))
        .child(row().px(5.0).pt(3.0).items_center().gap(12.0).child(label(sheet.title.clone(), 18.0, 700.0, c(INK)).truncate().grow(1.0).shrink())
            .child(pick("sheet-close".into(), "Close", false).stop().on_press(|s: &mut State, tx: &mut Tx| { s.live_back(tx); })))
        .child(col().key("sheet-list").w_full().h((count as f32 * 62.0 + 5.0).min(h - 190.0)).scroll(ScrollSpec::default()).child(list));
    Some(el().key("live-sheet-shade").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(black(0.6)).center()
        .on_press(|s: &mut State, tx: &mut Tx| { s.live_back(tx); }).child(body.on_press(|_: &mut State| {})
            .modal(true, |s: &mut State| { s.live.sheet = None; s.live.came.pop(); }).tv_scope()))
}
